//! Small dialogs: File Saving Options, Batch Scan Settings, Save / Delete Settings,
//! About and message boxes.

use eframe::egui::{self, Rect, Vec2};

use ocs_core::output::Format;

use crate::app::{ext_of, fmt_label, App};
use crate::settings;
use crate::theme;

pub fn modal_window<'a>(title: &'a str, id: &'a str, area: Rect, size: Vec2) -> egui::Window<'a> {
    egui::Window::new(title)
        .id(egui::Id::new(id))
        .title_bar(false)
        .collapsible(false)
        .resizable(false)
        .default_pos(area.center() - size / 2.0)
        .constrain_to(area)
        .fixed_size(size + Vec2::new(0.0, 22.0))
}

impl App {
    pub fn dialogs(&mut self, ctx: &egui::Context, area: Rect) {
        let mut draft = self.prefs_draft.take();
        self.preferences_window(ctx, area, &mut draft);
        self.prefs_draft = draft;
        if self.dlg.file_saving {
            self.file_saving_dialog(ctx, area);
        }
        if self.dlg.batch {
            self.batch_dialog(ctx, area);
        }
        if self.dlg.save_settings.is_some() {
            self.save_settings_dialog(ctx, area);
        }
        if self.dlg.delete_settings {
            self.delete_settings_dialog(ctx, area);
        }
        self.document_dialogs(ctx, area);
        if self.dlg.about {
            self.about_dialog(ctx, area);
        }
        if let Some(msg) = self.dlg.message.clone() {
            let mut close = false;
            modal_window("OpenCoolScan", "message", area, Vec2::new(360.0, 90.0)).show(ctx, |ui| {
                if theme::title_bar(ui, "OpenCoolScan", true) {
                    close = true;
                }
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(32.0), egui::Sense::hover());
                    theme::icon(ui.painter(), r, theme::Icon::Warning, theme::pal().text);
                    ui.add(egui::Label::new(&msg).wrap());
                });
                ui.vertical_centered(|ui| {
                    if ui
                        .add(egui::Button::new("OK").min_size(Vec2::new(75.0, 22.0)))
                        .clicked()
                    {
                        close = true;
                    }
                });
            });
            if close {
                self.dlg.message = None;
            }
        }
    }

    fn file_saving_dialog(&mut self, ctx: &egui::Context, area: Rect) {
        let mut close = None;
        modal_window(
            "File Saving Options",
            "file_saving",
            area,
            Vec2::new(330.0, 330.0),
        )
        .show(ctx, |ui| {
            if theme::title_bar(ui, "File Saving Options", true) {
                close = Some(false);
            }
            let n = &mut self.st.naming;
            theme::label(ui, "File Naming");
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_width(310.0);
                egui::Grid::new("naming").num_columns(4).show(ui, |ui| {
                    ui.label("Prefix:");
                    ui.add(egui::TextEdit::singleline(&mut n.prefix).desired_width(80.0));
                    ui.label("Suffix:");
                    ui.add(egui::TextEdit::singleline(&mut n.suffix).desired_width(80.0));
                    ui.end_row();
                });
                ui.horizontal(|ui| {
                    ui.label("Number of Digits:");
                    ui.add(egui::Slider::new(&mut n.digits, 1..=6).show_value(false));
                    ui.label(if n.digits == 1 {
                        "1 Digit".to_string()
                    } else {
                        format!("{} Digits", n.digits)
                    });
                });
                ui.horizontal(|ui| {
                    ui.label("Starting Index:");
                    ui.add(egui::DragValue::new(&mut n.next_index).range(0..=999_999));
                });
                ui.label(
                    egui::RichText::new(format!(
                        "Sample: {}",
                        n.name(n.next_index, ext_of(self.st.format))
                    ))
                    .color(theme::pal().text_dim),
                );
            });
            theme::label(ui, "File Saving");
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_width(310.0);
                ui.label("Directory:");
                ui.horizontal(|ui| {
                    let mut s = self.st.out_dir.display().to_string();
                    if ui
                        .add(egui::TextEdit::singleline(&mut s).desired_width(260.0))
                        .changed()
                    {
                        self.st.out_dir = s.into();
                    }
                    if ui.button("...").clicked() {
                        if let Some(d) = rfd::FileDialog::new()
                            .set_directory(&self.st.out_dir)
                            .pick_folder()
                        {
                            self.st.out_dir = d;
                        }
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("File Format:");
                    egui::ComboBox::from_id_salt("fs_fmt")
                        .width(130.0)
                        .selected_text(fmt_label(self.st.format))
                        .show_ui(ui, |ui| {
                            for f in [
                                Format::Tiff16,
                                Format::Tiff8,
                                Format::Png16,
                                Format::Png8,
                                Format::Jpeg,
                            ] {
                                ui.selectable_value(&mut self.st.format, f, fmt_label(f));
                            }
                        });
                });
                ui.checkbox(
                    &mut self.st.proc.keep_ir,
                    "Keep the infrared channel in exported TIFF files",
                );
                ui.label(
                    egui::RichText::new(format!(
                        "The raw scans (DNG) and their edits (XMP) are saved in the \"{}\" folder beside the images.",
                        self.st.prefs.raw_folder
                    ))
                    .small()
                    .color(theme::pal().text_dim),
                );
                egui::Grid::new("film_info").num_columns(2).show(ui, |ui| {
                    ui.label("Film stock:");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.st.film_stock)
                            .hint_text("e.g. Kodak Portra 400")
                            .desired_width(200.0),
                    );
                    ui.end_row();
                    ui.label("Roll:");
                    ui.add(egui::TextEdit::singleline(&mut self.st.roll).desired_width(200.0));
                    ui.end_row();
                });
            });
            ui.horizontal(|ui| {
                ui.add_space(80.0);
                if ui
                    .add(egui::Button::new("OK").min_size(Vec2::new(70.0, 22.0)))
                    .clicked()
                {
                    close = Some(true);
                }
                if ui
                    .add(egui::Button::new("Cancel").min_size(Vec2::new(70.0, 22.0)))
                    .clicked()
                {
                    close = Some(false);
                }
            });
        });
        if let Some(ok) = close {
            self.dlg.file_saving = false;
            if self.dlg.file_saving_then_scan {
                self.dlg.file_saving_then_scan = false;
                if ok {
                    self.start_scan();
                }
            }
        }
    }

    fn batch_dialog(&mut self, ctx: &egui::Context, area: Rect) {
        let mut close = None;
        modal_window(
            "Batch Scan Settings",
            "batch_scan",
            area,
            Vec2::new(260.0, 290.0),
        )
        .show(ctx, |ui| {
            if theme::title_bar(ui, "Batch Scan Settings", true) {
                close = Some(false);
            }
            let b = &mut self.st.prefs.batch;
            for (title, items) in [
                (
                    "Before batch scan",
                    vec![("Create scan log", &mut b.scan_log)],
                ),
                (
                    "Before each image",
                    vec![
                        ("Auto focus", &mut b.before.autofocus),
                        ("Auto exposure", &mut b.before.ae_positive),
                    ],
                ),
                (
                    "After each image",
                    vec![("Batch scan stops on errors", &mut b.stop_on_errors)],
                ),
                (
                    "After batch scan",
                    vec![("Close window and eject film", &mut b.close_and_eject)],
                ),
            ] {
                theme::label(ui, title);
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.set_width(240.0);
                    for (l, v) in items {
                        ui.checkbox(v, l);
                    }
                });
            }
            b.before.ae_negative = b.before.ae_positive;
            ui.horizontal(|ui| {
                ui.add_space(40.0);
                if ui
                    .add(egui::Button::new("OK").min_size(Vec2::new(70.0, 22.0)))
                    .clicked()
                {
                    close = Some(true);
                }
                if ui
                    .add(egui::Button::new("Cancel").min_size(Vec2::new(70.0, 22.0)))
                    .clicked()
                {
                    close = Some(false);
                }
            });
        });
        if let Some(ok) = close {
            self.dlg.batch = false;
            if ok {
                // then the file naming, as Nikon Scan does (every scan is saved)
                self.dlg.file_saving = true;
                self.dlg.file_saving_then_scan = true;
            }
        }
    }

    fn save_settings_dialog(&mut self, ctx: &egui::Context, area: Rect) {
        let mut name = self.dlg.save_settings.clone().unwrap_or_default();
        let mut close = None;
        modal_window(
            "Save Settings",
            "save_settings",
            area,
            Vec2::new(260.0, 90.0),
        )
        .show(ctx, |ui| {
            if theme::title_bar(ui, "Save Settings", true) {
                close = Some(false);
            }
            ui.label("Settings name:");
            ui.add(egui::TextEdit::singleline(&mut name).desired_width(240.0));
            ui.horizontal(|ui| {
                ui.add_space(40.0);
                if ui
                    .add_enabled(
                        !name.trim().is_empty(),
                        egui::Button::new("OK").min_size(Vec2::new(70.0, 22.0)),
                    )
                    .clicked()
                {
                    close = Some(true);
                }
                if ui
                    .add(egui::Button::new("Cancel").min_size(Vec2::new(70.0, 22.0)))
                    .clicked()
                {
                    close = Some(false);
                }
            });
        });
        match close {
            Some(true) => {
                let safe: String = name
                    .trim()
                    .chars()
                    .map(|c| if "\\/:*?\"<>|".contains(c) { '_' } else { c })
                    .collect();
                if let Err(e) = settings::save_named(&safe, &self.st) {
                    self.dlg.message = Some(format!("Error creating new settings file: {e}"));
                }
                self.dlg.save_settings = None;
            }
            Some(false) => self.dlg.save_settings = None,
            None => self.dlg.save_settings = Some(name),
        }
    }

    fn delete_settings_dialog(&mut self, ctx: &egui::Context, area: Rect) {
        let mut close = false;
        modal_window(
            "Delete Settings",
            "delete_settings",
            area,
            Vec2::new(260.0, 220.0),
        )
        .show(ctx, |ui| {
            if theme::title_bar(ui, "Delete Settings", true) {
                close = true;
            }
            let names = settings::saved_names();
            egui::Frame::new()
                .fill(theme::pal().canvas)
                .corner_radius(8.0)
                .stroke(egui::Stroke::new(1.0, theme::pal().border))
                .show(ui, |ui| {
                    ui.set_width(240.0);
                    ui.set_height(150.0);
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        if names.is_empty() {
                            ui.label("No Saved Settings");
                        }
                        for n in names {
                            ui.horizontal(|ui| {
                                ui.label(&n);
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui.small_button("Delete").clicked() {
                                            settings::delete_named(&n);
                                        }
                                    },
                                );
                            });
                        }
                    });
                });
            ui.vertical_centered(|ui| {
                if ui
                    .add(egui::Button::new("Close").min_size(Vec2::new(70.0, 22.0)))
                    .clicked()
                {
                    close = true;
                }
            });
        });
        if close {
            self.dlg.delete_settings = false;
        }
    }

    fn about_dialog(&mut self, ctx: &egui::Context, area: Rect) {
        let mut close = false;
        modal_window("About OpenCoolScan", "about", area, Vec2::new(380.0, 170.0)).show(ctx, |ui| {
                if theme::title_bar(ui, "About OpenCoolScan", true) {
                    close = true;
                }
            ui.heading(format!("OpenCoolScan {}", env!("CARGO_PKG_VERSION")));
            ui.label("Open-source film scanning for Nikon Coolscan scanners, with a user interface modelled on Nikon Scan 4.");
            ui.label("Not affiliated with or endorsed by Nikon. Digital ICE, ROC, GEM and DEE are trademarks of their owners; the functions with those names here are independent implementations.");
            ui.label(egui::RichText::new("Licensed under the GPL, version 2 or later.").small());
            ui.vertical_centered(|ui| {
                if ui.add(egui::Button::new("OK").min_size(Vec2::new(75.0, 22.0))).clicked() {
                    close = true;
                }
            });
        });
        if close {
            self.dlg.about = false;
        }
    }
}
