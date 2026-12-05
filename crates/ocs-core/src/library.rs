//! Scans on disk: the raw DNGs and the XMP sidecar in the raw folder, the exports next
//! to it (see `docs/RAW_FORMAT.md`). Naming, saving a new scan, opening a document from
//! any of its files, exporting, and finding every file of a scan.

use std::path::{Component, Path, PathBuf};

use crate::develop::{effective, Develop};
use crate::document::{self, Descriptive, Document, ExportRecord, ExposureRef, ScanInfo};
use crate::error::{Error, Result};
use crate::image::RawImage;
use crate::output::Format;
use crate::process::{self, RawScan};

fn err(m: impl Into<String>) -> Error {
    Error::Image(m.into())
}

/// File name of one exposure: `photo07.dng`, `photo07_ev-1.5.dng`.
pub fn dng_name(stem: &str, ev: f32) -> String {
    if ev == 0.0 {
        format!("{stem}.dng")
    } else {
        format!("{stem}_ev{ev:+.1}.dng")
    }
}

/// Replace the characters file names cannot hold.
pub fn sanitize(name: &str) -> String {
    name.chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\0' => '_',
            c => c,
        })
        .collect()
}

/// File name of an export: `photo07.tif`, `photo07-BW.tif` for a virtual copy.
pub fn export_name(stem: &str, copy: &str, ext: &str) -> String {
    if copy.is_empty() {
        format!("{stem}.{ext}")
    } else {
        format!("{stem}-{}.{ext}", sanitize(copy))
    }
}

/// Stem of a document from any of its raw files (`photo07_ev+1.5.dng` → `photo07`).
pub fn stem_of(path: &Path) -> String {
    let s = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    if let Some(k) = s.rfind("_ev") {
        let tail = &s[k + 3..];
        if tail.starts_with(['+', '-']) && tail[1..].parse::<f32>().is_ok() {
            return s[..k].to_string();
        }
    }
    s
}

/// The sidecar of a document stem in a raw folder.
pub fn sidecar_path(raw_dir: &Path, stem: &str) -> PathBuf {
    raw_dir.join(format!("{stem}.xmp"))
}

/// The raw folder of an export folder (`name` empty or `.` = the export folder itself).
pub fn raw_dir(out_dir: &Path, name: &str) -> PathBuf {
    let n = name.trim();
    if n.is_empty() || n == "." {
        out_dir.to_path_buf()
    } else {
        out_dir.join(n)
    }
}

/// Remove `.` and `..` components without touching the file system.
pub fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            c => out.push(c),
        }
    }
    out
}

/// `to` relative to the folder `from` (both absolute, or both relative to the same
/// folder).
pub fn relative(from: &Path, to: &Path) -> PathBuf {
    let abs = |p: &Path| {
        let p = if p.is_absolute() {
            p.to_path_buf()
        } else {
            std::env::current_dir().unwrap_or_default().join(p)
        };
        normalize(&p)
    };
    let (f, t) = (abs(from), abs(to));
    let fc: Vec<_> = f.components().collect();
    let tc: Vec<_> = t.components().collect();
    let common = fc.iter().zip(&tc).take_while(|(a, b)| a == b).count();
    let mut out = PathBuf::new();
    for _ in common..fc.len() {
        out.push("..");
    }
    for c in &tc[common..] {
        out.push(c);
    }
    out
}

fn rel_string(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

/// Every file a new scan named `stem` would write: the export, the DNGs, the sidecar.
pub fn frame_files(
    out_dir: &Path,
    raw_dir: &Path,
    stem: &str,
    evs: &[f32],
    ext: &str,
) -> Vec<PathBuf> {
    let mut v = vec![out_dir.join(export_name(stem, "", ext))];
    v.extend(evs.iter().map(|&ev| raw_dir.join(dng_name(stem, ev))));
    v.push(sidecar_path(raw_dir, stem));
    v
}

/// Whether a new scan named `stem` would overwrite a file.
pub fn clashes(out_dir: &Path, raw_dir: &Path, stem: &str, evs: &[f32], ext: &str) -> bool {
    frame_files(out_dir, raw_dir, stem, evs, ext)
        .iter()
        .any(|p| p.exists())
}

/// `stem`, or the first of `stem-2`, `stem-3`… that clashes with nothing.
pub fn next_free_stem(
    out_dir: &Path,
    raw_dir: &Path,
    stem: &str,
    evs: &[f32],
    ext: &str,
) -> String {
    if !clashes(out_dir, raw_dir, stem, evs, ext) {
        return stem.to_string();
    }
    (2..)
        .map(|n| format!("{stem}-{n}"))
        .find(|s| !clashes(out_dir, raw_dir, s, evs, ext))
        .unwrap()
}

/// EVs of the exposures of a scan: the metered one, and with an HDR step the bracket
/// (`-step`, `0`, `+step`), as the scanner workflow makes it.
pub fn bracket_evs(hdr_step: Option<f32>) -> Vec<f32> {
    match hdr_step.filter(|s| *s > 0.0) {
        Some(s) => {
            let s = s.abs().max(0.1);
            vec![-s, 0.0, s]
        }
        None => vec![0.0],
    }
}

/// Where the new scans of a batch go: the folder of their exports, the raw folder, and
/// their stems. `stems` are made free of clashes ("Keep Both"): each one that clashes
/// with existing files, or with another stem of the batch, gets the next free name.
pub fn free_stems(
    out_dir: &Path,
    raw_dir: &Path,
    stems: &[String],
    evs: &[f32],
    ext: &str,
) -> Vec<String> {
    let mut taken: Vec<String> = vec![];
    for s in stems {
        let mut free = next_free_stem(out_dir, raw_dir, s, evs, ext);
        let mut n = 2;
        while taken.contains(&free) {
            free = next_free_stem(out_dir, raw_dir, &format!("{s}-{n}"), evs, ext);
            n += 1;
        }
        taken.push(free);
    }
    taken
}

/// Write a new scan: one DNG per exposure and the sidecar, in `raw_dir`. `info`
/// describes the metered exposure (its document, bracket and EV fields are filled in
/// here); `preview` is the picture as rendered at scan time.
pub fn save_scan(
    raw_dir: &Path,
    stem: &str,
    scan: &RawScan,
    info: &ScanInfo,
    develop: &Develop,
    meta: &Descriptive,
    preview: Option<&RawImage>,
) -> Result<(PathBuf, Document)> {
    std::fs::create_dir_all(raw_dir)?;
    let mut doc = Document::new(vec![]);
    doc.develop = develop.clone();
    doc.meta = meta.clone();
    let bracket = uuid::Uuid::new_v4().simple().to_string();
    for (img, &ev) in scan.exposures.iter().zip(&scan.ev) {
        let name = dng_name(stem, ev);
        let id = document::new_raw_id();
        let mut i = info.clone();
        i.document_id = doc.document_id.clone();
        i.bracket_id = bracket.clone();
        i.ev = ev;
        i.exposure[0] *= 2f32.powf(ev);
        if i.date.is_empty() {
            i.date = document::xmp_now();
        }
        let meta = crate::dng::DngMeta {
            model: info.scanner.clone(),
            serial: None,
            software: format!("OpenCoolScan {}", env!("CARGO_PKG_VERSION")),
            datetime: document::tiff_now(),
            raw_data_unique_id: id,
            original_file_name: name.clone(),
            xmp: i.to_xmp(),
        };
        crate::dng::write(&raw_dir.join(&name), img, &meta, preview)?;
        doc.exposures.push(ExposureRef {
            file: name,
            raw_data_unique_id: id,
            ev,
        });
    }
    let sidecar = sidecar_path(raw_dir, stem);
    doc.save(&sidecar)?;
    Ok((sidecar, doc))
}

/// The metered exposure (auto exposure resolved, analog gain included) `raw` was
/// scanned with, just after scanning it: the exposure of a single scan, the base of an
/// HDR bracket.
pub fn metered_exposure(
    s: &crate::scanner::Scanner,
    raw: &RawScan,
) -> Option<crate::scanner::Exposure> {
    let mut e = s.last_scan_exposure?;
    // after a bracket, the last exposure is the lightest one
    if let Some(&last) = raw.ev.last().filter(|_| raw.is_hdr()) {
        e.multiplier /= 2f64.powf(last as f64);
    }
    Some(e)
}

/// How a frame was just scanned by `s` with `p` (the metered exposure's values), for
/// its DNGs.
pub fn scan_info_of(
    s: &crate::scanner::Scanner,
    p: &crate::scanner::ScanParams,
    raw: &RawScan,
    passes: u32,
) -> ScanInfo {
    use crate::scanner::{AutoExposure, Focus};
    let e = metered_exposure(s, raw).unwrap_or(p.exposure);
    let img = raw.base();
    ScanInfo {
        scanner: s.inquiry.product.trim().to_string(),
        firmware: s.inquiry.revision.trim().to_string(),
        frame: p.frame,
        frame_offset_mm: p.offset_mm as f32,
        area_mm: p.area.map(|a| {
            [
                a.x0 as f32,
                a.y0 as f32,
                (a.x1 - a.x0) as f32,
                (a.y1 - a.y0) as f32,
            ]
        }),
        dpi: img.res_x,
        bits: p.bits,
        hardware_samples: p.hw_samples,
        passes: passes.max(1),
        infrared: img.has_ir(),
        auto_exposure: match p.auto_exposure {
            AutoExposure::Off => "Off",
            AutoExposure::On => "On",
            AutoExposure::WhiteBalance => "WhiteBalance",
            AutoExposure::Smart => "Smart",
        }
        .into(),
        exposure: [e.multiplier as f32, e.r as f32, e.g as f32, e.b as f32],
        analog_gain: e.gain.map(|g| g as f32),
        focus: match p.focus {
            Focus::Keep => "Keep",
            Focus::AutoCentre => "AutoCentre",
            Focus::AutoAt(..) => "AutoAt",
            Focus::Manual(_) => "Manual",
        }
        .into(),
        focus_position: s.focus_position,
        ..Default::default()
    }
}

/// The scan metadata embedded in a DNG.
pub fn scan_info(dng: &Path) -> Result<ScanInfo> {
    let (_, x) = crate::dng::read_meta(dng)?;
    ScanInfo::from_xmp(&x.ok_or_else(|| err(format!("{}: no XMP", dng.display())))?)
}

/// A document opened from one of its files.
pub struct Opened {
    pub sidecar: PathBuf,
    pub doc: Document,
    pub scan: RawScan,
    pub warnings: Vec<String>,
}

/// Whether a file is a raw document file (DNG or XMP sidecar).
pub fn is_document_file(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .as_deref(),
        Some("dng") | Some("xmp")
    )
}

/// Open a document from its sidecar or any of its DNGs. A missing sidecar is rebuilt
/// from the DNGs of the bracket (and written).
pub fn open_document(path: &Path) -> Result<Opened> {
    let dir = path
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
        .to_path_buf();
    let stem = stem_of(path);
    let sidecar = sidecar_path(&dir, &stem);
    let mut warnings = vec![];
    let doc = if sidecar.exists() {
        Document::load(&sidecar)?
    } else {
        let is_dng = path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("dng"));
        if !is_dng {
            return Err(err(format!("{}: file not found", sidecar.display())));
        }
        let own = scan_info(path)?;
        // the other DNGs of the bracket: same stem and same BracketID
        let mut exps = vec![];
        for e in std::fs::read_dir(&dir)?.flatten() {
            let p = e.path();
            if !p.extension().is_some_and(|x| x.eq_ignore_ascii_case("dng")) || stem_of(&p) != stem
            {
                continue;
            }
            let Ok((id, Some(x))) = crate::dng::read_meta(&p) else {
                continue;
            };
            let Ok(i) = ScanInfo::from_xmp(&x) else {
                continue;
            };
            if i.bracket_id == own.bracket_id {
                exps.push(ExposureRef {
                    file: p.file_name().unwrap().to_string_lossy().into_owned(),
                    raw_data_unique_id: id.unwrap_or([0; 16]),
                    ev: i.ev,
                });
            }
        }
        exps.sort_by(|a, b| a.ev.total_cmp(&b.ev));
        let mut d = Document::new(exps);
        if !own.document_id.is_empty() {
            d.document_id = own.document_id;
        }
        d.save(&sidecar)?;
        warnings.push(format!(
            "{} was missing: a new one was made with default settings.",
            sidecar.display()
        ));
        d
    };
    let mut v = vec![];
    for x in &doc.exposures {
        let p = dir.join(&x.file);
        if !p.exists() {
            warnings.push(format!(
                "{}: exposure missing, opened without it.",
                p.display()
            ));
            continue;
        }
        let c = crate::dng::read(&p)?;
        if c.raw_data_unique_id
            .is_some_and(|id| id != x.raw_data_unique_id)
        {
            warnings.push(format!(
                "{}: not the file this document was made with.",
                p.display()
            ));
        }
        v.push((x.ev, c.image));
    }
    if v.is_empty() {
        return Err(err(format!(
            "{}: none of its DNG files was found",
            sidecar.display()
        )));
    }
    let w = (v[0].1.width, v[0].1.height);
    v.retain(|(ev, img)| {
        let ok = (img.width, img.height) == w;
        if !ok {
            warnings.push(format!("exposure {ev:+.1} EV has another size, ignored."));
        }
        ok
    });
    Ok(Opened {
        sidecar,
        doc,
        scan: RawScan::bracket(v),
        warnings,
    })
}

/// Render a version of a document at full resolution.
pub fn render(scan: &RawScan, develop: &Develop, keep_ir: bool) -> RawImage {
    let mut s = effective(develop, false);
    s.keep_ir = keep_ir;
    process::process_scan(scan, &s).0
}

/// Write an export of version `copy` (rendered as `img`), with an XMP packet pointing
/// back to the document, and record it in the document (the caller saves the sidecar).
#[allow(clippy::too_many_arguments)]
pub fn export(
    doc: &mut Document,
    sidecar: &Path,
    copy: &str,
    img: &RawImage,
    target: &Path,
    format: Format,
    jpeg_quality: u8,
    keep_ir: bool,
) -> Result<()> {
    let develop = doc
        .develop_of(copy)
        .ok_or_else(|| err(format!("no virtual copy named \"{copy}\"")))?
        .clone();
    let sdir = sidecar.parent().unwrap_or(Path::new("."));
    let tdir = target.parent().unwrap_or(Path::new("."));
    let source = rel_string(&relative(tdir, sidecar));
    let mut x = doc.export_xmp(copy, &source, true);
    // a JPEG APP1 segment holds at most 64 KB: drop the copy of the settings if needed
    if format == Format::Jpeg && x.len() > 65000 {
        x = doc.export_xmp(copy, &source, false);
    }
    if let Some(d) = tdir.to_str().filter(|d| !d.is_empty()) {
        std::fs::create_dir_all(d)?;
    }
    crate::output::save_with_xmp(img, target, format, jpeg_quality, Some(&x))?;
    doc.record_export(ExportRecord {
        copy: copy.to_string(),
        path: rel_string(&relative(sdir, target)),
        format,
        jpeg_quality,
        keep_ir,
        date: document::xmp_now(),
        digest: document::develop_digest(&develop),
    });
    Ok(())
}

/// The XMP packet embedded in a file (TIFF, JPEG or PNG written by [`export`]).
pub fn embedded_xmp(path: &Path) -> Option<String> {
    let d = std::fs::read(path).ok()?;
    let find = |pat: &[u8], from: usize| {
        d[from..]
            .windows(pat.len())
            .position(|w| w == pat)
            .map(|k| k + from)
    };
    let a = find(b"<x:xmpmeta", 0)?;
    let end = b"</x:xmpmeta>";
    let b = find(end, a)? + end.len();
    String::from_utf8(d[a..b].to_vec()).ok()
}

/// The document an export was made from: its sidecar (when found, with the matching
/// document ID) and the version (`""` = main version).
///
/// When the sidecar is no longer where the export says (the scan was renamed, or its
/// files moved by hand), it is looked for by its document ID in the folder the link
/// pointed into, the export's folder and the export folder's sub-folders.
pub fn linked_document(export: &Path) -> Option<(PathBuf, String)> {
    let x = embedded_xmp(export)?;
    let (id, source, copy) = document::read_export_link(&x)?;
    let dir = export.parent().unwrap_or(Path::new("."));
    let sidecar = normalize(&dir.join(source));
    if Document::load(&sidecar).is_ok_and(|d| d.document_id == id) {
        return Some((sidecar, copy));
    }
    let mut dirs: Vec<PathBuf> = sidecar
        .parent()
        .map(Path::to_path_buf)
        .into_iter()
        .collect();
    dirs.push(dir.to_path_buf());
    if let Ok(rd) = std::fs::read_dir(dir) {
        let mut subs: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        subs.sort();
        dirs.extend(subs);
    }
    find_by_document_id(&dirs, &id).map(|p| (p, copy))
}

/// The sidecar with this document ID in one of these folders.
fn find_by_document_id(dirs: &[PathBuf], id: &str) -> Option<PathBuf> {
    for d in dirs {
        let Ok(rd) = std::fs::read_dir(d) else {
            continue;
        };
        let mut found: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("xmp")))
            .collect();
        found.sort();
        for p in found {
            // cheap test before parsing
            let Ok(text) = std::fs::read_to_string(&p) else {
                continue;
            };
            if !text.contains(id) {
                continue;
            }
            if Document::from_xmp(&text).is_ok_and(|d| d.document_id == id) {
                return Some(p);
            }
        }
    }
    None
}

/// Rename a scan: its DNGs, its sidecar, and the exports named after it (`scan001.tif`,
/// `scan001-BW.jpg`; an export given another name keeps it), updating the file names
/// the sidecar lists. Exports keep their link through the document ID (see
/// [`linked_document`]). Returns the new sidecar. Nothing is renamed if a file of the
/// new name exists; a failure half-way puts the files back.
pub fn rename_scan(sidecar: &Path, new_stem: &str) -> Result<PathBuf> {
    let new = new_stem.trim();
    if new.is_empty() || new.starts_with('.') || sanitize(new) != new {
        return Err(err(format!("\"{new}\" cannot be a file name")));
    }
    let old = stem_of(sidecar);
    if new == old {
        return Ok(sidecar.to_path_buf());
    }
    let dir = sidecar.parent().unwrap_or(Path::new(".")).to_path_buf();
    let mut doc = Document::load(sidecar)?;
    let mut moves: Vec<(PathBuf, PathBuf)> = vec![];
    for x in doc.exposures.iter_mut() {
        let name = dng_name(new, x.ev);
        moves.push((dir.join(&x.file), dir.join(&name)));
        x.file = name;
    }
    for x in doc.exports.iter_mut() {
        let from = normalize(&dir.join(&x.path));
        let ext = from
            .extension()
            .map(|e| e.to_string_lossy().into_owned())
            .unwrap_or_default();
        let ours = export_name(&old, &x.copy, &ext);
        if from.file_name().and_then(|n| n.to_str()) != Some(ours.as_str()) {
            continue; // named by the user: kept
        }
        let to = from.with_file_name(export_name(new, &x.copy, &ext));
        x.path = rel_string(&relative(&dir, &to));
        if !moves.iter().any(|(f, _)| *f == from) {
            moves.push((from, to));
        }
    }
    moves.retain(|(f, _)| f.exists());
    let new_sidecar = sidecar_path(&dir, new);
    if let Some(p) = moves
        .iter()
        .map(|(_, t)| t)
        .chain(std::iter::once(&new_sidecar))
        .find(|t| t.exists())
    {
        return Err(err(format!("{} already exists", p.display())));
    }
    let mut done: Vec<(PathBuf, PathBuf)> = vec![];
    let undo = |done: &[(PathBuf, PathBuf)]| {
        for (f, t) in done.iter().rev() {
            let _ = std::fs::rename(t, f);
        }
    };
    for (f, t) in &moves {
        if let Err(e) = std::fs::rename(f, t) {
            undo(&done);
            return Err(e.into());
        }
        done.push((f.clone(), t.clone()));
    }
    if let Err(e) = doc.save(&new_sidecar) {
        undo(&done);
        return Err(e);
    }
    std::fs::remove_file(sidecar)?;
    Ok(new_sidecar)
}

/// Every file of a document that exists: its DNGs, the sidecar, and the exports it
/// lists.
pub fn scan_files(sidecar: &Path) -> Result<Vec<PathBuf>> {
    let doc = Document::load(sidecar)?;
    let dir = sidecar.parent().unwrap_or(Path::new("."));
    let mut v: Vec<PathBuf> = doc
        .exposures
        .iter()
        .map(|x| dir.join(&x.file))
        .chain(std::iter::once(sidecar.to_path_buf()))
        .chain(doc.exports.iter().map(|x| normalize(&dir.join(&x.path))))
        .filter(|p| p.exists())
        .collect();
    v.sort();
    v.dedup();
    Ok(v)
}

/// Move to the Trash the files of an earlier scan named `stem` (its document, and any
/// file a new scan of that name would write). Returns the files moved.
pub fn trash_frame(
    out_dir: &Path,
    raw_dir: &Path,
    stem: &str,
    evs: &[f32],
    ext: &str,
) -> Result<Vec<PathBuf>> {
    let mut files = scan_files(&sidecar_path(raw_dir, stem)).unwrap_or_default();
    files.extend(frame_files(out_dir, raw_dir, stem, evs, ext));
    files.retain(|f| f.exists());
    files.sort();
    files.dedup();
    if !files.is_empty() {
        trash::delete_all(&files).map_err(|e| err(format!("moving to the Trash: {e}")))?;
    }
    Ok(files)
}

/// Move every file of a document to the desktop Trash. Returns the files moved.
pub fn delete_scan(sidecar: &Path) -> Result<Vec<PathBuf>> {
    let files = scan_files(sidecar)?;
    trash::delete_all(&files).map_err(|e| err(format!("moving to the Trash: {e}")))?;
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ocs-lib-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn scan(ir: bool, evs: &[f32]) -> RawScan {
        let ch = if ir { 4 } else { 3 };
        RawScan::bracket(
            evs.iter()
                .enumerate()
                .map(|(k, &ev)| {
                    let mut img = RawImage::new(120, 80, ch, 2900, 2900, 14);
                    for (i, v) in img.data.iter_mut().enumerate() {
                        *v = ((i * 37 + k * 1000) % 60000) as u16;
                    }
                    (ev, img)
                })
                .collect(),
        )
    }

    fn info() -> ScanInfo {
        ScanInfo {
            scanner: "LS-40 ED".into(),
            dpi: 2900,
            bits: 14,
            passes: 1,
            ..Default::default()
        }
    }

    #[test]
    fn file_names_follow_the_spec() {
        assert_eq!(dng_name("photo07", 0.0), "photo07.dng");
        assert_eq!(dng_name("photo07", -1.5), "photo07_ev-1.5.dng");
        assert_eq!(dng_name("photo07", 1.5), "photo07_ev+1.5.dng");
        assert_eq!(export_name("photo07", "", "tif"), "photo07.tif");
        assert_eq!(export_name("photo07", "BW", "jpg"), "photo07-BW.jpg");
        assert_eq!(export_name("p", "a/b:c", "png"), "p-a_b_c.png");
        assert_eq!(stem_of(Path::new("/r/photo07_ev+1.5.dng")), "photo07");
        assert_eq!(stem_of(Path::new("/r/photo07.xmp")), "photo07");
    }

    #[test]
    fn relative_paths_between_folders() {
        assert_eq!(
            relative(Path::new("/a/b/raw"), Path::new("/a/b/x.tif")),
            PathBuf::from("../x.tif")
        );
        assert_eq!(
            relative(Path::new("/a/b"), Path::new("/a/b/raw/x.xmp")),
            PathBuf::from("raw/x.xmp")
        );
    }

    #[test]
    fn a_saved_bracket_opens_from_any_of_its_files() {
        let out = tmpdir("open");
        let raw = out.join("raw");
        let s = scan(true, &[-1.5, 0.0, 1.5]);
        let mut dev = Develop::default();
        dev.proc.gamma = 1.3;
        let meta = Descriptive {
            film_stock: "Portra 400".into(),
            ..Default::default()
        };
        let (sidecar, doc) = save_scan(&raw, "photo07", &s, &info(), &dev, &meta, None).unwrap();
        assert_eq!(sidecar, raw.join("photo07.xmp"));
        assert_eq!(doc.exposures.len(), 3);
        for p in [
            raw.join("photo07.dng"),
            raw.join("photo07_ev-1.5.dng"),
            raw.join("photo07_ev+1.5.dng"),
            sidecar.clone(),
        ] {
            let o = open_document(&p).unwrap();
            assert_eq!(o.sidecar, sidecar);
            assert_eq!(o.scan.ev, vec![-1.5, 0.0, 1.5]);
            assert!(o.scan.exposures[2].data == s.exposures[2].data);
            assert_eq!(o.doc.develop.proc.gamma, 1.3);
            assert_eq!(o.doc.meta.film_stock, "Portra 400");
            assert!(o.warnings.is_empty(), "{:?}", o.warnings);
        }
        // the DNGs carry the scan metadata and their bracket
        let i = scan_info(&raw.join("photo07_ev-1.5.dng")).unwrap();
        assert_eq!(i.ev, -1.5);
        assert_eq!(i.scanner, "LS-40 ED");
        assert_eq!(i.document_id, doc.document_id);
    }

    #[test]
    fn a_lost_sidecar_is_rebuilt_from_the_bracket() {
        let out = tmpdir("lost");
        let raw = out.join("raw");
        let s = scan(false, &[-1.0, 0.0, 1.0]);
        let (sidecar, _) = save_scan(
            &raw,
            "f1",
            &s,
            &info(),
            &Develop::default(),
            &Descriptive::default(),
            None,
        )
        .unwrap();
        std::fs::remove_file(&sidecar).unwrap();
        let o = open_document(&raw.join("f1_ev+1.0.dng")).unwrap();
        assert_eq!(o.scan.ev, vec![-1.0, 0.0, 1.0]);
        assert!(sidecar.exists(), "a new sidecar is written");
    }

    #[test]
    fn a_missing_exposure_opens_with_a_warning() {
        let out = tmpdir("missing");
        let raw = out.join("raw");
        let s = scan(false, &[-1.0, 0.0, 1.0]);
        let (sidecar, _) = save_scan(
            &raw,
            "f2",
            &s,
            &info(),
            &Develop::default(),
            &Descriptive::default(),
            None,
        )
        .unwrap();
        std::fs::remove_file(raw.join("f2_ev+1.0.dng")).unwrap();
        let o = open_document(&sidecar).unwrap();
        assert_eq!(o.scan.ev, vec![-1.0, 0.0]);
        assert_eq!(o.warnings.len(), 1);
    }

    #[test]
    fn renaming_a_scan_moves_every_file_and_keeps_the_links() {
        let out = tmpdir("rename");
        let raw = out.join("raw");
        let s = scan(true, &[-1.5, 0.0, 1.5]);
        let mut dev = Develop::default();
        dev.proc.gamma = 1.25;
        let (sidecar, mut doc) = save_scan(
            &raw,
            "scan001",
            &s,
            &info(),
            &dev,
            &Descriptive::default(),
            None,
        )
        .unwrap();
        doc.copies.push(crate::document::VirtualCopy {
            name: "BW".into(),
            develop: Develop::default(),
            snapshots: vec![],
        });
        let img = render(&s, &doc.develop, false);
        let main = out.join("scan001.tif");
        let bw = out.join("scan001-BW.jpg");
        let custom = out.join("beach.png");
        export(
            &mut doc,
            &sidecar,
            "",
            &img,
            &main,
            Format::Tiff8,
            95,
            false,
        )
        .unwrap();
        export(&mut doc, &sidecar, "BW", &img, &bw, Format::Jpeg, 90, false).unwrap();
        export(
            &mut doc,
            &sidecar,
            "",
            &img,
            &custom,
            Format::Png8,
            95,
            false,
        )
        .unwrap();
        doc.save(&sidecar).unwrap();

        let new = rename_scan(&sidecar, "holiday").unwrap();
        assert_eq!(new, raw.join("holiday.xmp"));
        for gone in [&sidecar, &raw.join("scan001.dng"), &main, &bw] {
            assert!(!gone.exists(), "{} still there", gone.display());
        }
        for f in ["holiday.dng", "holiday_ev-1.5.dng", "holiday_ev+1.5.dng"] {
            assert!(raw.join(f).exists(), "{f}");
        }
        // the document opens with its pixels and settings
        let o = open_document(&raw.join("holiday_ev+1.5.dng")).unwrap();
        assert!(o.warnings.is_empty(), "{:?}", o.warnings);
        assert_eq!(o.sidecar, new);
        assert_eq!(o.doc.develop.proc.gamma, 1.25);
        assert!(o.scan.exposures[0].data == s.exposures[0].data);
        // exports follow the new name, except one the user named; all still link back
        let mut paths: Vec<&str> = o.doc.exports.iter().map(|x| x.path.as_str()).collect();
        paths.sort();
        assert_eq!(
            paths,
            ["../beach.png", "../holiday-BW.jpg", "../holiday.tif"]
        );
        for (e, copy) in [
            ("holiday.tif", ""),
            ("holiday-BW.jpg", "BW"),
            ("beach.png", ""),
        ] {
            assert_eq!(
                linked_document(&out.join(e)),
                Some((new.clone(), copy.to_string())),
                "{e}"
            );
        }
    }

    #[test]
    fn renaming_onto_an_existing_scan_is_refused() {
        let out = tmpdir("rename-clash");
        let raw = out.join("raw");
        let s = scan(false, &[0.0]);
        let d = Develop::default();
        let m = Descriptive::default();
        let (a, _) = save_scan(&raw, "a", &s, &info(), &d, &m, None).unwrap();
        save_scan(&raw, "b", &s, &info(), &d, &m, None).unwrap();
        assert!(rename_scan(&a, "b").is_err());
        assert!(rename_scan(&a, "").is_err());
        assert!(rename_scan(&a, "x/y").is_err());
        assert!(raw.join("a.dng").exists() && raw.join("a.xmp").exists());
    }

    #[test]
    fn exports_point_back_to_their_document() {
        let out = tmpdir("export");
        let raw = out.join("raw");
        let s = scan(false, &[0.0]);
        let (sidecar, mut doc) = save_scan(
            &raw,
            "f3",
            &s,
            &info(),
            &Develop::default(),
            &Descriptive::default(),
            None,
        )
        .unwrap();
        let target = out.join(export_name("f3", "", "tif"));
        let img = render(&s, &doc.develop, false);
        export(
            &mut doc,
            &sidecar,
            "",
            &img,
            &target,
            Format::Tiff16,
            95,
            false,
        )
        .unwrap();
        doc.save(&sidecar).unwrap();
        assert_eq!(doc.export_outdated(""), Some(false));
        doc.develop.proc.gamma = 1.4;
        assert_eq!(doc.export_outdated(""), Some(true));
        assert_eq!(doc.exports[0].path, "../f3.tif");
        let link = linked_document(&target).unwrap();
        assert_eq!(link.0, sidecar);
        assert_eq!(link.1, "");
        // JPEG and PNG carry the link too
        for (name, f) in [("f3.jpg", Format::Jpeg), ("f3.png", Format::Png16)] {
            let t = out.join(name);
            export(&mut doc, &sidecar, "", &img, &t, f, 90, false).unwrap();
            assert_eq!(
                linked_document(&t).map(|l| l.0),
                Some(sidecar.clone()),
                "{name}"
            );
            assert!(image::open(&t).is_ok(), "{name} is still a valid image");
        }
    }

    #[test]
    fn clashes_are_found_before_scanning_and_free_stems_are_offered() {
        let out = tmpdir("clash");
        let raw = out.join("raw");
        let evs = [-1.5, 0.0, 1.5];
        assert!(!clashes(&out, &raw, "a", &evs, "tif"));
        std::fs::create_dir_all(&raw).unwrap();
        std::fs::write(raw.join("a_ev+1.5.dng"), b"x").unwrap();
        assert!(clashes(&out, &raw, "a", &evs, "tif"));
        std::fs::write(out.join("a-2.tif"), b"x").unwrap();
        assert_eq!(next_free_stem(&out, &raw, "a", &evs, "tif"), "a-3");
        // in a batch, two new scans never get the same name
        let stems = vec!["a".to_string(), "a-3".to_string(), "b".to_string()];
        assert_eq!(
            free_stems(&out, &raw, &stems, &evs, "tif"),
            ["a-3", "a-3-2", "b"]
        );
        assert_eq!(bracket_evs(Some(1.5)), [-1.5, 0.0, 1.5]);
        assert_eq!(bracket_evs(None), [0.0]);
    }

    #[test]
    fn every_file_of_a_scan_is_listed() {
        let out = tmpdir("files");
        let raw = out.join("raw");
        let s = scan(false, &[-1.0, 0.0, 1.0]);
        let (sidecar, mut doc) = save_scan(
            &raw,
            "f4",
            &s,
            &info(),
            &Develop::default(),
            &Descriptive::default(),
            None,
        )
        .unwrap();
        let target = out.join("f4.tif");
        let img = render(&s, &doc.develop, false);
        export(
            &mut doc,
            &sidecar,
            "",
            &img,
            &target,
            Format::Tiff8,
            95,
            false,
        )
        .unwrap();
        doc.save(&sidecar).unwrap();
        let mut files = scan_files(&sidecar).unwrap();
        files.sort();
        let mut want = vec![
            raw.join("f4.dng"),
            raw.join("f4_ev-1.0.dng"),
            raw.join("f4_ev+1.0.dng"),
            sidecar.clone(),
            target,
        ];
        want.sort();
        assert_eq!(files, want);
    }
}
