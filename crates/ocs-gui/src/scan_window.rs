//! The scan window (Nikon Scan's "Nikon COOLSCAN … @ USB" window): control area on the
//! left, thumbnail drawer, "Processed" / "Natural" preview tabs and the interactive help
//! line at the bottom.

use std::collections::BTreeMap;

use eframe::egui::{
    self, Align2, Color32, ColorImage, FontId, Pos2, Rect, Sense, Stroke, StrokeKind,
    TextureOptions, Ui, Vec2,
};

use ocs_core::process::{self, DustMode, ProcessSettings};

use crate::app::{disp_to_src, src_to_disp, App, Crop, Cursor, PreviewTab};
use crate::crop;
use crate::settings::FilmKind;
use crate::theme::{self, Dir, Icon};

const CONTROL_W: f32 = 164.0;
/// Height of the frame position editor under the vignettes.
const EDITOR_H: f32 = 112.0;

impl App {
    pub fn scan_window(&mut self, ctx: &egui::Context, area: Rect) {
        let title = self.device.as_ref().map(|d| d.title()).unwrap_or_default();
        let mut open = self.scan_window_open;
        let mut frame = egui::Frame::window(&ctx.style())
            .fill(theme::pal().panel)
            .inner_margin(egui::Margin::same(8));
        if self.target == crate::app::Target::Scan && self.docs.iter().any(|d| d.edit.is_some()) {
            frame = frame.stroke(Stroke::new(1.5, theme::pal().accent));
        }
        let max = self.scan_maximized;
        let mut toggle_max = false;
        // a maximized window has its own id, so that restoring brings back the old geometry
        let mut win = egui::Window::new(title.clone())
            .id(egui::Id::new(if max {
                "scan_window_max"
            } else {
                "scan_window"
            }))
            .title_bar(false)
            .frame(frame)
            .constrain_to(area)
            .collapsible(false);
        win = if max {
            // leave the tool palette's column free while it is open
            let gap = if self.palette_open { 346.0 } else { 0.0 };
            win.fixed_pos(area.min)
                .fixed_size(area.size() - Vec2::new(18.0 + gap, 18.0))
                .resizable(false)
                .movable(false)
        } else {
            win.default_pos(area.min + Vec2::new(268.0, 12.0))
                .default_size(Vec2::new(
                    (area.width() - 268.0 - 360.0).clamp(600.0, 880.0),
                    (area.height() - 30.0).clamp(600.0, 700.0),
                ))
                .min_size(Vec2::new(600.0, 600.0))
                .resizable(true)
        };
        let shown = win.show(ctx, |ui| {
            match theme::title_bar_ex(ui, &title, true, Some(max)) {
                theme::TitleAction::Close => open = false,
                theme::TitleAction::ToggleMaximize => toggle_max = true,
                theme::TitleAction::None => {}
            }
            self.help_text.clear();
            let total = ui.available_rect_before_wrap();
            let status_h = 18.0;
            let body = Rect::from_min_max(
                total.min,
                Pos2::new(total.max.x, total.max.y - status_h - 4.0),
            );
            let control = Rect::from_min_size(body.min, Vec2::new(CONTROL_W, body.height()));
            let preview = Rect::from_min_max(Pos2::new(control.max.x + 8.0, body.min.y), body.max);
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
            p.text(
                status.left_center() + Vec2::new(2.0, 1.0),
                Align2::LEFT_CENTER,
                &self.help_text,
                FontId::proportional(11.5),
                theme::pal().text_dim,
            );
        });
        self.scan_window_open = open;
        // a click in the scan window makes it the window edited by the tool palette
        if let Some(ir) = shown {
            let pressed = ctx.input(|i| {
                if i.pointer.primary_pressed() {
                    i.pointer.press_origin()
                } else {
                    None
                }
            });
            if let Some(p) = pressed {
                if ir.response.rect.contains(p) && ctx.layer_id_at(p) == Some(ir.response.layer_id)
                {
                    self.activate(crate::app::Target::Scan);
                }
            }
        }
        if toggle_max {
            self.scan_maximized = !self.scan_maximized;
        }
    }

    fn hint(&mut self, r: &egui::Response, text: &str) {
        if r.hovered() {
            self.help_text = text.to_string();
        }
    }

    fn control_area(&mut self, ui: &mut Ui, rect: Rect) {
        // control column: a rounded card
        let p = ui.painter().clone();
        p.rect_filled(rect, 10.0, theme::pal().control);
        p.rect_stroke(
            rect,
            10.0,
            Stroke::new(1.0, theme::pal().border),
            StrokeKind::Inside,
        );
        let ready = self.ready();
        let connected = self.device.is_some();
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.add_space((CONTROL_W - 3.0 * 30.0 - 2.0 * 8.0) / 2.0);
            ui.spacing_mut().item_spacing.x = 8.0;
            let r = theme::icon_button(ui, Icon::Eject, 30.0, ready, true, "Eject Film");
            self.hint(&r, "Eject the film or the film holder.");
            if r.clicked() {
                self.do_eject();
            }
            let r = theme::icon_button(ui, Icon::AutoFocus, 30.0, ready, true, "Auto Focus");
            self.hint(
                &r,
                "Focus the scanner on the focus point (center of the frame by default).",
            );
            if r.clicked() {
                self.do_autofocus();
            }
            let r = theme::icon_button(ui, Icon::AutoExposure, 30.0, ready, true, "Auto Exposure");
            self.hint(&r, "Perform a preview with automatic exposure.");
            if r.clicked() {
                self.do_autoexposure();
            }
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.add_space((CONTROL_W - 2.0 * 30.0 - 8.0) / 2.0);
            ui.spacing_mut().item_spacing.x = 8.0;
            let has_view = self.view.is_some() || self.preview_cover() != Crop::FULL;
            let r = theme::icon_button(ui, Icon::ZoomOut, 30.0, has_view, true, "Zoom Out");
            self.hint(&r, "Zoom out to the whole frame.");
            if r.clicked() {
                self.zoom_out();
            }
            let has_crop = self.crops.get(&self.frame).is_some_and(|c| !c.is_full());
            let r = theme::icon_button(ui, Icon::ZoomIn, 30.0, has_crop && self.preview_tex.is_some(), true, "Zoom In");
            self.hint(&r, "Zoom in on the crop selected in the preview area (re-previewed at a higher resolution).");
            if r.clicked() {
                self.zoom_in();
            }
        });
        ui.add_space(10.0);
        let w = CONTROL_W - 20.0;
        ui.horizontal(|ui| {
            ui.add_space(10.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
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
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.add_space((CONTROL_W - 3.0 * 40.0 - 2.0 * 6.0) / 2.0);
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
            ui.add_space(6.0);
            let r = theme::gem_button(ui, "Help", Color32::from_rgb(0x30, 0xC0, 0xA8), true, false);
            self.hint(&r, "Show information about OpenCoolScan.");
            if r.clicked() {
                self.dlg.about = true;
            }
            ui.add_space(6.0);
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
        ui.add_space(8.0);
        self.info_panel(ui);
        // Preview / Scan
        let bottom = Rect::from_min_max(Pos2::new(rect.min.x, rect.max.y - 76.0), rect.max);
        let mut b = ui.new_child(egui::UiBuilder::new().max_rect(bottom));
        b.horizontal(|ui| {
            ui.add_space((CONTROL_W - 2.0 * 58.0 - 18.0) / 2.0);
            let busy_preview = self.busy && self.task.contains("preview");
            let r = theme::round_button(ui, "Preview", ready, busy_preview);
            let n = self.scan_frames().len();
            self.hint(
                &r,
                &if n > 1 {
                    format!("Preview the {n} selected frames.")
                } else {
                    "Perform a preview scan and place the image into the Preview Area.".into()
                },
            );
            if r.clicked() {
                self.do_preview();
            }
            ui.add_space(18.0);
            let busy_scan =
                self.busy && (self.task.contains("scan") || self.task.contains("Batch"));
            // during the re-previews, Scan queues the scan behind them
            let r = theme::round_button(ui, "Scan", ready || self.repreview.running(), busy_scan);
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
        let w = CONTROL_W - 20.0;
        let h = (ui.available_height() - 88.0).max(80.0);
        ui.horizontal(|ui| {
            ui.add_space(10.0);
            let (r, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
            let p = ui.painter_at(r);
            theme::card(&p, r, theme::pal().info_bg);
            let text_rect = r.shrink(8.0);
            let mut lines: Vec<(String, String)> = vec![];
            let (pw, ph) = self.output_px(self.frame);
            lines.push(("W:".into(), pw.to_string()));
            lines.push(("H:".into(), ph.to_string()));
            lines.push((
                "Holder:".into(),
                match self.holder_frames() {
                    0 => "None".into(),
                    1 => "Slide".into(),
                    n => format!("{n} frames"),
                },
            ));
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
                match self.effective_proc(false).dust {
                    DustMode::Off => "Off".into(),
                    d => d.label().to_string(),
                },
            ));
            let sh = &pr.shadows_highlights;
            lines.push((
                "Shadows/Highlights:".into(),
                off_or(
                    self.st.enables.shadows_highlights && !sh.is_identity(),
                    format!(
                        "{} / {}",
                        (sh.shadows.amount * 100.0).round(),
                        (sh.highlights.amount * 100.0).round()
                    ),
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
            let pl = theme::pal();
            p.text(
                text_rect.left_top(),
                Align2::LEFT_TOP,
                "INFORMATION",
                FontId::proportional(9.5),
                pl.text_dim,
            );
            let mut y = text_rect.top() + 20.0;
            for (k, v) in &lines {
                if y > text_rect.bottom() - 30.0 {
                    break;
                }
                p.text(
                    Pos2::new(text_rect.left(), y),
                    Align2::LEFT_CENTER,
                    k.trim_end_matches(':'),
                    font.clone(),
                    pl.text_dim,
                );
                p.text(
                    Pos2::new(text_rect.right(), y),
                    Align2::RIGHT_CENTER,
                    v,
                    font.clone(),
                    if v == "Off" || v == "Neutral" {
                        pl.disabled
                    } else {
                        pl.text
                    },
                );
                y += 13.0;
            }
            p.line_segment(
                [
                    Pos2::new(text_rect.left(), text_rect.bottom() - 26.0),
                    Pos2::new(text_rect.right(), text_rect.bottom() - 26.0),
                ],
                Stroke::new(1.0, pl.border),
            );
            // R G B under the cursor
            let rgb = self.cursor_rgb;
            let chan = [
                Color32::from_rgb(0xFF, 0x6B, 0x6B),
                Color32::from_rgb(0x5C, 0xD6, 0x7A),
                Color32::from_rgb(0x5C, 0x9D, 0xFF),
            ];
            for (i, l) in ["R", "G", "B"].iter().enumerate() {
                let x = text_rect.left() + 12.0 + i as f32 * (text_rect.width() - 24.0) / 2.0;
                p.text(
                    Pos2::new(x, text_rect.bottom() - 4.0),
                    Align2::CENTER_CENTER,
                    l,
                    FontId::proportional(9.5),
                    chan[i],
                );
                let v = rgb.map(|c| c[i].to_string()).unwrap_or_else(|| "-".into());
                p.text(
                    Pos2::new(x, text_rect.bottom() - 16.0),
                    Align2::CENTER_CENTER,
                    v,
                    font.clone(),
                    pl.text,
                );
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
                self.frame_states
                    .previewing(&[self.frame], self.frame, &self.st);
                self.repreview.previewing(&[self.frame]);
                self.progress_open = true;
                self.pending_cover = c;
                self.send(
                    "Acquiring preview",
                    crate::worker::Cmd::PreviewArea {
                        params,
                        hdr_ev: self.st.hdr_ev,
                    },
                );
            }
        }
        self.proc_dirty = true;
    }

    fn preview_panel(&mut self, ui: &mut Ui, rect: Rect, ctx: &egui::Context) {
        let p = ui.painter().clone();
        let pl = theme::pal();
        // Processed / Natural: a segmented control
        let tab_h = 24.0;
        let seg_w = 86.0;
        let seg = Rect::from_min_size(rect.min, Vec2::new(seg_w * 2.0, tab_h));
        p.rect_filled(seg, 8.0, pl.surface);
        p.rect_stroke(seg, 8.0, Stroke::new(1.0, pl.border), StrokeKind::Inside);
        for (i, (t, label)) in [
            (PreviewTab::Processed, "Processed"),
            (PreviewTab::Natural, "Natural"),
        ]
        .into_iter()
        .enumerate()
        {
            let r = Rect::from_min_size(
                Pos2::new(seg.left() + i as f32 * seg_w, seg.top()),
                Vec2::new(seg_w, tab_h),
            )
            .shrink(2.0);
            let resp = ui.interact(r, ui.id().with(label), Sense::click());
            let active = self.tab == t;
            if active {
                p.rect_filled(r, 6.0, pl.accent);
            } else if resp.hovered() {
                p.rect_filled(r, 6.0, pl.surface2);
            }
            p.text(
                r.center(),
                Align2::CENTER_CENTER,
                label,
                FontId::proportional(12.0),
                if active { pl.on_accent } else { pl.text_dim },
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
        }
        // HDR before/after comparison of the preview
        {
            let step = self.preview_bracket_step();
            let hdr = self.st.hdr_ev > 0.0 && step.is_some();
            let r = Rect::from_min_size(
                Pos2::new(seg.right() + 10.0, seg.top()),
                Vec2::new(150.0, tab_h),
            );
            let resp = ui.interact(r, ui.id().with("preview_compare"), Sense::click());
            let on = self.preview_compare && hdr;
            let (fill, text) = if on {
                (pl.accent, pl.on_accent)
            } else if !hdr {
                (pl.surface, pl.disabled)
            } else if resp.hovered() {
                (pl.surface2, pl.text)
            } else {
                (pl.surface, pl.text_dim)
            };
            p.rect_filled(r, 8.0, fill);
            p.rect_stroke(r, 8.0, Stroke::new(1.0, pl.border), StrokeKind::Inside);
            p.text(
                r.center(),
                Align2::CENTER_CENTER,
                "Compare HDR off / on",
                FontId::proportional(12.0),
                text,
            );
            if resp.clicked() && hdr {
                self.preview_compare = !self.preview_compare;
                self.proc_dirty = true;
            }
            if resp.hovered() {
                self.help_text = if hdr {
                    "Compare the preview without HDR (left) and with HDR (right): drag the divider."
                        .into()
                } else {
                    "Turn on HDR Scanning in Scanner Extras, then click Preview to compare without and with HDR.".into()
                };
            }
            // the preview does not match the HDR setting any more: say so (nothing is
            // rescanned on its own, like Nikon Scan's Analog Gain warning)
            let stale = self.st.hdr_ev > 0.0
                && self.real_previews.contains(&self.frame)
                && step != Some(self.st.hdr_ev);
            if stale {
                let text = match step {
                    Some(s) => format!(
                        "\u{26a0} HDR \u{b1}{s} \u{2192} \u{b1}{} EV: Preview again",
                        self.st.hdr_ev
                    ),
                    None => "\u{26a0} No HDR in this preview: Preview again".to_string(),
                };
                let g = p.layout_no_wrap(text, FontId::proportional(12.0), pl.warning);
                let nr = Rect::from_min_size(
                    Pos2::new(r.right() + 10.0, seg.center().y - g.size().y / 2.0),
                    g.size(),
                );
                let nresp = ui.interact(nr, ui.id().with("hdr_stale"), Sense::click());
                p.galley(nr.min, g, pl.warning);
                if nresp.hovered() {
                    p.line_segment(
                        [nr.left_bottom(), nr.right_bottom()],
                        Stroke::new(1.0, pl.warning),
                    );
                    self.help_text =
                        "The HDR setting changed since this preview: click to preview again."
                            .into();
                }
                if nresp.clicked() && self.ready() {
                    self.do_preview();
                }
            }
        }
        let body = Rect::from_min_max(Pos2::new(rect.left(), rect.top() + tab_h + 8.0), rect.max);
        p.rect_filled(body, 10.0, pl.control);
        p.rect_stroke(body, 10.0, Stroke::new(1.0, pl.border), StrokeKind::Inside);
        let mut inner = body.shrink(8.0);
        // thumbnail drawer handle
        if self.device.is_some() {
            let tab = Rect::from_min_size(
                Pos2::new(body.left() + 6.0, body.top() + 8.0),
                Vec2::new(16.0, 64.0),
            );
            let resp = ui.interact(tab, ui.id().with("drawer_tab"), Sense::click());
            p.rect_filled(
                tab,
                8.0,
                if resp.hovered() || self.drawer_open {
                    pl.surface2
                } else {
                    pl.surface
                },
            );
            p.rect_stroke(
                tab,
                8.0,
                Stroke::new(1.0, if resp.hovered() { pl.accent } else { pl.border }),
                StrokeKind::Inside,
            );
            theme::chevron(
                &p,
                Pos2::new(tab.center().x, tab.top() + 13.0),
                7.0,
                if self.drawer_open { Dir::Up } else { Dir::Down },
                pl.text_dim,
            );
            for i in 0..3 {
                p.circle_filled(
                    Pos2::new(tab.center().x, tab.top() + 30.0 + i as f32 * 8.0),
                    1.6,
                    pl.text_dim,
                );
            }
            if resp.clicked() {
                self.drawer_open = !self.drawer_open;
            }
            if resp.hovered() {
                self.help_text =
                    "Show or hide the thumbnail drawer, to select the frames to preview or scan."
                        .into();
            }
            inner.min.x = tab.right() + 6.0;
            if self.drawer_open {
                let dh = if !self.strip_adapter() {
                    44.0
                } else if self.drawer_thumbs {
                    124.0
                } else {
                    38.0
                } + if self.strip_edit && self.strip.is_some() {
                    EDITOR_H
                } else {
                    0.0
                };
                let drawer = Rect::from_min_size(inner.min, Vec2::new(inner.width(), dh));
                self.drawer(
                    &mut ui.new_child(egui::UiBuilder::new().max_rect(drawer)),
                    drawer,
                    ctx,
                );
                inner.min.y += dh + 6.0;
            }
        }
        // rulers + preview image
        let ruler = 16.0;
        let canvas = Rect::from_min_max(inner.min + Vec2::new(ruler, ruler), inner.max);
        p.rect_filled(canvas, 6.0, pl.canvas);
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
                theme::pal().text_dim,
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
        if self.preview_compare {
            if let Some(before) = self.preview_before_tex.clone() {
                self.preview_divider(ui, &p, shown, uv, &before);
            }
        }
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
        // crop <-> display coordinates (rectangles stay rectangles under rotation/flip)
        let crop_to_disp = |c: Crop| {
            let (a0, b0) = img_from_frame(c.u0, c.v0);
            let (a1, b1) = img_from_frame(c.u1, c.v1);
            let a = src_to_disp(a0, b0, q, flip);
            let b = src_to_disp(a1, b1, q, flip);
            Rect::from_two_pos(Pos2::new(a.0, a.1), Pos2::new(b.0, b.1))
        };
        let disp_to_crop = |r: Rect| {
            let a = disp_to_src(r.min.x, r.min.y, q, flip);
            let b = disp_to_src(r.max.x, r.max.y, q, flip);
            let (a, b) = (frame_from_img(a.0, a.1), frame_from_img(b.0, b.1));
            Crop {
                u0: a.0,
                v0: a.1,
                u1: b.0,
                v1: b.1,
            }
            .norm()
        };
        // imposed ratio, in display units: k = ratio * displayed height / displayed width
        let ratio_k = {
            let (fw, fh) = self.frame_mm(self.frame);
            let (fw, fh) = (fw as f32, fh as f32);
            let (cw, ch) = ((pv.u1 - pv.u0) * fw, (pv.v1 - pv.v0) * fh);
            let rot = q % 2 == 1;
            let (wd, hd) = if rot { (ch, cw) } else { (cw, ch) };
            let frame_ratio = if rot { fh / fw } else { fw / fh };
            let c = &self.st.crop;
            c.aspect
                .ratio(frame_ratio, c.aspect_custom, c.portrait)
                .map(|r| r * hd / wd.max(1e-6))
        };
        if std::mem::take(&mut self.crop_aspect_dirty) {
            if let Some(k) = ratio_k {
                let cur = self.crops.get(&self.frame).copied().map(crop_to_disp);
                let r = cur
                    .map(|r| crop::fit_ratio(r, k))
                    .unwrap_or_else(|| crop::largest(k));
                self.crops.insert(self.frame, disp_to_crop(r));
            }
        }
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
                    // the marquee in display coordinates, and on screen
                    let cur = self.crops.get(&self.frame).copied().map(crop_to_disp);
                    let on_screen = cur.map(|r| {
                        Rect::from_two_pos(from_norm(r.min.x, r.min.y), from_norm(r.max.x, r.max.y))
                    });
                    let grip_under = |h: Pos2| {
                        on_screen
                            .and_then(|sr| crop::grip_at(sr, h, 7.0))
                            .unwrap_or(crop::Grip::New)
                    };
                    if let Some(h) = resp.hover_pos() {
                        let g = self.crop_drag.map(|d| d.0).unwrap_or_else(|| grip_under(h));
                        ctx.set_cursor_icon(g.cursor());
                        if g != crop::Grip::New {
                            self.help_text = "Drag the handles to resize the crop, drag inside it to move it; double-click outside to clear it.".into();
                        }
                    }
                    if resp.drag_started() {
                        // where the button went down, not where the pointer is now: a fast
                        // drag has already left the handle when the drag is recognised
                        let origin = ui
                            .input(|i| i.pointer.press_origin())
                            .or(resp.interact_pointer_pos());
                        if let Some(h) = origin {
                            let (u, w) = to_norm(h);
                            self.crop_drag = Some((
                                grip_under(h),
                                cur.unwrap_or(Rect::NOTHING),
                                Pos2::new(u, w),
                            ));
                        }
                    }
                    if resp.dragged() {
                        if let (Some((g, start, from)), Some(h)) =
                            (self.crop_drag, resp.interact_pointer_pos())
                        {
                            let (u, w) = to_norm(h);
                            let r = crop::drag(g, start, from, Pos2::new(u, w), ratio_k);
                            self.crops.insert(self.frame, disp_to_crop(r));
                        }
                    }
                    if resp.drag_stopped() {
                        self.crop_drag = None;
                        if let Some(c) = self.crops.get(&self.frame) {
                            if (c.u1 - c.u0) < 0.02 || (c.v1 - c.v0) < 0.02 {
                                self.crops.remove(&self.frame);
                            }
                        }
                    }
                    if resp.double_clicked() {
                        let outside = resp
                            .interact_pointer_pos()
                            .is_some_and(|h| grip_under(h) == crop::Grip::New);
                        if outside {
                            self.crops.remove(&self.frame);
                        }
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
            // resize handles: corners and edge midpoints
            let pl = theme::pal();
            for hpt in [
                r.left_top(),
                r.right_top(),
                r.left_bottom(),
                r.right_bottom(),
                r.center_top(),
                r.center_bottom(),
                r.left_center(),
                r.right_center(),
            ] {
                let hr = Rect::from_center_size(hpt, Vec2::splat(9.0));
                painter.rect_filled(hr, 2.0, Color32::WHITE);
                painter.rect_stroke(hr, 2.0, Stroke::new(1.5, pl.accent), StrokeKind::Inside);
            }
            // rule-of-thirds guides while adjusting
            if self.crop_drag.is_some() {
                for t in [1.0 / 3.0, 2.0 / 3.0] {
                    let x = r.left() + t * r.width();
                    let y = r.top() + t * r.height();
                    painter.line_segment(
                        [Pos2::new(x, r.top()), Pos2::new(x, r.bottom())],
                        Stroke::new(1.0, Color32::from_white_alpha(90)),
                    );
                    painter.line_segment(
                        [Pos2::new(r.left(), y), Pos2::new(r.right(), y)],
                        Stroke::new(1.0, Color32::from_white_alpha(90)),
                    );
                }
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
        let pl = theme::pal();
        let (tick, minor_tick) = (pl.text_dim, pl.disabled);
        // rulers: no box, just ticks on the card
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
        let font = FontId::proportional(9.0);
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
                        [
                            Pos2::new(t, top.bottom() - 6.0),
                            Pos2::new(t, top.bottom() - 1.0),
                        ],
                        Stroke::new(1.0, tick),
                    );
                    p.text(
                        Pos2::new(t + 2.0, top.top()),
                        Align2::LEFT_TOP,
                        format!("{}", v as u32),
                        font.clone(),
                        tick,
                    );
                } else {
                    p.line_segment(
                        [
                            Pos2::new(left.right() - 6.0, t),
                            Pos2::new(left.right() - 1.0, t),
                        ],
                        Stroke::new(1.0, tick),
                    );
                    p.text(
                        Pos2::new(left.left(), t + 1.0),
                        Align2::LEFT_TOP,
                        format!("{}", v as u32 / 100),
                        font.clone(),
                        tick,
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
                                Pos2::new(tt, top.bottom() - 1.0),
                            ],
                            Stroke::new(1.0, minor_tick),
                        );
                    } else {
                        p.line_segment(
                            [
                                Pos2::new(left.right() - 3.0, tt),
                                Pos2::new(left.right() - 1.0, tt),
                            ],
                            Stroke::new(1.0, minor_tick),
                        );
                    }
                }
                v += step;
            }
        }
    }

    fn drawer(&mut self, ui: &mut Ui, rect: Rect, ctx: &egui::Context) {
        let p = ui.painter().clone();
        let pl = theme::pal();
        p.rect_filled(rect, 8.0, pl.canvas);
        // no strip holder: say what the scanner sees instead of an empty strip
        if !self.strip_adapter() {
            let frames = self.holder_frames();
            let mut ui =
                ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink2(Vec2::new(12.0, 6.0))));
            ui.horizontal_centered(|ui| {
                let (icon, msg) = if frames == 0 {
                    (
                        Icon::Warning,
                        "No film holder detected: insert the SA-21 strip holder.",
                    )
                } else {
                    (
                        Icon::Thumbnails,
                        "Slide mount: one frame. Use the SA-21 for film strips.",
                    )
                };
                let (r, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
                theme::icon(ui.painter(), r, icon, pl.text_dim);
                ui.label(egui::RichText::new(msg).color(pl.text_dim));
                if ui
                    .add_enabled(self.ready(), egui::Button::new("Rescan"))
                    .on_hover_text("Check the film holder again")
                    .clicked()
                {
                    let _ = self.tx.send(crate::worker::Cmd::Poll);
                }
            });
            return;
        }
        // each vignette with its frame's own settings, always landscape like Nikon Scan's
        // strip
        let vignette = |f: u32| {
            let mut s = self.frame_preview_settings(f, false);
            s.rotate = crate::app::strip_rotation(s.rotate);
            s.dust = ocs_core::process::DustMode::Off;
            s.unscratch = 0.0;
            s.despot = false;
            s.grain = 0.0;
            s
        };
        let settings: BTreeMap<u32, ProcessSettings> = self
            .thumbs
            .iter()
            .filter(|(_, t)| t.dirty || t.tex.is_none())
            .map(|(&f, _)| (f, vignette(f)))
            .collect();
        for (f, t) in self.thumbs.iter_mut() {
            if let Some(s) = settings.get(f) {
                let (img, _) = process::process(&t.raw, s);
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
        let editor_h = if self.strip_edit && self.strip.is_some() {
            EDITOR_H
        } else {
            0.0
        };
        let top = Rect::from_min_max(rect.min, Pos2::new(rect.max.x, rect.max.y - editor_h));
        let mut ui2 = ui.new_child(egui::UiBuilder::new().max_rect(top.shrink(5.0)));
        let mut clicked: Option<(u32, egui::Modifiers, bool)> = None;
        let mut copy_settings = false;
        let can_copy = self.can_copy_settings();
        // landscape proportions of a frame
        let frame_aspect = {
            let a = self
                .caps()
                .map(|c| c.boundary_x as f32 / c.boundary_y.max(1) as f32)
                .unwrap_or(0.66);
            a.max(1.0 / a)
        };
        let ready = self.ready();
        let has_strip = self.strip.is_some();
        ui2.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 5.0;
                let r = theme::icon_button(ui, Icon::Thumbnails, 24.0, true, true, if self.drawer_thumbs { "Show frame numbers" } else { "Show thumbnails" });
                if self.drawer_thumbs {
                    ui.painter().rect_stroke(r.rect, theme::RADIUS, Stroke::new(1.5, pl.accent), StrokeKind::Inside);
                }
                if r.clicked() {
                    self.drawer_thumbs = !self.drawer_thumbs;
                }
                let r = ui.add_enabled(ready, egui::Button::new(egui::RichText::new("Reload").size(11.0)).min_size(Vec2::new(54.0, 20.0)));
                if r.hovered() {
                    self.help_text = "Scan the whole strip at low resolution, find the frames and make the vignettes.".into();
                }
                if r.clicked() {
                    self.do_detect();
                }
                let r = ui.add_enabled(has_strip, egui::Button::new(egui::RichText::new("Positions").size(11.0)).selected(self.strip_edit).min_size(Vec2::new(54.0, 20.0)));
                if r.hovered() {
                    self.help_text = "Adjust where each frame is scanned on the strip (drag the frames).".into();
                }
                if r.clicked() {
                    self.strip_edit = !self.strip_edit;
                }
            });
            ui.add_space(4.0);
            egui::ScrollArea::horizontal().show(ui, |ui| {
                ui.horizontal_top(|ui| {
                    for f in 1..=self.n_frames() {
                        let sel = self.selected.contains(&f) || (self.selected.is_empty() && f == self.frame);
                        let r = if self.drawer_thumbs {
                            let h = top.height() - 22.0; // room for the scroll bar
                            let img_h = h - 25.0;
                            let tex = self.thumbs.get(&f).and_then(|t| t.tex.clone());
                            let aspect = tex.as_ref().map(|t| t.size_vec2().x / t.size_vec2().y.max(1.0)).unwrap_or(frame_aspect);
                            let (r, resp) = ui.allocate_exact_size(Vec2::new(img_h * aspect + 10.0, h), Sense::click());
                            let pp = ui.painter_at(r.expand(1.0));
                            pp.rect_filled(r, 6.0, if resp.hovered() { pl.surface2 } else { pl.surface });
                            if sel {
                                pp.rect_stroke(r, 6.0, Stroke::new(2.0, pl.accent), StrokeKind::Inside);
                            }
                            let ir = Rect::from_min_size(r.min + Vec2::new(5.0, 5.0), Vec2::new(img_h * aspect, img_h));
                            match tex {
                                Some(tex) => {
                                    pp.image(tex.id(), ir, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                                }
                                None => {
                                    pp.rect_filled(ir, 4.0, pl.canvas);
                                    pp.text(ir.center(), Align2::CENTER_CENTER, f.to_string(), FontId::proportional(22.0), pl.disabled);
                                }
                            }
                            pp.text(Pos2::new(r.center().x, r.bottom() - 9.0), Align2::CENTER_CENTER, f.to_string(), FontId::proportional(11.5), if sel { pl.accent } else { pl.text_dim });
                            if self.frame_hdr(f) {
                                theme::hdr_badge(&pp, ir.right_top() + Vec2::new(-3.0, 3.0));
                            }
                            resp
                        } else {
                            let (r, resp) = ui.allocate_exact_size(Vec2::new(30.0, 26.0), Sense::click());
                            let pp = ui.painter_at(r);
                            pp.rect_filled(r, 6.0, if sel { pl.accent } else if resp.hovered() { pl.surface2 } else { pl.surface });
                            pp.text(r.center(), Align2::CENTER_CENTER, f.to_string(), FontId::proportional(12.5), if sel { pl.on_accent } else { pl.text });
                            resp
                        };
                        if r.double_clicked() {
                            clicked = Some((f, ui.input(|i| i.modifiers), true));
                        } else if r.clicked() {
                            clicked = Some((f, ui.input(|i| i.modifiers), false));
                        }
                        r.context_menu(|ui| {
                            if ui
                                .add_enabled(can_copy, egui::Button::new("Copy Settings to Selected Frames"))
                                .on_hover_text("Give the other selected frames all the settings of the frame shown, but HDR and its crop")
                                .clicked()
                            {
                                copy_settings = true;
                                ui.close_menu();
                            }
                        });
                        if r.hovered() {
                            self.help_text = "Click to select a frame (Ctrl: add, Shift: range); double-click to preview it. With several selected, palette changes go to all of them (right-click: copy all the settings).".into();
                            if self.frame_hdr(f) {
                                self.help_text += " HDR: this frame is scanned as three exposures.";
                            }
                        }
                    }
                });
            });
        });
        if copy_settings {
            self.copy_settings_to_selected(ctx);
        }
        if let Some((f, m, double)) = clicked {
            if double {
                // Nikon Scan: show the frame's preview, scanning it if it is not in the cache
                self.selected = [f].into();
                self.show_frame(f);
                self.view = None;
                if !self.real_previews.contains(&f) {
                    self.do_preview();
                }
            } else if m.command || m.ctrl {
                if !self.selected.insert(f) {
                    self.selected.remove(&f);
                }
                if self.selected.len() == 1 {
                    let f = *self.selected.iter().next().unwrap();
                    self.show_frame(f);
                }
            } else if m.shift {
                let (a, b) = (self.frame.min(f), self.frame.max(f));
                self.selected = (a..=b).collect();
            } else {
                self.selected = [f].into();
                self.show_frame(f);
                self.view = None;
            }
            self.proc_dirty = true;
        }
        if editor_h > 0.0 {
            let er = Rect::from_min_max(Pos2::new(rect.min.x, rect.max.y - editor_h), rect.max);
            self.strip_editor(
                &mut ui.new_child(egui::UiBuilder::new().max_rect(er.shrink(5.0))),
                er.shrink(5.0),
                ctx,
            );
        }
    }

    /// Frame position editor: the whole strip overview with the frames drawn on it. Drag a
    /// frame (or use the arrows) to move it along the film; frame 1 moves them all.
    fn strip_editor(&mut self, ui: &mut Ui, _rect: Rect, ctx: &egui::Context) {
        let pl = theme::pal();
        let mut s = self.preview_settings(false);
        s.rotate = 3; // strip from left to right
        s.flip = false;
        s.dust = ocs_core::process::DustMode::Off;
        s.unscratch = 0.0;
        s.despot = false;
        s.grain = 0.0;
        let positions = self.strip_positions();
        let Some(strip) = self.strip.as_mut() else {
            return;
        };
        if strip.tex.is_none() {
            let (img, _) = process::process(&strip.overview, &s);
            strip.tex = Some(ctx.load_texture(
                "strip",
                ColorImage::from_rgba_unmultiplied(
                    [img.width as usize, img.height as usize],
                    &img.to_rgba8(),
                ),
                TextureOptions::LINEAR,
            ));
        }
        let tex = strip.tex.clone().unwrap();
        let len_mm = strip.overview.height as f64 / strip.overview.res_y.max(1) as f64 * 25.4;
        let sel = self.frame;
        let cur_off = |app: &App, f: u32| {
            if f <= 1 {
                app.st.offset_mm
            } else {
                app.frame_offsets.get(&f).copied().unwrap_or(0.0)
            }
        };
        // controls
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(format!("Frame {sel}")).strong());
            let step = if ui.input(|i| i.modifiers.shift) {
                1.0
            } else {
                0.1
            };
            if theme::icon_button(ui, Icon::RotateCcw, 20.0, true, false, "")
                .on_hover_text("Move left (Shift: 1 mm)")
                .clicked()
            {
                self.nudge_frame(sel, -step);
            }
            ui.label(egui::RichText::new(format!("{:+.1} mm", cur_off(self, sel))).monospace());
            if theme::icon_button(ui, Icon::RotateCw, 20.0, true, false, "")
                .on_hover_text("Move right (Shift: 1 mm)")
                .clicked()
            {
                self.nudge_frame(sel, step);
            }
            if ui
                .small_button("Reset")
                .on_hover_text("Back to the detected position")
                .clicked()
            {
                let o = cur_off(self, sel);
                self.nudge_frame(sel, -o);
            }
            ui.label(
                egui::RichText::new(if sel <= 1 {
                    "frame 1 moves all the frames"
                } else {
                    "moves this frame only"
                })
                .small()
                .color(pl.text_dim),
            );
        });
        let avail = ui.available_rect_before_wrap();
        let ts = tex.size_vec2();
        let k = (avail.width() / ts.x).min(avail.height() / ts.y);
        let srect = Rect::from_min_size(avail.min, ts * k);
        let resp = ui.allocate_rect(srect, Sense::click_and_drag());
        let p = ui.painter_at(srect.expand(2.0));
        p.image(
            tex.id(),
            srect,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            Color32::WHITE,
        );
        let x_of = |mm: f64| srect.left() + (mm / len_mm) as f32 * srect.width();
        let mut frame_rects = vec![];
        for (i, (y0, y1)) in positions.iter().enumerate() {
            let f = i as u32 + 1;
            let r = Rect::from_min_max(
                Pos2::new(x_of(*y0), srect.top()),
                Pos2::new(x_of(*y1), srect.bottom()),
            );
            let on = f == sel;
            p.rect_stroke(
                r,
                2.0,
                Stroke::new(
                    if on { 2.0 } else { 1.0 },
                    if on {
                        pl.accent
                    } else {
                        Color32::from_white_alpha(170)
                    },
                ),
                StrokeKind::Inside,
            );
            p.text(
                r.left_top() + Vec2::new(4.0, 2.0),
                Align2::LEFT_TOP,
                f.to_string(),
                FontId::proportional(11.0),
                if on { pl.accent } else { Color32::WHITE },
            );
            frame_rects.push((f, r));
        }
        let frame_at = |x: f32| {
            frame_rects
                .iter()
                .find(|(_, r)| x >= r.left() && x <= r.right())
                .map(|(f, _)| *f)
        };
        if let Some(h) = resp.hover_pos() {
            ctx.set_cursor_icon(if frame_at(h.x).is_some() {
                egui::CursorIcon::ResizeHorizontal
            } else {
                egui::CursorIcon::Default
            });
            self.help_text =
                "Drag a frame to move it along the film; frame 1 moves them all.".into();
        }
        if resp.clicked() {
            if let Some(f) = resp.interact_pointer_pos().and_then(|h| frame_at(h.x)) {
                self.show_frame(f);
                self.selected = [f].into();
            }
        }
        if resp.drag_started() {
            let origin = ui
                .input(|i| i.pointer.press_origin())
                .or(resp.interact_pointer_pos());
            if let Some(h) = origin {
                if let Some(f) = frame_at(h.x) {
                    self.show_frame(f);
                    self.selected = [f].into();
                    self.strip_drag = Some((f, cur_off(self, f), h.x));
                }
            }
        }
        if resp.dragged() {
            if let (Some((f, start, x0)), Some(h)) = (self.strip_drag, resp.interact_pointer_pos())
            {
                let mm = ((h.x - x0) / srect.width()) as f64 * len_mm;
                let target = ((start + mm) * 10.0).round() / 10.0; // 0.1 mm steps
                let now = cur_off(self, f);
                self.nudge_frame(f, target - now);
            }
        }
        if resp.drag_stopped() {
            self.strip_drag = None;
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
                    theme::chevron(
                        ui.painter(),
                        r.center(),
                        9.0,
                        if self.progress_details {
                            Dir::Down
                        } else {
                            Dir::Right
                        },
                        theme::pal().text,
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
                        .fill(theme::pal().canvas)
                        .corner_radius(8.0)
                        .inner_margin(egui::Margin::same(4))
                        .stroke(Stroke::new(1.0, theme::pal().border))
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

impl App {
    /// EV step of the HDR bracket of the frame's current preview, if it was scanned so.
    pub fn preview_bracket_step(&self) -> Option<f32> {
        self.preview_hdr
            .get(&self.frame)
            .zip(self.previews.get(&self.frame))
            .filter(|(b, r)| b.base() == *r)
            .map(|(b, _)| b.ev_step())
    }

    /// HDR before/after on the preview: the single-exposure rendering left of a divider
    /// dragged across the picture (`shown` on screen, `uv` the part of the texture shown).
    fn preview_divider(
        &mut self,
        ui: &mut egui::Ui,
        p: &egui::Painter,
        shown: Rect,
        uv: Rect,
        before: &egui::TextureHandle,
    ) {
        let x = shown.left() + self.preview_split * shown.width();
        let grip = Rect::from_x_y_ranges(x - 7.0..=x + 7.0, shown.y_range());
        let gr = ui
            .interact(grip, ui.id().with("preview_divider"), Sense::drag())
            .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
        if gr.dragged() {
            if let Some(pt) = gr.interact_pointer_pos() {
                self.preview_split = ((pt.x - shown.left()) / shown.width()).clamp(0.0, 1.0);
            }
        }
        if gr.hovered() {
            self.help_text =
                "Drag to compare: without HDR on the left, with HDR on the right.".into();
        }
        let k = self.preview_split;
        let x = shown.left() + k * shown.width();
        p.image(
            before.id(),
            Rect::from_x_y_ranges(shown.left()..=x, shown.y_range()),
            Rect::from_x_y_ranges(uv.left()..=uv.left() + k * uv.width(), uv.y_range()),
            Color32::WHITE,
        );
        let w = if gr.hovered() || gr.dragged() {
            2.5
        } else {
            1.5
        };
        let (top, bottom) = (Pos2::new(x, shown.top()), Pos2::new(x, shown.bottom()));
        p.line_segment(
            [top, bottom],
            Stroke::new(w + 1.5, Color32::from_black_alpha(140)),
        );
        p.line_segment([top, bottom], Stroke::new(w, Color32::WHITE));
        let c = Pos2::new(x, shown.center().y);
        p.circle_filled(c, 13.0, Color32::from_black_alpha(150));
        p.circle_stroke(c, 13.0, Stroke::new(1.5, Color32::WHITE));
        for dir in [-1.0f32, 1.0] {
            let tip = c + Vec2::new(dir * 8.0, 0.0);
            p.add(egui::Shape::convex_polygon(
                vec![
                    tip,
                    c + Vec2::new(dir * 3.0, -4.5),
                    c + Vec2::new(dir * 3.0, 4.5),
                ],
                Color32::WHITE,
                Stroke::NONE,
            ));
        }
        let chip = |text: &str, anchor: Pos2, align: Align2| {
            let g = p.layout_no_wrap(text.to_string(), FontId::proportional(12.0), Color32::WHITE);
            let r = align.anchor_size(anchor, g.size() + Vec2::new(12.0, 6.0));
            p.rect_filled(r, 4.0, Color32::from_black_alpha(150));
            p.galley(r.min + Vec2::new(6.0, 3.0), g, Color32::WHITE);
        };
        let top = shown.top() + 8.0;
        if x - shown.left() > 70.0 {
            chip(
                "HDR off",
                Pos2::new(shown.left() + 8.0, top),
                Align2::LEFT_TOP,
            );
        }
        if shown.right() - x > 70.0 {
            chip(
                &format!(
                    "HDR \u{b1}{} EV",
                    self.preview_bracket_step().unwrap_or(0.0)
                ),
                Pos2::new(shown.right() - 8.0, top),
                Align2::RIGHT_TOP,
            );
        }
    }
}
