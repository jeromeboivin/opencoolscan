//! The scan window (Nikon Scan's "Nikon COOLSCAN … @ USB" window): control area on the
//! left, thumbnail drawer, "Processed" / "Natural" preview tabs and the interactive help
//! line at the bottom.

use eframe::egui::{
    self, Align2, Color32, ColorImage, FontId, Pos2, Rect, Sense, Stroke, StrokeKind,
    TextureOptions, Ui, Vec2,
};

use ocs_core::process::{self, DustMode};

use crate::app::{disp_to_src, src_to_disp, App, Crop, Cursor, PreviewTab};
use crate::settings::FilmKind;
use crate::theme::{self, Dir, Icon};

const CONTROL_W: f32 = 150.0;

impl App {
    pub fn scan_window(&mut self, ctx: &egui::Context, area: Rect) {
        let title = self.device.as_ref().map(|d| d.title()).unwrap_or_default();
        let mut open = self.scan_window_open;
        let frame = egui::Frame::window(&ctx.style())
            .fill(theme::SKIN)
            .inner_margin(egui::Margin::same(2));
        egui::Window::new(title.clone())
            .id(egui::Id::new("scan_window"))
            .title_bar(false)
            .frame(frame)
            .default_pos(area.min + Vec2::new(250.0, 30.0))
            .default_size(Vec2::new(780.0, 580.0))
            .min_size(Vec2::new(560.0, 470.0))
            .constrain_to(area)
            .resizable(true)
            .collapsible(false)
            .show(ctx, |ui| {
                if theme::title_bar(ui, &title, true) {
                    open = false;
                }
                self.help_text.clear();
                let total = ui.available_rect_before_wrap();
                let status_h = 20.0;
                let body = Rect::from_min_max(
                    total.min,
                    Pos2::new(total.max.x, total.max.y - status_h - 4.0),
                );
                let control = Rect::from_min_size(body.min, Vec2::new(CONTROL_W, body.height()));
                let preview =
                    Rect::from_min_max(Pos2::new(control.max.x + 6.0, body.min.y), body.max);
                ui.allocate_rect(total, Sense::hover());
                self.control_area(
                    &mut ui.new_child(egui::UiBuilder::new().max_rect(control)),
                    control,
                );
                self.preview_panel(
                    &mut ui.new_child(egui::UiBuilder::new().max_rect(preview)),
                    preview,
                    ctx,
                );
                let status =
                    Rect::from_min_max(Pos2::new(total.min.x, total.max.y - status_h), total.max);
                let p = ui.painter();
                p.rect_filled(status, 0.0, theme::SKIN_LIGHT);
                theme::bevel(p, status, false);
                p.text(
                    status.left_center() + Vec2::new(5.0, 0.0),
                    Align2::LEFT_CENTER,
                    &self.help_text,
                    FontId::proportional(11.5),
                    Color32::BLACK,
                );
            });
        self.scan_window_open = open;
    }

    fn hint(&mut self, r: &egui::Response, text: &str) {
        if r.hovered() {
            self.help_text = text.to_string();
        }
    }

    fn control_area(&mut self, ui: &mut Ui, rect: Rect) {
        // metallic body with the rounded notch of the Nikon skin
        let p = ui.painter().clone();
        theme::vgradient(
            &p,
            rect,
            theme::lerp(theme::SKIN, Color32::WHITE, 0.15),
            theme::lerp(theme::SKIN, Color32::BLACK, 0.12),
        );
        p.rect_stroke(
            rect,
            8.0,
            Stroke::new(1.0, theme::SKIN_DARK),
            StrokeKind::Inside,
        );
        let ready = self.ready();
        let connected = self.device.is_some();
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.add_space(14.0);
            ui.spacing_mut().item_spacing.x = 8.0;
            let r = theme::icon_button(ui, Icon::Eject, 26.0, ready, true, "Eject Film");
            self.hint(&r, "Eject the film or the film holder.");
            if r.clicked() {
                self.do_eject();
            }
            let r = theme::icon_button(ui, Icon::AutoFocus, 26.0, ready, true, "Auto Focus");
            self.hint(
                &r,
                "Focus the scanner on the focus point (center of the frame by default).",
            );
            if r.clicked() {
                self.do_autofocus();
            }
            let r = theme::icon_button(ui, Icon::AutoExposure, 26.0, ready, true, "Auto Exposure");
            self.hint(&r, "Perform a preview with automatic exposure.");
            if r.clicked() {
                self.do_autoexposure();
            }
        });
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            ui.add_space(30.0);
            ui.spacing_mut().item_spacing.x = 8.0;
            let has_view = self.view.is_some() || self.preview_cover() != Crop::FULL;
            let r = theme::icon_button(ui, Icon::ZoomOut, 26.0, has_view, true, "Zoom Out");
            self.hint(&r, "Zoom out to the whole frame.");
            if r.clicked() {
                self.zoom_out();
            }
            let has_crop = self.crops.get(&self.frame).is_some_and(|c| !c.is_full());
            let r = theme::icon_button(ui, Icon::ZoomIn, 26.0, has_crop && self.preview_tex.is_some(), true, "Zoom In");
            self.hint(&r, "Zoom in on the crop selected in the preview area (re-previewed at a higher resolution).");
            if r.clicked() {
                self.zoom_in();
            }
        });
        ui.add_space(6.0);
        let w = CONTROL_W - 16.0;
        ui.horizontal(|ui| {
            ui.add_space(8.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                let r = theme::skin_combo(ui, "Settings", w, connected);
                self.hint(&r, "Save, reset and load scan window settings.");
                let id = ui.make_persistent_id("settings_menu");
                if r.clicked() {
                    ui.memory_mut(|m| m.toggle_popup(id));
                }
                egui::popup::popup_below_widget(
                    ui,
                    id,
                    &r,
                    egui::PopupCloseBehavior::CloseOnClickOutside,
                    |ui| {
                        ui.set_min_width(180.0);
                        self.settings_menu(ui);
                    },
                );

                let r = theme::skin_combo(ui, self.st.film_kind.label(), w, connected);
                self.hint(&r, "Select the type of film to be scanned.");
                let id = ui.make_persistent_id("film_menu");
                if r.clicked() {
                    ui.memory_mut(|m| m.toggle_popup(id));
                }
                egui::popup::popup_below_widget(
                    ui,
                    id,
                    &r,
                    egui::PopupCloseBehavior::CloseOnClick,
                    |ui| {
                        ui.set_min_width(w);
                        for k in FilmKind::ALL {
                            if ui
                                .selectable_label(self.st.film_kind == k, k.label())
                                .clicked()
                            {
                                self.st.film_kind = k;
                                self.proc_dirty = true;
                            }
                        }
                    },
                );

                let model = if self.st.grayscale {
                    "Grayscale"
                } else {
                    "Calibrated RGB"
                };
                let r = theme::skin_combo(ui, model, w, connected);
                self.hint(&r, "Choose to scan images in color or in grayscale.");
                let id = ui.make_persistent_id("color_menu");
                if r.clicked() {
                    ui.memory_mut(|m| m.toggle_popup(id));
                }
                egui::popup::popup_below_widget(
                    ui,
                    id,
                    &r,
                    egui::PopupCloseBehavior::CloseOnClick,
                    |ui| {
                        ui.set_min_width(w);
                        for (g, l) in [(false, "Calibrated RGB"), (true, "Grayscale")] {
                            if ui.selectable_label(self.st.grayscale == g, l).clicked() {
                                self.st.grayscale = g;
                                self.proc_dirty = true;
                            }
                        }
                    },
                );
            });
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.add_space(10.0);
            ui.spacing_mut().item_spacing.x = 0.0;
            let r = theme::gem_button(
                ui,
                "Prefs",
                Color32::from_rgb(0x30, 0xC8, 0xE8),
                true,
                false,
            );
            self.hint(&r, "Open the Preferences dialog.");
            if r.clicked() {
                self.dlg.prefs = true;
            }
            ui.add_space(5.0);
            let r = theme::gem_button(ui, "Help", Color32::from_rgb(0x30, 0xC0, 0xA8), true, false);
            self.hint(&r, "Show information about OpenCoolScan.");
            if r.clicked() {
                self.dlg.about = true;
            }
            ui.add_space(5.0);
            let r = theme::gem_button(ui, "Tools", Color32::from_rgb(0xB0, 0x50, 0xC8), true, true);
            self.hint(&r, "Display the Tool Palette or the progress window.");
            let id = ui.make_persistent_id("tools_menu");
            if r.clicked() {
                ui.memory_mut(|m| m.toggle_popup(id));
            }
            egui::popup::popup_below_widget(
                ui,
                id,
                &r,
                egui::PopupCloseBehavior::CloseOnClick,
                |ui| {
                    ui.set_min_width(170.0);
                    if let Some(d) = &self.device {
                        ui.add_enabled(false, egui::Button::new(d.title()));
                        ui.separator();
                    }
                    if ui
                        .selectable_label(self.palette_open, "Tool Palette 1")
                        .clicked()
                    {
                        self.palette_open = !self.palette_open;
                    }
                    if ui
                        .selectable_label(self.progress_open, "Progress Window")
                        .clicked()
                    {
                        self.progress_open = !self.progress_open;
                    }
                },
            );
        });
        ui.add_space(4.0);
        self.info_panel(ui);
        // Preview / Scan
        let bottom = Rect::from_min_max(Pos2::new(rect.min.x, rect.max.y - 66.0), rect.max);
        let mut b = ui.new_child(egui::UiBuilder::new().max_rect(bottom));
        b.horizontal(|ui| {
            ui.add_space(12.0);
            let busy_preview = self.busy && self.task.contains("preview");
            let r = theme::round_button(ui, "Preview", ready, busy_preview);
            self.hint(
                &r,
                "Perform a preview scan and place the image into the Preview Area.",
            );
            if r.clicked() {
                self.do_preview();
            }
            ui.add_space(14.0);
            let busy_scan =
                self.busy && (self.task.contains("scan") || self.task.contains("Batch"));
            let r = theme::round_button(ui, "Scan", ready, busy_scan);
            let n = self.scan_frames().len();
            self.hint(
                &r,
                &if n > 1 {
                    format!("Scan the {n} selected frames.")
                } else {
                    "Scan the image and open or save it.".into()
                },
            );
            if r.clicked() {
                self.press_scan();
            }
        });
    }

    fn info_panel(&mut self, ui: &mut Ui) {
        let w = CONTROL_W - 16.0;
        let h = (ui.available_height() - 74.0).max(80.0);
        ui.horizontal(|ui| {
            ui.add_space(8.0);
            let (r, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
            let p = ui.painter_at(r);
            p.rect_filled(r, 0.0, theme::SKIN_PANEL);
            // fine grid like the Nikon skin
            let mut y = r.top() + 4.0;
            while y < r.bottom() {
                p.line_segment(
                    [Pos2::new(r.left(), y), Pos2::new(r.right(), y)],
                    Stroke::new(1.0, Color32::from_gray(0x5E)),
                );
                y += 6.0;
            }
            theme::bevel(&p, r, false);
            let text_rect = r.shrink(5.0);
            let mut lines: Vec<(String, String)> = vec![];
            let (pw, ph) = self.output_px(self.frame);
            lines.push(("W:".into(), pw.to_string()));
            lines.push(("H:".into(), ph.to_string()));
            lines.push((
                "File Size:".into(),
                human_size(self.output_bytes(self.frame)),
            ));
            let ev = self.st.analog_ev;
            lines.push((
                "AnalogGain:".into(),
                if ev.iter().any(|v| v.abs() > 1e-3) {
                    "Modified".into()
                } else {
                    "Neutral".into()
                },
            ));
            let pr = &self.st.proc;
            let off_or = |on: bool, v: String| if on { v } else { "Off".to_string() };
            lines.push((
                "Digital ROC:".into(),
                off_or(
                    pr.restore_colors > 0.0,
                    format!("{}", (pr.restore_colors * 10.0).round()),
                ),
            ));
            lines.push((
                "Digital GEM:".into(),
                off_or(pr.grain > 0.0, format!("{}", (pr.grain * 4.0).round())),
            ));
            lines.push((
                "Digital ICE:".into(),
                match pr.dust {
                    DustMode::Off => "Off".into(),
                    d => d.label().to_string(),
                },
            ));
            lines.push((
                "Digital DEE:".into(),
                off_or(
                    pr.shadows > 0.0 || pr.highlights > 0.0,
                    format!("{}", (pr.shadows * 100.0).round()),
                ),
            ));
            lines.push((
                "Unscratch:".into(),
                off_or(
                    pr.unscratch > 0.0 || pr.despot,
                    format!("{}", (pr.unscratch * 100.0).round()),
                ),
            ));
            let ms = if self.st.hw_samples > 1 {
                format!("{}x", self.st.hw_samples)
            } else {
                format!("{}x", self.st.passes.max(1))
            };
            lines.push(("MultiSample:".into(), ms));
            lines.push((
                "Bit Depth:".into(),
                if self.st.bits16 {
                    self.caps().map(|c| c.max_bits).unwrap_or(14).to_string()
                } else {
                    "8".into()
                },
            ));
            let font = FontId::proportional(11.0);
            let mut y = text_rect.top() + 18.0;
            theme::icon(
                &p,
                Rect::from_min_size(text_rect.min, Vec2::splat(14.0)),
                Icon::Histogram,
                theme::INFO_TEXT,
            );
            for (k, v) in &lines {
                if y > text_rect.bottom() - 26.0 {
                    break;
                }
                p.text(
                    Pos2::new(text_rect.center().x + 10.0, y),
                    Align2::RIGHT_CENTER,
                    k,
                    font.clone(),
                    theme::INFO_TEXT,
                );
                p.text(
                    Pos2::new(text_rect.center().x + 14.0, y),
                    Align2::LEFT_CENTER,
                    v,
                    font.clone(),
                    theme::INFO_TEXT,
                );
                y += 13.0;
            }
            // R G B under the cursor
            let rgb = self.cursor_rgb;
            for (i, l) in ["R", "G", "B"].iter().enumerate() {
                let x = text_rect.left() + 10.0 + i as f32 * (text_rect.width() - 20.0) / 2.0;
                p.text(
                    Pos2::new(x, text_rect.bottom() - 6.0),
                    Align2::CENTER_CENTER,
                    l,
                    font.clone(),
                    theme::INFO_TEXT,
                );
                if let Some(c) = rgb {
                    p.text(
                        Pos2::new(x, text_rect.bottom() - 19.0),
                        Align2::CENTER_CENTER,
                        c[i].to_string(),
                        font.clone(),
                        theme::INFO_TEXT,
                    );
                }
            }
            if resp.hovered() {
                self.help_text =
                    "Information about the current settings and the pixel under the cursor.".into();
            }
        });
    }

    pub fn zoom_out(&mut self) {
        self.view = None;
        if self.preview_cover() != Crop::FULL {
            // the zoomed preview shows the crop only: preview the whole frame again
            self.previews.remove(&self.frame);
            self.covers.remove(&self.frame);
            self.do_preview();
        }
        self.proc_dirty = true;
    }

    pub fn zoom_in(&mut self) {
        let Some(c) = self.crops.get(&self.frame).copied() else {
            return;
        };
        // zoom the view on the crop (frame coordinates); with a scanner, preview that area
        // at a higher resolution, as Nikon Scan does
        self.view = Some(c);
        if self.ready() && self.layout.is_none() {
            let mut params = self.scan_params(self.frame, crate::app::Context::Preview);
            params.area = self.crop_area(self.frame);
            if let (Some(a), Some(caps)) = (params.area, self.caps()) {
                let long_mm = (a.x1 - a.x0).abs().max((a.y1 - a.y0).abs()).max(1.0);
                let want = (1400.0 / (long_mm / 25.4)) as u32;
                let res = caps.resolutions();
                params.dpi = res
                    .iter()
                    .copied()
                    .filter(|&r| r >= want)
                    .min()
                    .unwrap_or(caps.res_x_max);
                self.progress_open = true;
                self.pending_cover = c;
                self.send(
                    "Acquiring preview",
                    crate::worker::Cmd::PreviewArea { params },
                );
            }
        }
        self.proc_dirty = true;
    }

    fn preview_panel(&mut self, ui: &mut Ui, rect: Rect, ctx: &egui::Context) {
        let p = ui.painter().clone();
        // tabs
        let tab_h = 18.0;
        let drawer_tab_w = if self.strip_adapter() { 14.0 } else { 0.0 };
        let mut x = rect.left() + drawer_tab_w + 6.0;
        for (t, label) in [
            (PreviewTab::Processed, "Processed"),
            (PreviewTab::Natural, "Natural"),
        ] {
            let w = 64.0;
            let r = Rect::from_min_size(Pos2::new(x, rect.top()), Vec2::new(w, tab_h));
            let resp = ui.interact(r, ui.id().with(label), Sense::click());
            let active = self.tab == t;
            p.rect_filled(
                r,
                egui::CornerRadius {
                    nw: 3,
                    ne: 3,
                    sw: 0,
                    se: 0,
                },
                if active {
                    theme::SKIN_LIGHT
                } else {
                    theme::SKIN_DARK
                },
            );
            p.text(
                r.center(),
                Align2::CENTER_CENTER,
                label,
                FontId::proportional(11.0),
                if active {
                    Color32::from_gray(0x30)
                } else {
                    Color32::from_gray(0xD8)
                },
            );
            if resp.clicked() && !active {
                self.tab = t;
                self.proc_dirty = true;
            }
            if resp.hovered() {
                self.help_text = if t == PreviewTab::Processed {
                    "Show the preview with all the tool palette settings applied.".into()
                } else {
                    "Show the preview without the image enhancements of the tool palette.".into()
                };
            }
            x += w + 2.0;
        }
        let body = Rect::from_min_max(Pos2::new(rect.left(), rect.top() + tab_h), rect.max);
        p.rect_filled(body, 2.0, theme::SKIN_PANEL);
        // thumbnail drawer tab
        let mut inner = body.shrink(6.0);
        if self.strip_adapter() {
            let tab = Rect::from_min_size(
                Pos2::new(body.left() + 1.0, body.top() + 4.0),
                Vec2::new(drawer_tab_w - 2.0, 80.0),
            );
            let resp = ui.interact(tab, ui.id().with("drawer_tab"), Sense::click());
            theme::vgradient(&p, tab, Color32::from_gray(0xB0), Color32::from_gray(0x70));
            p.rect_stroke(
                tab,
                2.0,
                Stroke::new(1.0, Color32::from_gray(0x30)),
                StrokeKind::Inside,
            );
            for i in 0..5 {
                let c = Rect::from_center_size(
                    Pos2::new(tab.center().x, tab.top() + 12.0 + i as f32 * 13.0),
                    Vec2::splat(6.0),
                );
                p.rect_filled(c, 0.0, Color32::from_gray(0x30));
            }
            if resp.clicked() {
                self.drawer_open = !self.drawer_open;
            }
            if resp.hovered() {
                self.help_text =
                    "Show or hide the thumbnail drawer, to select the frames to preview or scan."
                        .into();
            }
            inner.min.x = body.left() + drawer_tab_w + 4.0;
            if self.drawer_open {
                let dh = if self.drawer_thumbs { 108.0 } else { 30.0 };
                let drawer = Rect::from_min_size(inner.min, Vec2::new(inner.width(), dh));
                self.drawer(
                    &mut ui.new_child(egui::UiBuilder::new().max_rect(drawer)),
                    drawer,
                    ctx,
                );
                inner.min.y += dh + 4.0;
            }
        }
        // rulers + preview image
        let ruler = 16.0;
        let canvas = Rect::from_min_max(inner.min + Vec2::new(ruler, ruler), inner.max);
        p.rect_filled(canvas, 0.0, theme::PREVIEW_BG);
        theme::bevel(&p, canvas, false);
        self.refresh_preview(ctx);
        let Some(tex) = self.preview_tex.clone() else {
            let msg = if self.busy {
                ""
            } else if self.device.is_some() {
                "Click Preview to see the film."
            } else {
                ""
            };
            p.text(
                canvas.center(),
                Align2::CENTER_CENTER,
                msg,
                FontId::proportional(13.0),
                Color32::from_gray(0x50),
            );
            self.rulers(&p, inner, canvas, None, (1.0, 1.0));
            return;
        };
        let ts = tex.size_vec2();
        let scale = ((canvas.width() - 16.0) / ts.x)
            .min((canvas.height() - 16.0) / ts.y)
            .max(0.02);
        let img_rect = Rect::from_center_size(canvas.center(), ts * scale);
        // crop of the view (digital zoom when the preview covers the whole frame)
        let v = self.view_on_image();
        let (q, flip) = (self.st.proc.rotate, self.st.proc.flip);
        let uv = {
            let a = src_to_disp(v.u0, v.v0, q, flip);
            let b = src_to_disp(v.u1, v.v1, q, flip);
            Rect::from_two_pos(Pos2::new(a.0, a.1), Pos2::new(b.0, b.1))
        };
        let shown = if uv.width() < 0.999 || uv.height() < 0.999 {
            // keep the aspect of the zoomed region
            let zs = (ts.x * uv.width(), ts.y * uv.height());
            let s = ((canvas.width() - 16.0) / zs.0).min((canvas.height() - 16.0) / zs.1);
            Rect::from_center_size(canvas.center(), Vec2::new(zs.0 * s, zs.1 * s))
        } else {
            img_rect
        };
        p.image(tex.id(), shown, uv, Color32::WHITE);
        let frac = {
            let pv = self.preview_cover();
            let (cw, ch) = (pv.u1 - pv.u0, pv.v1 - pv.v0);
            let (cw, ch) = if self.st.proc.rotate % 2 == 1 {
                (ch, cw)
            } else {
                (cw, ch)
            };
            (cw * uv.width(), ch * uv.height())
        };
        self.rulers(&p, inner, canvas, Some(shown), frac);
        // interaction
        let resp = ui.interact(shown, ui.id().with("preview_img"), Sense::click_and_drag());
        let to_norm = |pt: Pos2| {
            let u = ((pt.x - shown.min.x) / shown.width()).clamp(0.0, 1.0);
            let w = ((pt.y - shown.min.y) / shown.height()).clamp(0.0, 1.0);
            // through the digital zoom back to whole-preview display coords
            (uv.min.x + u * uv.width(), uv.min.y + w * uv.height())
        };
        let from_norm = |u: f32, w: f32| {
            Pos2::new(
                shown.min.x + (u - uv.min.x) / uv.width() * shown.width(),
                shown.min.y + (w - uv.min.y) / uv.height() * shown.height(),
            )
        };
        // the preview image may cover only part of the frame (zoomed preview scan)
        let pv = self.preview_cover();
        let frame_from_img =
            |x: f32, y: f32| (pv.u0 + x * (pv.u1 - pv.u0), pv.v0 + y * (pv.v1 - pv.v0));
        let img_from_frame = |x: f32, y: f32| {
            (
                (x - pv.u0) / (pv.u1 - pv.u0).max(1e-6),
                (y - pv.v0) / (pv.v1 - pv.v0).max(1e-6),
            )
        };
        if let Some(h) = resp.hover_pos() {
            let (u, w) = to_norm(h);
            let (sx, sy) = disp_to_src(u, w, q, flip);
            self.sample_cursor(sx, sy);
            ctx.set_cursor_icon(match (self.pick.is_some(), self.cursor) {
                (true, _) => egui::CursorIcon::Crosshair,
                (_, Cursor::Hand) => egui::CursorIcon::Grab,
                (_, Cursor::Zoom) => egui::CursorIcon::ZoomIn,
                (_, Cursor::Focus) => egui::CursorIcon::Crosshair,
                _ => egui::CursorIcon::Crosshair,
            });
            self.help_text = match self.cursor {
                Cursor::Select => "Drag to select the area to scan (crop).".into(),
                Cursor::Hand => "Drag to move the zoomed preview.".into(),
                Cursor::Zoom => "Click to zoom in, Alt+click to zoom out.".into(),
                Cursor::Focus => "Click to choose the point the scanner focuses on.".into(),
            };
        } else {
            self.cursor_rgb = None;
        }
        if let Some(cmd) = self.pick {
            if resp.clicked() {
                if let (Some(h), Some(img)) = (resp.interact_pointer_pos(), &self.preview_img) {
                    let (u, w) = to_norm(h);
                    let (sx, sy) = disp_to_src(u, w, q, flip);
                    let s = sample(img, sx, sy, self.st.prefs.advanced.sample as u32);
                    self.curve_command(cmd, Some(s));
                }
            }
        } else {
            match self.cursor {
                Cursor::Select => {
                    if resp.drag_started() {
                        if let Some(h) = resp.interact_pointer_pos() {
                            self.drag_start = Some(to_norm(h));
                        }
                    }
                    if resp.dragged() {
                        if let (Some(s), Some(h)) = (self.drag_start, resp.interact_pointer_pos()) {
                            let e = to_norm(h);
                            let a = disp_to_src(s.0, s.1, q, flip);
                            let b = disp_to_src(e.0, e.1, q, flip);
                            let (a, b) = (frame_from_img(a.0, a.1), frame_from_img(b.0, b.1));
                            self.crops.insert(
                                self.frame,
                                Crop {
                                    u0: a.0,
                                    v0: a.1,
                                    u1: b.0,
                                    v1: b.1,
                                }
                                .norm(),
                            );
                        }
                    }
                    if resp.drag_stopped() {
                        self.drag_start = None;
                        if let Some(c) = self.crops.get(&self.frame) {
                            if (c.u1 - c.u0) < 0.02 || (c.v1 - c.v0) < 0.02 {
                                self.crops.remove(&self.frame);
                            }
                        }
                    }
                    if resp.double_clicked() {
                        self.crops.remove(&self.frame);
                    }
                }
                Cursor::Hand => {
                    if resp.dragged() {
                        if let Some(view) = &mut self.view {
                            let d = resp.drag_delta();
                            let (du, dv) = (
                                -d.x / shown.width() * (view.u1 - view.u0),
                                -d.y / shown.height() * (view.v1 - view.v0),
                            );
                            let (w, h) = (view.u1 - view.u0, view.v1 - view.v0);
                            view.u0 = (view.u0 + du).clamp(0.0, 1.0 - w);
                            view.v0 = (view.v0 + dv).clamp(0.0, 1.0 - h);
                            view.u1 = view.u0 + w;
                            view.v1 = view.v0 + h;
                        }
                    }
                }
                Cursor::Zoom => {
                    if resp.clicked() {
                        if let Some(h) = resp.interact_pointer_pos() {
                            let (u, w) = to_norm(h);
                            let (sx, sy) = disp_to_src(u, w, q, flip);
                            let out = ui.input(|i| i.modifiers.alt);
                            let cur = self.view.unwrap_or(Crop::FULL);
                            let half = ((cur.u1 - cur.u0) * if out { 1.0 } else { 0.25 }).min(0.5);
                            let halfv = ((cur.v1 - cur.v0) * if out { 1.0 } else { 0.25 }).min(0.5);
                            if out && half >= 0.5 {
                                self.view = None;
                            } else {
                                let u0 = (sx - half).clamp(0.0, 1.0 - 2.0 * half);
                                let v0 = (sy - halfv).clamp(0.0, 1.0 - 2.0 * halfv);
                                self.view = Some(Crop {
                                    u0,
                                    v0,
                                    u1: u0 + 2.0 * half,
                                    v1: v0 + 2.0 * halfv,
                                });
                            }
                        }
                    }
                }
                Cursor::Focus => {
                    if resp.clicked() {
                        if let Some(h) = resp.interact_pointer_pos() {
                            let (u, w) = to_norm(h);
                            let (sx, sy) = disp_to_src(u, w, q, flip);
                            self.focus_point = Some(frame_from_img(sx, sy));
                            if self.st.prefs.auto.af_on_focus_move {
                                self.do_autofocus();
                            }
                        }
                    }
                }
            }
        }
        let painter = ui.painter_at(canvas);
        // grid
        if self.show_grid {
            let g = self.st.prefs.grid;
            let col = Color32::from_rgb(g.color[0], g.color[1], g.color[2]);
            let n = 8;
            for k in 1..n {
                let t = k as f32 / n as f32;
                let x = shown.left() + t * shown.width();
                let y = shown.top() + t * shown.height();
                painter.line_segment(
                    [Pos2::new(x, shown.top()), Pos2::new(x, shown.bottom())],
                    Stroke::new(1.0, col.gamma_multiply(0.7)),
                );
                painter.line_segment(
                    [Pos2::new(shown.left(), y), Pos2::new(shown.right(), y)],
                    Stroke::new(1.0, col.gamma_multiply(0.7)),
                );
            }
        }
        // crop marquee
        if let Some(c) = self.crops.get(&self.frame).copied() {
            let (a0, b0) = img_from_frame(c.u0, c.v0);
            let (a1, b1) = img_from_frame(c.u1, c.v1);
            let a = src_to_disp(a0, b0, q, flip);
            let b = src_to_disp(a1, b1, q, flip);
            let r = Rect::from_two_pos(from_norm(a.0, a.1), from_norm(b.0, b.1)).intersect(shown);
            let dim = Color32::from_black_alpha(110);
            painter.rect_filled(
                Rect::from_min_max(shown.min, Pos2::new(shown.max.x, r.min.y)),
                0.0,
                dim,
            );
            painter.rect_filled(
                Rect::from_min_max(Pos2::new(shown.min.x, r.max.y), shown.max),
                0.0,
                dim,
            );
            painter.rect_filled(
                Rect::from_min_max(Pos2::new(shown.min.x, r.min.y), Pos2::new(r.min.x, r.max.y)),
                0.0,
                dim,
            );
            painter.rect_filled(
                Rect::from_min_max(Pos2::new(r.max.x, r.min.y), Pos2::new(shown.max.x, r.max.y)),
                0.0,
                dim,
            );
            for seg in egui::Shape::dashed_line(
                &[
                    r.left_top(),
                    r.right_top(),
                    r.right_bottom(),
                    r.left_bottom(),
                    r.left_top(),
                ],
                Stroke::new(1.0, Color32::WHITE),
                4.0,
                3.0,
            ) {
                painter.add(seg);
            }
            for corner in [
                r.left_top(),
                r.right_top(),
                r.left_bottom(),
                r.right_bottom(),
            ] {
                painter.rect_filled(
                    Rect::from_center_size(corner, Vec2::splat(5.0)),
                    0.0,
                    Color32::WHITE,
                );
            }
        }
        // focus point
        if let Some((fx, fy)) = self.focus_point {
            let (ix, iy) = img_from_frame(fx, fy);
            let d = src_to_disp(ix, iy, q, flip);
            let c = from_norm(d.0, d.1);
            if shown.contains(c) {
                painter.circle_stroke(
                    c,
                    7.0,
                    Stroke::new(1.5, Color32::from_rgb(0xFF, 0x40, 0x40)),
                );
                painter.line_segment(
                    [c - Vec2::X * 11.0, c + Vec2::X * 11.0],
                    Stroke::new(1.0, Color32::from_rgb(0xFF, 0x40, 0x40)),
                );
                painter.line_segment(
                    [c - Vec2::Y * 11.0, c + Vec2::Y * 11.0],
                    Stroke::new(1.0, Color32::from_rgb(0xFF, 0x40, 0x40)),
                );
            }
        }
        if self.analog_dirty {
            theme::icon(
                &painter,
                Rect::from_min_size(canvas.min + Vec2::new(4.0, 4.0), Vec2::splat(18.0)),
                Icon::Warning,
                Color32::BLACK,
            );
        }
    }

    /// The part of the preview image shown (digital zoom), in preview-image coordinates.
    fn view_on_image(&self) -> Crop {
        let Some(v) = self.view else {
            return Crop::FULL;
        };
        let pv = self.preview_cover();
        if pv != Crop::FULL {
            return Crop::FULL; // the preview itself is the zoomed area
        }
        v
    }

    /// Part of the frame (normalised scanner coords) covered by the current preview image.
    pub fn preview_cover(&self) -> Crop {
        self.covers.get(&self.frame).copied().unwrap_or(Crop::FULL)
    }

    fn sample_cursor(&mut self, sx: f32, sy: f32) {
        let Some(img) = &self.preview_img else {
            self.cursor_rgb = None;
            return;
        };
        let s = sample(img, sx, sy, 1);
        self.cursor_rgb = Some(s.map(|v| (v * 255.0).round() as u8));
        self.cursor_xy = Some((
            (sx * img.width as f32) as u32,
            (sy * img.height as f32) as u32,
        ));
    }

    /// `frac`: fraction of the frame (display orientation) shown in `img`.
    fn rulers(
        &self,
        p: &egui::Painter,
        inner: Rect,
        canvas: Rect,
        img: Option<Rect>,
        frac: (f32, f32),
    ) {
        let top = Rect::from_min_max(
            Pos2::new(canvas.left(), inner.top()),
            Pos2::new(canvas.right(), canvas.top()),
        );
        let left = Rect::from_min_max(
            Pos2::new(inner.left(), canvas.top()),
            Pos2::new(canvas.left(), canvas.bottom()),
        );
        for r in [top, left] {
            p.rect_filled(r, 0.0, Color32::from_gray(0xE8));
            p.rect_stroke(
                r,
                0.0,
                Stroke::new(1.0, Color32::from_gray(0x70)),
                StrokeKind::Inside,
            );
        }
        let Some(img) = img else { return };
        let (w, h) = self.output_px(self.frame);
        let crop_frac = {
            let c = self
                .crops
                .get(&self.frame)
                .copied()
                .unwrap_or(Crop::FULL)
                .norm();
            let rot = self.st.proc.rotate % 2 == 1;
            if rot {
                (c.v1 - c.v0, c.u1 - c.u0)
            } else {
                (c.u1 - c.u0, c.v1 - c.v0)
            }
        };
        // pixels of the final scan across the whole preview
        let full_w = w as f32 / crop_frac.0.max(1e-3) * frac.0;
        let full_h = h as f32 / crop_frac.1.max(1e-3) * frac.1;
        let font = FontId::proportional(8.5);
        for (horizontal, span_px, a, b) in [
            (true, full_w, img.left(), img.right()),
            (false, full_h, img.top(), img.bottom()),
        ] {
            let len = b - a;
            if len <= 1.0 || span_px <= 1.0 {
                continue;
            }
            let step = nice_step(span_px / (len / 60.0));
            let mut v = 0.0;
            while v <= span_px {
                let t = a + v / span_px * len;
                if horizontal {
                    p.line_segment(
                        [Pos2::new(t, top.bottom() - 6.0), Pos2::new(t, top.bottom())],
                        Stroke::new(1.0, Color32::BLACK),
                    );
                    p.text(
                        Pos2::new(t + 2.0, top.top() + 1.0),
                        Align2::LEFT_TOP,
                        format!("{}", v as u32),
                        font.clone(),
                        Color32::BLACK,
                    );
                } else {
                    p.line_segment(
                        [Pos2::new(left.right() - 6.0, t), Pos2::new(left.right(), t)],
                        Stroke::new(1.0, Color32::BLACK),
                    );
                    p.text(
                        Pos2::new(left.left() + 1.0, t + 1.0),
                        Align2::LEFT_TOP,
                        format!("{}", v as u32 / 100),
                        font.clone(),
                        Color32::BLACK,
                    );
                }
                let minor = step / 5.0;
                for k in 1..5 {
                    let tt = a + (v + minor * k as f32) / span_px * len;
                    if tt > b {
                        break;
                    }
                    if horizontal {
                        p.line_segment(
                            [
                                Pos2::new(tt, top.bottom() - 3.0),
                                Pos2::new(tt, top.bottom()),
                            ],
                            Stroke::new(1.0, Color32::from_gray(0x50)),
                        );
                    } else {
                        p.line_segment(
                            [
                                Pos2::new(left.right() - 3.0, tt),
                                Pos2::new(left.right(), tt),
                            ],
                            Stroke::new(1.0, Color32::from_gray(0x50)),
                        );
                    }
                }
                v += step;
            }
        }
    }

    fn drawer(&mut self, ui: &mut Ui, rect: Rect, ctx: &egui::Context) {
        let p = ui.painter().clone();
        p.rect_filled(rect, 2.0, Color32::from_gray(0x6A));
        p.rect_stroke(
            rect,
            2.0,
            Stroke::new(1.0, Color32::from_gray(0x30)),
            StrokeKind::Inside,
        );
        // refresh thumbnail textures
        let s = self.preview_settings(self.tab == PreviewTab::Natural);
        for (f, t) in self.thumbs.iter_mut() {
            if t.dirty || t.tex.is_none() {
                let (img, _) = process::process(&t.raw, &s);
                t.tex = Some(ctx.load_texture(
                    format!("thumb{f}"),
                    ColorImage::from_rgba_unmultiplied(
                        [img.width as usize, img.height as usize],
                        &img.to_rgba8(),
                    ),
                    TextureOptions::LINEAR,
                ));
                t.dirty = false;
            }
        }
        let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink(4.0)));
        let mut clicked: Option<(u32, egui::Modifiers)> = None;
        ui.horizontal(|ui| {
            let r = theme::icon_button(ui, Icon::Thumbnails, 20.0, true, true, "View Thumbnails");
            if r.clicked() {
                self.drawer_thumbs = !self.drawer_thumbs;
                if self.drawer_thumbs && self.thumbs.is_empty() {
                    self.do_thumbnails();
                }
            }
            if r.hovered() {
                self.help_text = "Show the frames as thumbnails (scans them if needed) or as frame numbers.".into();
            }
            ui.add_space(4.0);
            egui::ScrollArea::horizontal().show(ui, |ui| {
                ui.horizontal(|ui| {
                    for f in 1..=self.n_frames() {
                        let sel = self.selected.contains(&f) || (self.selected.is_empty() && f == self.frame);
                        let r = if self.drawer_thumbs {
                            let h = rect.height() - 16.0;
                            let (r, resp) = ui.allocate_exact_size(Vec2::new(h * 0.68 + 8.0, h), Sense::click());
                            let pp = ui.painter_at(r);
                            pp.rect_filled(r, 2.0, if sel { theme::SELECTION } else { Color32::from_gray(0x50) });
                            let inner = r.shrink(4.0);
                            match self.thumbs.get(&f).and_then(|t| t.tex.clone()) {
                                Some(tex) => {
                                    let ts = tex.size_vec2();
                                    let s = (inner.width() / ts.x).min((inner.height() - 12.0) / ts.y);
                                    let ir = Rect::from_center_size(Pos2::new(inner.center().x, inner.top() + (inner.height() - 12.0) / 2.0), ts * s);
                                    pp.image(tex.id(), ir, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                                }
                                None => {
                                    pp.rect_filled(Rect::from_min_max(inner.min, Pos2::new(inner.max.x, inner.max.y - 12.0)), 0.0, Color32::from_gray(0x3A));
                                }
                            }
                            pp.text(Pos2::new(inner.center().x, inner.bottom() - 5.0), Align2::CENTER_CENTER, f.to_string(), FontId::proportional(10.0), Color32::WHITE);
                            resp
                        } else {
                            let (r, resp) = ui.allocate_exact_size(Vec2::new(20.0, 18.0), Sense::click());
                            let pp = ui.painter_at(r);
                            pp.rect_filled(r, 1.0, if sel { Color32::WHITE } else { Color32::from_gray(0x20) });
                            pp.rect_stroke(r, 1.0, Stroke::new(1.0, Color32::from_gray(0xB0)), StrokeKind::Inside);
                            pp.text(r.center(), Align2::CENTER_CENTER, f.to_string(), FontId::proportional(11.0), if sel { Color32::BLACK } else { Color32::WHITE });
                            resp
                        };
                        if r.clicked() {
                            clicked = Some((f, ui.input(|i| i.modifiers)));
                        }
                        if r.hovered() {
                            self.help_text = "Click to select a frame; Ctrl+click to add it, Shift+click to select a range.".into();
                        }
                    }
                });
            });
        });
        if let Some((f, m)) = clicked {
            if m.command || m.ctrl {
                if !self.selected.insert(f) {
                    self.selected.remove(&f);
                }
                if self.selected.len() == 1 {
                    self.frame = *self.selected.iter().next().unwrap();
                }
            } else if m.shift {
                let (a, b) = (self.frame.min(f), self.frame.max(f));
                self.selected = (a..=b).collect();
            } else {
                self.selected = [f].into();
                self.frame = f;
                self.view = None;
            }
            self.proc_dirty = true;
        }
    }

    pub fn progress_window(&mut self, ctx: &egui::Context, area: Rect) {
        let mut open = self.progress_open;
        egui::Window::new("Progress Window")
            .id(egui::Id::new("progress_window"))
            .title_bar(false)
            .default_pos(area.min + Vec2::new(12.0, 12.0))
            .default_width(230.0)
            .resizable(false)
            .collapsible(false)
            .constrain_to(area)
            .show(ctx, |ui| {
                if theme::title_bar(ui, "Progress Window", true) {
                    open = false;
                }
                ui.set_width(220.0);
                ui.label(if self.busy {
                    self.task.clone()
                } else {
                    "No scanning items".into()
                });
                ui.horizontal(|ui| {
                    ui.add(
                        egui::ProgressBar::new(if self.busy { self.progress } else { 0.0 })
                            .desired_width(150.0)
                            .desired_height(12.0),
                    );
                    if ui
                        .add_enabled(self.busy, egui::Button::new("Stop"))
                        .clicked()
                    {
                        self.cancel_task();
                    }
                });
                ui.horizontal(|ui| {
                    let (r, resp) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::click());
                    theme::triangle(
                        ui.painter(),
                        r.center(),
                        9.0,
                        if self.progress_details {
                            Dir::Down
                        } else {
                            Dir::Right
                        },
                        theme::TEXT,
                    );
                    if resp.clicked() {
                        self.progress_details = !self.progress_details;
                    }
                    ui.label(if self.busy {
                        self.status.clone()
                    } else {
                        String::new()
                    });
                });
                if self.progress_details {
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut self.progress_tab, 0, "Queue");
                        ui.selectable_value(&mut self.progress_tab, 1, "Log");
                    });
                    egui::Frame::new()
                        .fill(Color32::WHITE)
                        .stroke(Stroke::new(1.0, theme::SHADOW))
                        .show(ui, |ui| {
                            ui.set_min_height(110.0);
                            ui.set_width(210.0);
                            egui::ScrollArea::vertical()
                                .max_height(110.0)
                                .stick_to_bottom(true)
                                .show(ui, |ui| {
                                    if self.progress_tab == 0 {
                                        if self.queue.is_empty() {
                                            ui.small("No scanning items");
                                        }
                                        for q in &self.queue {
                                            ui.small(q);
                                        }
                                    } else {
                                        for l in &self.log {
                                            ui.small(l);
                                        }
                                    }
                                });
                        });
                }
            });
        self.progress_open = open;
    }
}

fn nice_step(raw: f32) -> f32 {
    let p = 10f32.powf(raw.max(1.0).log10().floor());
    for m in [1.0, 2.0, 5.0, 10.0] {
        if p * m >= raw {
            return p * m;
        }
    }
    p * 10.0
}

pub fn human_size(b: u64) -> String {
    let b = b as f64;
    if b >= 1024.0 * 1024.0 {
        format!("{:.1} MB", b / 1024.0 / 1024.0)
    } else {
        format!("{:.0} KB", b / 1024.0)
    }
}

/// Mean colour (0..1) of a `size`×`size` square around normalised (x, y).
pub fn sample(img: &ocs_core::RawImage, x: f32, y: f32, size: u32) -> [f32; 3] {
    let (w, h) = (img.width.max(1), img.height.max(1));
    let cx = ((x * w as f32) as i64).clamp(0, w as i64 - 1);
    let cy = ((y * h as f32) as i64).clamp(0, h as i64 - 1);
    let r = (size.max(1) as i64 - 1) / 2;
    let mut acc = [0f64; 3];
    let mut n = 0.0f64;
    let ch = img.channels;
    for yy in (cy - r).max(0)..=(cy + r).min(h as i64 - 1) {
        for xx in (cx - r).max(0)..=(cx + r).min(w as i64 - 1) {
            for (c, a) in acc.iter_mut().enumerate() {
                *a += img.px(xx as u32, yy as u32, (c as u8).min(ch - 1)) as f64;
            }
            n += 1.0;
        }
    }
    acc.map(|a| (a / n.max(1.0) / 65535.0) as f32)
}
