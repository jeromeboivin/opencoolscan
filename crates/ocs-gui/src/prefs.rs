//! The "Preferences" dialog: a category list on the left, the page on the right, OK /
//! Cancel / Help at the bottom (changes are applied on OK only).

use eframe::egui::{self, Color32, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};

use ocs_core::output::Format;

use crate::app::{fmt_label, App};
use crate::settings::{BeforeScan, Prefs};
use crate::theme;

pub const CATEGORIES: [&str; 10] = [
    "Gamma",
    "Color Management",
    "File Locations",
    "Single Scan",
    "Batch Scan",
    "File Saving",
    "Automatic Actions",
    "Advanced Color",
    "Preview Settings",
    "Grid Settings",
];

/// Working copy edited by the dialog.
pub struct PrefsDraft {
    pub prefs: Prefs,
    pub format: Format,
    pub cms_tab: usize,
    pub adv_tab: usize,
}

fn group(ui: &mut Ui, title: &str, add: impl FnOnce(&mut Ui)) {
    ui.label(
        egui::RichText::new(title)
            .size(12.0)
            .strong()
            .color(theme::pal().text_dim),
    );
    egui::Frame::new()
        .fill(theme::pal().surface)
        .stroke(Stroke::new(1.0, theme::pal().border))
        .corner_radius(8.0)
        .inner_margin(egui::Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        });
    ui.add_space(8.0);
}

fn before_scan(ui: &mut Ui, b: &mut BeforeScan) {
    ui.checkbox(&mut b.autofocus, "Auto focus");
    ui.checkbox(&mut b.ae_positive, "Auto exposure for positive film");
    ui.checkbox(&mut b.ae_negative, "Auto exposure for negative film");
}

impl App {
    pub fn preferences_window(
        &mut self,
        ctx: &egui::Context,
        area: Rect,
        draft: &mut Option<PrefsDraft>,
    ) {
        if !self.dlg.prefs {
            *draft = None;
            return;
        }
        let d = draft.get_or_insert_with(|| PrefsDraft {
            prefs: self.st.prefs.clone(),
            format: self.st.format,
            cms_tab: 0,
            adv_tab: 0,
        });
        let mut close = None;
        egui::Window::new("Preferences")
            .id(egui::Id::new("preferences"))
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .fixed_size(Vec2::new(580.0, 460.0))
            .default_pos(area.center() - Vec2::new(290.0, 240.0))
            .constrain_to(area)
            .show(ctx, |ui| {
                if theme::title_bar(ui, "Preferences", true) {
                    close = Some(false);
                }
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        ui.label("Category:");
                        egui::Frame::new().fill(theme::pal().canvas).corner_radius(8.0).inner_margin(egui::Margin::same(4)).stroke(Stroke::new(1.0, theme::pal().border)).show(ui, |ui| {
                            ui.set_width(136.0);
                            ui.set_height(372.0);
                            ui.spacing_mut().item_spacing.y = 2.0;
                            for (i, c) in CATEGORIES.iter().enumerate() {
                                let sel = self.dlg.prefs_category == i;
                                let (r, resp) = ui.allocate_exact_size(Vec2::new(136.0, 26.0), Sense::click());
                                if sel {
                                    ui.painter().rect_filled(r, 6.0, theme::pal().accent);
                                } else if resp.hovered() {
                                    ui.painter().rect_filled(r, 6.0, theme::pal().surface2);
                                }
                                ui.painter().text(r.left_center() + Vec2::new(8.0, 0.0), egui::Align2::LEFT_CENTER, *c, egui::FontId::proportional(12.5), if sel { theme::pal().on_accent } else { theme::pal().text });
                                if resp.clicked() {
                                    self.dlg.prefs_category = i;
                                }
                            }
                        });
                    });
                    ui.add_space(8.0);
                    ui.vertical(|ui| {
                        ui.set_width(410.0);
                        ui.set_height(380.0);
                        ui.add_space(14.0);
                        let p = &mut d.prefs;
                        match self.dlg.prefs_category {
                            0 => {
                                ui.checkbox(&mut p.dark_theme, "Dark interface");
                                ui.add_space(6.0);
                                theme::label(ui, "Preview Gamma");
                                gamma_chart(ui, p.preview_gamma);
                                ui.horizontal(|ui| {
                                    ui.add(egui::DragValue::new(&mut p.preview_gamma).range(1.0..=3.0).speed(0.01).fixed_decimals(2));
                                    ui.spacing_mut().slider_width = 140.0;
                                    ui.add(egui::Slider::new(&mut p.preview_gamma, 1.0..=3.0).show_value(false));
                                    if ui.button("Reset").clicked() {
                                        p.preview_gamma = 2.2;
                                    }
                                });
                                ui.add_space(6.0);
                                ui.label(egui::RichText::new("Adjust until the gray squares match the striped ones from a distance. Affects the display of previews only.").small());
                            }
                            1 => {
                                ui.checkbox(&mut p.use_cms, "Use Nikon Color Management System");
                                ui.horizontal(|ui| {
                                    for (i, t) in ["Monitor", "RGB", "CMYK"].iter().enumerate() {
                                        ui.selectable_value(&mut d.cms_tab, i, *t);
                                    }
                                });
                                egui::Frame::new().stroke(Stroke::new(1.0, theme::pal().border)).inner_margin(egui::Margin::same(8)).show(ui, |ui| {
                                    ui.set_width(350.0);
                                    ui.set_height(210.0);
                                    ui.add_enabled_ui(p.use_cms, |ui| match d.cms_tab {
                                        0 => {
                                            let _ = ui.radio(true, "Use factory default monitor profile (sRGB)");
                                            ui.add_enabled(false, egui::RadioButton::new(false, "Use custom monitor profile"));
                                            ui.add_space(100.0);
                                            ui.label("The profile chosen here is used to display images on your monitor.");
                                        }
                                        1 => {
                                            ui.horizontal(|ui| {
                                                ui.label("Color space:");
                                                egui::ComboBox::from_id_salt("rgb_space").selected_text("sRGB").show_ui(ui, |ui| {
                                                    let _ = ui.selectable_label(true, "sRGB");
                                                });
                                            });
                                            ui.label("OpenCoolScan renders scans in sRGB (16-bit files keep the full precision of the scanner).");
                                        }
                                        _ => {
                                            ui.label("CMYK output is not supported.");
                                        }
                                    });
                                });
                            }
                            2 => {
                                ui.label("Folder for Temporary Data:");
                                ui.add(egui::Label::new(egui::RichText::new(p.temp_dir.display().to_string()).background_color(theme::pal().surface2)).truncate());
                                if ui.button("Change Location...").clicked() {
                                    if let Some(dir) = rfd::FileDialog::new().set_directory(&p.temp_dir).pick_folder() {
                                        p.temp_dir = dir;
                                    }
                                }
                                ui.add_space(6.0);
                                ui.label("Raw scans (unprocessed, to re-process without rescanning):");
                                ui.add(egui::Label::new(egui::RichText::new(crate::settings::raw_cache_dir().display().to_string()).background_color(theme::pal().surface2)).truncate());
                                ui.label(egui::RichText::new("Kept there unless \"Also save the raw scan\" saves them next to the images (File Saving Options). Reopen them with File > Open Raw Scan.").small().color(theme::pal().text_dim));
                                ui.add_space(6.0);
                                ui.label("Folder for Scanned Images:");
                                ui.add(egui::Label::new(egui::RichText::new(self.st.out_dir.display().to_string()).background_color(theme::pal().surface2)).truncate());
                                if ui.button("Change Location...").on_hover_text("Also in File Saving Options").clicked() {
                                    if let Some(dir) = rfd::FileDialog::new().set_directory(&self.st.out_dir).pick_folder() {
                                        self.st.out_dir = dir;
                                    }
                                }
                            }
                            3 => {
                                group(ui, "Before scan", |ui| before_scan(ui, &mut p.single.before));
                                group(ui, "After scan", |ui| {
                                    ui.checkbox(&mut p.single.save_to_disk, "Save to disk");
                                    ui.checkbox(&mut p.single.close_and_eject, "Close window and eject film");
                                });
                            }
                            4 => {
                                group(ui, "Before batch scan", |ui| {
                                    ui.checkbox(&mut p.batch.prompt, "Prompt for this information");
                                    ui.checkbox(&mut p.batch.scan_log, "Create scan log");
                                });
                                group(ui, "Before each image", |ui| before_scan(ui, &mut p.batch.before));
                                group(ui, "After each image", |ui| {
                                    ui.checkbox(&mut p.batch.save_to_disk, "Save to disk");
                                    ui.checkbox(&mut p.batch.stop_on_errors, "Stop on errors");
                                });
                                group(ui, "After batch scan", |ui| {
                                    ui.checkbox(&mut p.batch.close_and_eject, "Close window and eject film");
                                });
                            }
                            5 => {
                                egui::Grid::new("filesaving").num_columns(2).spacing([8.0, 8.0]).show(ui, |ui| {
                                    ui.label("Default file format:");
                                    egui::ComboBox::from_id_salt("deffmt").width(150.0).selected_text(fmt_label(d.format)).show_ui(ui, |ui| {
                                        for f in [Format::Tiff16, Format::Tiff8, Format::Png16, Format::Png8, Format::Jpeg] {
                                            ui.selectable_value(&mut d.format, f, fmt_label(f));
                                        }
                                    });
                                    ui.end_row();
                                    ui.add_enabled(d.format == Format::Jpeg, egui::Label::new("Compression level:"));
                                    ui.add_enabled_ui(d.format == Format::Jpeg, |ui| {
                                        egui::ComboBox::from_id_salt("jpegq")
                                            .width(150.0)
                                            .selected_text(quality_label(p.jpeg_quality))
                                            .show_ui(ui, |ui| {
                                                for q in [98u8, 90, 75, 50] {
                                                    ui.selectable_value(&mut p.jpeg_quality, q, quality_label(q));
                                                }
                                            });
                                    });
                                    ui.end_row();
                                });
                            }
                            6 => {
                                group(ui, "Preview when film is inserted", |ui| {
                                    ui.checkbox(&mut p.auto.preview_single, "Single image adaptor");
                                    ui.checkbox(&mut p.auto.preview_multiple, "Multiple image adaptor");
                                });
                                group(ui, "Thumbnail when film is inserted", |ui| {
                                    ui.checkbox(&mut p.auto.thumbs_on_insert, "Ten or fewer thumbnails");
                                    ui.checkbox(&mut p.auto.thumbs_many, "More than ten thumbnails");
                                });
                                ui.label(egui::RichText::new("Applied when the scanner is connected with film already loaded.").small());
                                ui.checkbox(&mut p.auto.af_on_focus_move, "Perform auto focus when focus point is moved");
                            }
                            7 => {
                                ui.horizontal(|ui| {
                                    ui.selectable_value(&mut d.adv_tab, 0, "RGB");
                                    ui.selectable_value(&mut d.adv_tab, 1, "Grayscale");
                                });
                                let a = &mut p.advanced;
                                egui::Frame::new().stroke(Stroke::new(1.0, theme::pal().border)).inner_margin(egui::Margin::same(8)).show(ui, |ui| {
                                    ui.set_width(350.0);
                                    let rgb = d.adv_tab == 0;
                                    for (title, vals, master) in [("White point target", &mut a.white, true), ("Black point target", &mut a.black, true)] {
                                        ui.label(title);
                                        egui::Grid::new(title).num_columns(6).show(ui, |ui| {
                                            if master {
                                                ui.label("Master:");
                                                ui.add(egui::DragValue::new(&mut vals[0]).range(0..=255));
                                                ui.end_row();
                                            }
                                            if rgb {
                                                for (i, l) in ["Red:", "Green:", "Blue:"].iter().enumerate() {
                                                    ui.label(*l);
                                                    ui.add(egui::DragValue::new(&mut vals[i + 1]).range(0..=255));
                                                }
                                                ui.end_row();
                                            }
                                        });
                                    }
                                    ui.label("Gray point target");
                                    ui.horizontal(|ui| {
                                        for (i, l) in ["Red:", "Green:", "Blue:"].iter().enumerate() {
                                            ui.label(*l);
                                            ui.add(egui::DragValue::new(&mut a.gray[i]).range(0..=255));
                                        }
                                    });
                                    if ui.button("Reset").clicked() {
                                        let def = crate::settings::AdvancedColor::default();
                                        a.white = def.white;
                                        a.black = def.black;
                                        a.gray = def.gray;
                                    }
                                });
                                ui.label("Auto contrast calculations (% excluded)");
                                ui.horizontal(|ui| {
                                    ui.label("Black:");
                                    ui.add(egui::DragValue::new(&mut a.ac_black).range(0.0..=10.0).speed(0.05).fixed_decimals(1));
                                    ui.label("White:");
                                    ui.add(egui::DragValue::new(&mut a.ac_white).range(0.0..=10.0).speed(0.05).fixed_decimals(1));
                                });
                                ui.horizontal(|ui| {
                                    ui.label("Sample point size:");
                                    egui::ComboBox::from_id_salt("sample").selected_text(format!("{0} x {0}", a.sample)).show_ui(ui, |ui| {
                                        for s in [1u8, 3, 5] {
                                            ui.selectable_value(&mut a.sample, s, format!("{s} x {s}"));
                                        }
                                    });
                                });
                            }
                            8 => {
                                group(ui, "Settings to be applied to preview", |ui| {
                                    before_scan(ui, &mut p.preview.before);
                                    ui.checkbox(&mut p.preview.multi_sampling, "Multi sampling");
                                    ui.checkbox(&mut p.preview.digital_ice, "Digital ICE");
                                });
                                ui.checkbox(&mut p.preview.cache, "Cache preview image for single image adapter");
                            }
                            _ => {
                                group(ui, "Grid", |ui| {
                                    ui.horizontal(|ui| {
                                        ui.label("Color:");
                                        let mut c = Color32::from_rgb(p.grid.color[0], p.grid.color[1], p.grid.color[2]);
                                        if ui.color_edit_button_srgba(&mut c).changed() {
                                            p.grid.color = [c.r(), c.g(), c.b()];
                                        }
                                    });
                                    ui.horizontal(|ui| {
                                        ui.label("Gridline every:");
                                        ui.add(egui::DragValue::new(&mut p.grid.spacing_mm).range(1.0..=20.0).speed(0.1).suffix(" mm"));
                                    });
                                    ui.horizontal(|ui| {
                                        ui.label("Subdivisions:");
                                        ui.add(egui::DragValue::new(&mut p.grid.subdivisions).range(1..=10));
                                    });
                                });
                            }
                        }
                    });
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(egui::Button::new("Help").min_size(Vec2::new(70.0, 22.0))).clicked() {
                        self.dlg.about = true;
                    }
                    if ui.add(egui::Button::new("Cancel").min_size(Vec2::new(70.0, 22.0))).clicked() {
                        close = Some(false);
                    }
                    if ui.add(egui::Button::new("OK").min_size(Vec2::new(70.0, 22.0))).clicked() {
                        close = Some(true);
                    }
                });
            });
        if let Some(ok) = close {
            if ok {
                self.st.prefs = d.prefs.clone();
                self.st.format = d.format;
                self.st.prefs.default_format = d.format;
                self.proc_dirty = true;
            }
            self.dlg.prefs = false;
            *draft = None;
        }
    }
}

fn quality_label(q: u8) -> &'static str {
    match q {
        95..=100 => "Excellent Quality",
        85..=94 => "Good Quality",
        65..=84 => "Good Balance",
        _ => "Good Compression Ratio",
    }
}

/// Gamma test chart: solid gray patches next to black/white line patterns.
fn gamma_chart(ui: &mut Ui, gamma: f32) {
    let (r, _) = ui.allocate_exact_size(Vec2::new(320.0, 76.0), Sense::hover());
    let p = ui.painter_at(r);
    p.rect_filled(r, 6.0, theme::pal().canvas);
    let inner = r.shrink(3.0);
    let cols = 6;
    let rows = 2;
    let cw = inner.width() / cols as f32;
    let rh = inner.height() / rows as f32;
    // the gray that looks like 50% coverage at this display gamma
    let g = (0.5f32.powf(1.0 / gamma) * 255.0).round() as u8;
    for j in 0..rows {
        for i in 0..cols {
            let cell = Rect::from_min_size(
                Pos2::new(inner.left() + i as f32 * cw, inner.top() + j as f32 * rh),
                Vec2::new(cw, rh),
            );
            if (i + j) % 2 == 0 {
                p.rect_filled(cell, 0.0, Color32::from_gray(g));
            } else {
                p.rect_filled(cell, 0.0, Color32::WHITE);
                let mut y = cell.top();
                while y < cell.bottom() {
                    p.line_segment(
                        [
                            Pos2::new(cell.left(), y + 0.5),
                            Pos2::new(cell.right(), y + 0.5),
                        ],
                        Stroke::new(1.0, Color32::BLACK),
                    );
                    y += 2.0;
                }
                p.rect_stroke(cell, 0.0, Stroke::NONE, StrokeKind::Inside);
            }
        }
    }
    p.rect_stroke(
        r,
        6.0,
        Stroke::new(1.0, theme::pal().border),
        StrokeKind::Inside,
    );
}
