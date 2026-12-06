//! Documents of image windows (see `docs/RAW_FORMAT.md`): opening raw scans (DNG + XMP
//! sidecar) and exports linked to them, autosaving the edits, exporting, virtual
//! copies, snapshots, file info and Delete Scan.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Rect, Vec2};

use ocs_core::document::{xmp_now, Snapshot, VirtualCopy};
use ocs_core::library;
use ocs_core::output::Format;
use ocs_core::process;

use crate::app::{ext_of, App, Target};
use crate::dialogs::modal_window;
use crate::docview::{self, EditState};
use crate::theme;

/// How long the edits of a window wait before they are written to its sidecar.
const AUTOSAVE_DELAY: Duration = Duration::from_secs(1);

/// Answer to "files of the new scans already exist".
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ClashChoice {
    /// Move the old files to the Trash.
    Replace,
    /// Give the new scans the next free names.
    KeepBoth,
}

/// What a name is asked for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NameFor {
    VirtualCopy,
    Snapshot,
    /// File > Rename Scan.
    Rename,
}

/// The File Info dialog's fields.
#[derive(Clone, Debug, Default)]
pub struct InfoDraft {
    pub title: String,
    pub caption: String,
    /// Comma-separated.
    pub keywords: String,
    pub film_stock: String,
    pub roll: String,
    pub frame_number: String,
}

/// Stem of a document from its sidecar path.
fn stem(sidecar: &Path) -> String {
    library::stem_of(sidecar)
}

impl App {
    /// File > Open: raw scans (DNG or sidecar), exports and other images.
    pub fn open_dialog(&mut self) {
        if let Some(p) = rfd::FileDialog::new()
            .set_directory(&self.st.out_dir)
            .add_filter(
                "Scans and images",
                &["dng", "xmp", "tif", "tiff", "png", "jpg", "jpeg"],
            )
            .add_filter("Raw scans (DNG, XMP)", &["dng", "xmp"])
            .add_filter("Images", &["tif", "tiff", "png", "jpg", "jpeg"])
            .pick_file()
        {
            self.open_any(p);
        }
    }

    /// Open a file: a raw scan's document, an export of one (asks whether to open the
    /// raw scan instead), or a plain image.
    pub fn open_any(&mut self, path: PathBuf) {
        if library::is_document_file(&path) {
            self.open_document(&path, "");
            return;
        }
        if let Some((sidecar, copy)) = library::linked_document(&path) {
            self.dlg.open_link = Some((path, sidecar, copy));
            return;
        }
        self.open_image(path);
    }

    /// Open version `copy` of a document (from its sidecar or one of its DNGs).
    pub fn open_document(&mut self, path: &Path, copy: &str) {
        // a window already showing it
        let sidecar = if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("xmp"))
        {
            path.to_path_buf()
        } else {
            library::sidecar_path(path.parent().unwrap_or(Path::new(".")), &stem(path))
        };
        if let Some(id) = self
            .docs
            .iter()
            .find(|d| d.open && d.sidecar.as_ref() == Some(&sidecar) && d.copy == copy)
            .map(|d| d.id)
        {
            self.activate(Target::Doc(id));
            return;
        }
        // the raw scan of another window of the same document
        let shared = self
            .docs
            .iter()
            .find(|d| d.open && d.sidecar.as_ref() == Some(&sidecar))
            .and_then(|d| d.raw.clone());
        let raw = match (shared, self.documents.contains_key(&sidecar)) {
            (Some(raw), true) => raw,
            _ => match library::open_document(path) {
                Ok(o) => {
                    for w in &o.warnings {
                        self.log.push(format!("warning: {w}"));
                    }
                    if !o.warnings.is_empty() {
                        self.dlg.message = Some(o.warnings.join("\n"));
                    }
                    self.documents.insert(o.sidecar.clone(), o.doc);
                    Arc::new(o.scan)
                }
                Err(e) => {
                    self.dlg.message = Some(format!("Error opening {}: {e}", path.display()));
                    return;
                }
            },
        };
        let Some(doc) = self.documents.get(&sidecar) else {
            return;
        };
        let Some(edit) = doc.develop_of(copy).cloned() else {
            self.dlg.message = Some(format!("No virtual copy named \"{copy}\"."));
            return;
        };
        if raw.is_hdr() {
            self.log.push(format!(
                "{}: HDR scan, exposures {} EV",
                stem(&sidecar),
                raw.ev
                    .iter()
                    .map(|e| format!("{e:+.1}"))
                    .collect::<Vec<_>>()
                    .join(" / ")
            ));
        }
        // shown at once at low resolution; the renderer replaces it
        let settings = process::ProcessSettings {
            final_res: Some(raw.base().res_x), // the document is the final scan
            ..docview::effective(&edit, false)
        };
        let f = raw.width().max(raw.height()).div_ceil(1400).max(1);
        let (quick, _) = process::process_scan(&raw.downsample(f), &settings);
        let title = self.doc_title(&sidecar, copy, &edit);
        self.add_doc(title, quick, None);
        if let Some(d) = self.docs.last_mut() {
            d.raw = Some(raw);
            d.sidecar = Some(sidecar);
            d.copy = copy.to_string();
            d.edit = Some(edit);
            d.sent = None; // render at full resolution now
            d.changed_at = Some(Instant::now() - Duration::from_secs(1));
        }
    }

    /// Window title of a version of a document: its name, the version, and whether its
    /// export is out of date.
    pub fn doc_title(&self, sidecar: &Path, copy: &str, edit: &EditState) -> String {
        let mut t = stem(sidecar);
        if !copy.is_empty() {
            t.push_str(&format!(" [{copy}]"));
        }
        if let Some(doc) = self.documents.get(sidecar) {
            match doc.last_export(copy) {
                None => t.push_str("  (not exported)"),
                Some(x) if x.digest != ocs_core::document::develop_digest(edit) => {
                    t.push_str("  (export out of date)")
                }
                Some(_) => {}
            }
        }
        t
    }

    /// The window being edited takes the tool palette's settings now.
    pub fn sync_active_edit(&mut self) {
        if let Target::Doc(id) = self.target {
            let cur = self.current_edit();
            if let Some(d) = self.docs.iter_mut().find(|d| d.id == id) {
                if d.edit.as_ref() != Some(&cur) {
                    d.edit = Some(cur);
                    d.changed_at = Some(Instant::now());
                }
            }
        }
    }

    /// Write the edits of window `i` to its sidecar if they changed.
    fn save_doc_edit(&mut self, i: usize) {
        let d = &self.docs[i];
        let (Some(sidecar), Some(edit)) = (d.sidecar.clone(), d.edit.clone()) else {
            return;
        };
        let copy = d.copy.clone();
        let Some(doc) = self.documents.get_mut(&sidecar) else {
            return;
        };
        if let Some(dev) = doc.develop_of_mut(&copy) {
            if *dev != edit {
                *dev = edit.clone();
                if let Err(e) = doc.save(&sidecar) {
                    self.log
                        .push(format!("Could not save {}: {e}", sidecar.display()));
                    self.status = format!("Error saving the edits: {e}");
                }
            }
        }
        self.docs[i].save_due = None;
        self.docs[i].title = self.doc_title(&sidecar, &copy, &edit);
    }

    /// Autosave: the edits of every window are written to its sidecar a moment after
    /// they last changed.
    pub fn autosave_documents(&mut self, ctx: &egui::Context, force: bool) {
        for i in 0..self.docs.len() {
            let d = &self.docs[i];
            let (Some(sidecar), Some(edit)) = (&d.sidecar, &d.edit) else {
                continue;
            };
            let saved = self
                .documents
                .get(sidecar)
                .and_then(|doc| doc.develop_of(&d.copy));
            if saved == Some(edit) {
                continue;
            }
            match self.docs[i].save_due {
                None if !force => {
                    self.docs[i].save_due = Some(Instant::now() + AUTOSAVE_DELAY);
                    ctx.request_repaint_after(AUTOSAVE_DELAY);
                }
                Some(t) if !force && Instant::now() < t => {
                    ctx.request_repaint_after(t - Instant::now());
                }
                _ => self.save_doc_edit(i),
            }
        }
    }

    /// Save every pending edit now (closing, exporting, quitting).
    pub fn autosave_documents_now(&mut self) {
        for i in 0..self.docs.len() {
            self.save_doc_edit(i);
        }
    }

    /// Windows being closed keep their last edits.
    pub fn save_closed_docs(&mut self) {
        for i in 0..self.docs.len() {
            if !self.docs[i].open {
                self.save_doc_edit(i);
            }
        }
        // documents no window shows any more
        let shown: Vec<PathBuf> = self
            .docs
            .iter()
            .filter(|d| d.open)
            .filter_map(|d| d.sidecar.clone())
            .collect();
        self.documents.retain(|p, _| shown.contains(p));
    }

    fn active_id(&mut self) -> Option<u64> {
        self.active_doc().map(|d| d.id)
    }

    /// File > Export: write the export of the active window again (same file, format and
    /// options), or ask where when it was never exported.
    pub fn export_active(&mut self) {
        let Some(id) = self.active_id() else { return };
        let d = self.docs.iter().find(|d| d.id == id).unwrap();
        let Some(sidecar) = d.sidecar.clone() else {
            // a plain image: write it again where it was saved
            if let Some(p) = d.path.clone() {
                let f =
                    Format::from_path(&p, matches!(self.st.format, Format::Tiff16 | Format::Png16));
                self.save_doc(id, p, f);
            } else {
                self.save_doc_as();
            }
            return;
        };
        let last = self
            .documents
            .get(&sidecar)
            .and_then(|doc| doc.last_export(&d.copy).cloned());
        match last {
            Some(x) => {
                let dir = sidecar.parent().unwrap_or(Path::new("."));
                let p = library::normalize(&dir.join(&x.path));
                self.export_doc(id, &p, x.format, x.jpeg_quality, x.keep_ir);
            }
            None => self.export_as_active(),
        }
    }

    /// File > Export As: choose the file and format of an export.
    pub fn export_as_active(&mut self) {
        let Some(id) = self.active_id() else { return };
        let d = self.docs.iter().find(|d| d.id == id).unwrap();
        let Some(sidecar) = d.sidecar.clone() else {
            self.save_doc_as();
            return;
        };
        let copy = d.copy.clone();
        let fmt = self.st.prefs.default_format;
        let last = self
            .documents
            .get(&sidecar)
            .and_then(|doc| doc.last_export(&copy).cloned());
        let raw_dir = sidecar.parent().unwrap_or(Path::new(".")).to_path_buf();
        let (dir, name) = match &last {
            Some(x) => {
                let p = library::normalize(&raw_dir.join(&x.path));
                (
                    p.parent().map(Path::to_path_buf).unwrap_or(raw_dir.clone()),
                    p.file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                )
            }
            None => (
                raw_dir
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or(raw_dir.clone()),
                library::export_name(&stem(&sidecar), &copy, ext_of(fmt)),
            ),
        };
        if let Some(p) = rfd::FileDialog::new()
            .set_directory(&dir)
            .set_file_name(&name)
            .add_filter("TIFF", &["tif", "tiff"])
            .add_filter("PNG", &["png"])
            .add_filter("JPEG", &["jpg", "jpeg"])
            .save_file()
        {
            let sixteen = match &last {
                Some(x) => matches!(x.format, Format::Tiff16 | Format::Png16),
                None => matches!(fmt, Format::Tiff16 | Format::Png16),
            };
            let f = Format::from_path(&p, sixteen);
            let keep_ir = last
                .map(|x| x.keep_ir)
                .unwrap_or(self.scan_edit().proc.keep_ir);
            let q = self.st.prefs.jpeg_quality;
            self.export_doc(id, &p, f, q, keep_ir);
        }
    }

    /// Render window `id` at full resolution and export it.
    fn export_doc(&mut self, id: u64, path: &Path, fmt: Format, q: u8, keep_ir: bool) {
        self.sync_active_edit();
        let Some(i) = self.docs.iter().position(|d| d.id == id) else {
            return;
        };
        self.save_doc_edit(i);
        let (sidecar, copy, raw, edit) = {
            let d = &self.docs[i];
            match (&d.sidecar, &d.raw, &d.edit) {
                (Some(s), Some(r), Some(e)) => (s.clone(), d.copy.clone(), r.clone(), e.clone()),
                _ => return,
            }
        };
        let img = if keep_ir {
            library::render(&raw, &edit, true)
        } else {
            match self.doc_output(id) {
                Some(img) => img,
                None => return,
            }
        };
        let Some(doc) = self.documents.get_mut(&sidecar) else {
            return;
        };
        let res = library::export(doc, &sidecar, &copy, &img, path, fmt, q, keep_ir)
            .and_then(|_| doc.save(&sidecar));
        match res {
            Ok(()) => {
                self.status = format!("Exported {}", path.display());
                self.log
                    .push(format!("The image was exported as \"{}\".", path.display()));
                self.docs[i].path = Some(path.to_path_buf());
                self.docs[i].title = self.doc_title(&sidecar, &copy, &edit);
            }
            Err(e) => self.dlg.message = Some(format!("Error exporting the image: {e}")),
        }
    }

    /// Give window `id` this edit (and the tool palette, if it is the one edited).
    fn set_doc_edit(&mut self, id: u64, e: EditState) {
        if self.target == Target::Doc(id) {
            docview::store_edit(&e, &mut self.st);
            self.proc_dirty = true;
        }
        if let Some(d) = self.docs.iter_mut().find(|d| d.id == id) {
            d.edit = Some(e);
            d.changed_at = Some(Instant::now());
        }
    }

    fn doc_ref(&self, id: u64) -> Option<(PathBuf, String)> {
        self.docs
            .iter()
            .find(|d| d.id == id)
            .and_then(|d| d.sidecar.clone().map(|s| (s, d.copy.clone())))
    }

    /// Edit > New Virtual Copy: another version of the raw scan, starting from the
    /// window's current edit, opened in its own window.
    pub fn new_virtual_copy(&mut self, id: u64, name: &str) {
        self.sync_active_edit();
        let Some((sidecar, _)) = self.doc_ref(id) else {
            return;
        };
        let name = name.trim().to_string();
        let edit = self
            .docs
            .iter()
            .find(|d| d.id == id)
            .and_then(|d| d.edit.clone())
            .unwrap_or_default();
        let Some(doc) = self.documents.get_mut(&sidecar) else {
            return;
        };
        if name.is_empty() || doc.copies.iter().any(|c| c.name == name) {
            self.dlg.message = Some(format!(
                "A virtual copy needs a name of its own (\"{name}\" is empty or taken)."
            ));
            return;
        }
        doc.copies.push(VirtualCopy {
            name: name.clone(),
            develop: edit,
            snapshots: vec![],
        });
        if let Err(e) = doc.save(&sidecar) {
            self.dlg.message = Some(format!("Could not save {}: {e}", sidecar.display()));
            return;
        }
        self.open_document(&sidecar, &name);
    }

    /// Edit > New Snapshot: remember the window's current edit under a name.
    pub fn new_snapshot(&mut self, id: u64, name: &str) {
        self.sync_active_edit();
        let Some((sidecar, copy)) = self.doc_ref(id) else {
            return;
        };
        let edit = self
            .docs
            .iter()
            .find(|d| d.id == id)
            .and_then(|d| d.edit.clone())
            .unwrap_or_default();
        let Some(doc) = self.documents.get_mut(&sidecar) else {
            return;
        };
        if let Some(v) = doc.snapshots_of_mut(&copy) {
            v.push(Snapshot {
                name: name.trim().to_string(),
                date: xmp_now(),
                develop: edit,
            });
        }
        if let Err(e) = doc.save(&sidecar) {
            self.dlg.message = Some(format!("Could not save {}: {e}", sidecar.display()));
        }
    }

    fn snapshots(&self, id: u64) -> Vec<Snapshot> {
        self.doc_ref(id)
            .and_then(|(s, copy)| {
                let doc = self.documents.get(&s)?;
                Some(if copy.is_empty() {
                    doc.snapshots.clone()
                } else {
                    doc.copies
                        .iter()
                        .find(|c| c.name == copy)?
                        .snapshots
                        .clone()
                })
            })
            .unwrap_or_default()
    }

    fn delete_snapshot(&mut self, id: u64, k: usize) {
        let Some((sidecar, copy)) = self.doc_ref(id) else {
            return;
        };
        if let Some(doc) = self.documents.get_mut(&sidecar) {
            if let Some(v) = doc.snapshots_of_mut(&copy) {
                if k < v.len() {
                    v.remove(k);
                }
            }
            if let Err(e) = doc.save(&sidecar) {
                self.dlg.message = Some(format!("Could not save {}: {e}", sidecar.display()));
            }
        }
    }

    /// Items of the File menu for documents.
    pub fn file_menu_documents(&mut self, ui: &mut egui::Ui, has_doc: bool) {
        let active = self.active_doc().map(|d| (d.id, d.sidecar.is_some()));
        let is_doc = active.is_some_and(|a| a.1);
        if ui
            .add_enabled(has_doc, egui::Button::new("Export").shortcut_text("Ctrl+E"))
            .on_hover_text(
                "Write the export again with the current settings (same file and format)",
            )
            .clicked()
        {
            ui.close_menu();
            self.export_active();
        }
        if ui
            .add_enabled(has_doc, egui::Button::new("Export As..."))
            .on_hover_text("Write the picture to a TIFF, PNG or JPEG file")
            .clicked()
        {
            ui.close_menu();
            self.export_as_active();
        }
        ui.separator();
        if ui
            .add_enabled(is_doc, egui::Button::new("File Info..."))
            .on_hover_text("Title, caption, keywords, film stock, roll and frame of the scan")
            .clicked()
        {
            ui.close_menu();
            if let Some((id, _)) = active {
                self.open_file_info(id);
            }
        }
        if ui
            .add_enabled(is_doc, egui::Button::new("Rename Scan..."))
            .on_hover_text("Rename the raw scan, its edits and its exports together")
            .clicked()
        {
            ui.close_menu();
            if let Some((id, _)) = active {
                let cur = self.doc_ref(id).map(|(s, _)| stem(&s)).unwrap_or_default();
                self.dlg.name_prompt = Some((NameFor::Rename, id, cur));
            }
        }
        if ui
            .add_enabled(is_doc, egui::Button::new("Delete Scan..."))
            .on_hover_text("Move the raw scan, its edits and its exports to the Trash")
            .clicked()
        {
            ui.close_menu();
            self.dlg.delete_scan = active.map(|a| a.0);
        }
    }

    /// Items of the Edit menu for documents.
    pub fn edit_menu_documents(&mut self, ui: &mut egui::Ui) {
        let active = self
            .active_doc()
            .filter(|d| d.sidecar.is_some())
            .map(|d| (d.id, d.sidecar.clone().unwrap(), d.copy.clone()));
        let on = active.is_some();
        if ui
            .add_enabled(on, egui::Button::new("New Virtual Copy..."))
            .on_hover_text("Another version of the same raw scan, with its own settings")
            .clicked()
        {
            ui.close_menu();
            if let Some((id, ..)) = &active {
                let n = self
                    .documents
                    .get(&active.as_ref().unwrap().1)
                    .map(|d| d.copies.len() + 2)
                    .unwrap_or(2);
                self.dlg.name_prompt = Some((NameFor::VirtualCopy, *id, format!("copy{n}")));
            }
        }
        if ui
            .add_enabled(on, egui::Button::new("New Snapshot..."))
            .on_hover_text("Remember the current settings under a name")
            .clicked()
        {
            ui.close_menu();
            if let Some((id, ..)) = &active {
                let n = self.snapshots(*id).len() + 1;
                self.dlg.name_prompt = Some((NameFor::Snapshot, *id, format!("Snapshot {n}")));
            }
        }
        if let Some((id, sidecar, copy)) = active {
            let snaps = self.snapshots(id);
            ui.add_enabled_ui(!snaps.is_empty(), |ui| {
                ui.menu_button("Restore Snapshot", |ui| {
                    for s in &snaps {
                        if ui.button(&s.name).on_hover_text(&s.date).clicked() {
                            ui.close_menu();
                            self.set_doc_edit(id, s.develop.clone());
                        }
                    }
                });
                ui.menu_button("Delete Snapshot", |ui| {
                    for (k, s) in snaps.iter().enumerate() {
                        if ui.button(&s.name).clicked() {
                            ui.close_menu();
                            self.delete_snapshot(id, k);
                        }
                    }
                });
            });
            let versions: Vec<String> = self
                .documents
                .get(&sidecar)
                .map(|d| {
                    std::iter::once(String::new())
                        .chain(d.copies.iter().map(|c| c.name.clone()))
                        .filter(|c| *c != copy)
                        .collect()
                })
                .unwrap_or_default();
            ui.add_enabled_ui(!versions.is_empty(), |ui| {
                ui.menu_button("Open Version", |ui| {
                    for v in &versions {
                        let label = if v.is_empty() {
                            "Main version"
                        } else {
                            v.as_str()
                        };
                        if ui.button(label).clicked() {
                            ui.close_menu();
                            self.open_document(&sidecar, v);
                        }
                    }
                });
            });
        } else {
            ui.add_enabled(false, egui::Button::new("Restore Snapshot"));
            ui.add_enabled(false, egui::Button::new("Open Version"));
        }
        ui.separator();
    }

    fn open_file_info(&mut self, id: u64) {
        let Some((sidecar, _)) = self.doc_ref(id) else {
            return;
        };
        if let Some(doc) = self.documents.get(&sidecar) {
            let m = &doc.meta;
            self.dlg.file_info = Some((
                id,
                InfoDraft {
                    title: m.title.clone(),
                    caption: m.caption.clone(),
                    keywords: m.keywords.join(", "),
                    film_stock: m.film_stock.clone(),
                    roll: m.roll.clone(),
                    frame_number: m.frame_number.clone(),
                },
            ));
        }
    }

    fn apply_file_info(&mut self, id: u64, f: InfoDraft) {
        let Some((sidecar, _)) = self.doc_ref(id) else {
            return;
        };
        if let Some(doc) = self.documents.get_mut(&sidecar) {
            let m = &mut doc.meta;
            m.title = f.title.trim().to_string();
            m.caption = f.caption.trim().to_string();
            m.keywords = f
                .keywords
                .split(',')
                .map(|k| k.trim().to_string())
                .filter(|k| !k.is_empty())
                .collect();
            m.film_stock = f.film_stock.trim().to_string();
            m.roll = f.roll.trim().to_string();
            m.frame_number = f.frame_number.trim().to_string();
            if let Err(e) = doc.save(&sidecar) {
                self.dlg.message = Some(format!("Could not save {}: {e}", sidecar.display()));
            }
        }
    }

    /// File > Rename Scan: rename the raw scan, its sidecar and its exports; every window
    /// of the document follows.
    pub fn rename_scan(&mut self, id: u64, name: &str) {
        self.sync_active_edit();
        let Some((sidecar, _)) = self.doc_ref(id) else {
            return;
        };
        self.autosave_documents_now();
        match library::rename_scan(&sidecar, name) {
            Ok(new) => {
                self.log
                    .push(format!("{} renamed {}.", stem(&sidecar), stem(&new)));
                // the renamed document, as written (file names and export paths)
                match ocs_core::document::Document::load(&new) {
                    Ok(doc) => {
                        self.documents.remove(&sidecar);
                        self.documents.insert(new.clone(), doc);
                    }
                    Err(e) => {
                        self.dlg.message = Some(format!("Error reading {}: {e}", new.display()))
                    }
                }
                for i in 0..self.docs.len() {
                    if self.docs[i].sidecar.as_ref() != Some(&sidecar) {
                        continue;
                    }
                    self.docs[i].sidecar = Some(new.clone());
                    let copy = self.docs[i].copy.clone();
                    let dir = new.parent().unwrap_or(Path::new("."));
                    self.docs[i].path = self
                        .documents
                        .get(&new)
                        .and_then(|d| d.last_export(&copy))
                        .map(|x| library::normalize(&dir.join(&x.path)));
                    if let Some(e) = self.docs[i].edit.clone() {
                        self.docs[i].title = self.doc_title(&new, &copy, &e);
                    }
                }
            }
            Err(e) => self.dlg.message = Some(format!("Could not rename the scan: {e}")),
        }
    }

    fn delete_scan(&mut self, id: u64) {
        self.sync_active_edit();
        let Some((sidecar, _)) = self.doc_ref(id) else {
            return;
        };
        self.autosave_documents_now();
        match library::delete_scan(&sidecar) {
            Ok(files) => {
                self.log.push(format!(
                    "{} moved to the Trash ({} files).",
                    stem(&sidecar),
                    files.len()
                ));
                for d in self.docs.iter_mut() {
                    if d.sidecar.as_ref() == Some(&sidecar) {
                        d.open = false;
                        d.sidecar = None; // nothing left to save
                    }
                }
                self.documents.remove(&sidecar);
                if matches!(self.target, Target::Doc(t) if !self.docs.iter().any(|d| d.id == t && d.open))
                {
                    self.activate(Target::Scan);
                }
            }
            Err(e) => self.dlg.message = Some(format!("Could not delete the scan: {e}")),
        }
    }

    /// The dialogs of this module.
    pub fn document_dialogs(&mut self, ctx: &egui::Context, area: Rect) {
        let button = |ui: &mut egui::Ui, l: &str| {
            ui.add(egui::Button::new(l).min_size(Vec2::new(90.0, 22.0)))
                .clicked()
        };
        if let Some(stems) = self.dlg.clash.clone() {
            let mut choice: Option<Option<ClashChoice>> = None;
            modal_window("Files Already Exist", "clash", area, Vec2::new(420.0, 150.0)).show(
                ctx,
                |ui| {
                    theme::title_bar(ui, "Files Already Exist", false);
                    let list = if stems.len() > 4 {
                        format!("{} and {} more", stems[..4].join(", "), stems.len() - 4)
                    } else {
                        stems.join(", ")
                    };
                    ui.label(format!(
                        "Scans named {list} already exist in this folder (exports, raw DNGs or edits)."
                    ));
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if button(ui, "Replace") {
                            choice = Some(Some(ClashChoice::Replace));
                        }
                        if button(ui, "Keep Both") {
                            choice = Some(Some(ClashChoice::KeepBoth));
                        }
                        if button(ui, "Cancel") {
                            choice = Some(None);
                        }
                    });
                    ui.label(
                        egui::RichText::new(
                            "Replace moves the old files to the Trash; Keep Both gives the new scans the next free names.",
                        )
                        .small()
                        .color(theme::pal().text_dim),
                    );
                },
            );
            if let Some(c) = choice {
                self.dlg.clash = None;
                if let Some(c) = c {
                    self.start_scan_with(Some(c));
                }
            }
        }
        if let Some((export, sidecar, copy)) = self.dlg.open_link.clone() {
            let mut choice: Option<bool> = None;
            modal_window("Open", "open_link", area, Vec2::new(420.0, 110.0)).show(ctx, |ui| {
                theme::title_bar(ui, "Open", false);
                ui.label(format!(
                    "{} was exported from the raw scan {}. Open the raw scan to edit it?",
                    export.file_name().unwrap_or_default().to_string_lossy(),
                    sidecar.display()
                ));
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if button(ui, "Open Raw Scan") {
                        choice = Some(true);
                    }
                    if button(ui, "Open Image") {
                        choice = Some(false);
                    }
                });
            });
            if let Some(raw) = choice {
                self.dlg.open_link = None;
                if raw {
                    self.open_document(&sidecar, &copy);
                } else {
                    self.open_image(export);
                }
            }
        }
        if let Some((what, id, mut name)) = self.dlg.name_prompt.clone() {
            let title = match what {
                NameFor::VirtualCopy => "New Virtual Copy",
                NameFor::Snapshot => "New Snapshot",
                NameFor::Rename => "Rename Scan",
            };
            let mut close: Option<bool> = None;
            modal_window(title, "name_prompt", area, Vec2::new(320.0, 90.0)).show(ctx, |ui| {
                theme::title_bar(ui, title, false);
                ui.horizontal(|ui| {
                    ui.label("Name:");
                    let r = ui.text_edit_singleline(&mut name);
                    if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        close = Some(true);
                    }
                    r.request_focus();
                });
                ui.horizontal(|ui| {
                    if button(ui, "OK") {
                        close = Some(true);
                    }
                    if button(ui, "Cancel") {
                        close = Some(false);
                    }
                });
            });
            match close {
                Some(ok) => {
                    self.dlg.name_prompt = None;
                    if ok {
                        match what {
                            NameFor::VirtualCopy => self.new_virtual_copy(id, &name),
                            NameFor::Snapshot => self.new_snapshot(id, &name),
                            NameFor::Rename => self.rename_scan(id, &name),
                        }
                    }
                }
                None => self.dlg.name_prompt = Some((what, id, name)),
            }
        }
        if let Some((id, mut f)) = self.dlg.file_info.clone() {
            let mut close: Option<bool> = None;
            modal_window("File Info", "file_info", area, Vec2::new(420.0, 230.0)).show(ctx, |ui| {
                theme::title_bar(ui, "File Info", false);
                egui::Grid::new("file_info_grid")
                    .num_columns(2)
                    .show(ui, |ui| {
                        for (l, v) in [
                            ("Title", &mut f.title),
                            ("Caption", &mut f.caption),
                            ("Keywords", &mut f.keywords),
                            ("Film stock", &mut f.film_stock),
                            ("Roll", &mut f.roll),
                            ("Frame number", &mut f.frame_number),
                        ] {
                            ui.label(l);
                            ui.add(egui::TextEdit::singleline(v).desired_width(300.0));
                            ui.end_row();
                        }
                    });
                ui.label(
                    egui::RichText::new("Keywords are separated by commas.")
                        .small()
                        .color(theme::pal().text_dim),
                );
                ui.horizontal(|ui| {
                    if button(ui, "OK") {
                        close = Some(true);
                    }
                    if button(ui, "Cancel") {
                        close = Some(false);
                    }
                });
            });
            match close {
                Some(ok) => {
                    self.dlg.file_info = None;
                    if ok {
                        self.apply_file_info(id, f);
                    }
                }
                None => self.dlg.file_info = Some((id, f)),
            }
        }
        if let Some(id) = self.dlg.delete_scan {
            let name = self.doc_ref(id).map(|(s, _)| stem(&s)).unwrap_or_default();
            let mut close: Option<bool> = None;
            modal_window("Delete Scan", "delete_scan", area, Vec2::new(400.0, 100.0)).show(
                ctx,
                |ui| {
                    theme::title_bar(ui, "Delete Scan", false);
                    ui.label(format!(
                        "Move \"{name}\" to the Trash: its raw DNGs, its edits (all versions) and its exports?"
                    ));
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if button(ui, "Move to Trash") {
                            close = Some(true);
                        }
                        if button(ui, "Cancel") {
                            close = Some(false);
                        }
                    });
                },
            );
            if let Some(ok) = close {
                self.dlg.delete_scan = None;
                if ok {
                    self.delete_scan(id);
                }
            }
        }
    }
}
