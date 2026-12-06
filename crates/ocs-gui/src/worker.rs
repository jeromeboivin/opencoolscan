//! Background thread owning the scanner. The UI talks to it with commands and
//! receives events, so the interface never blocks during long USB operations.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;

use ocs_core::develop::{self, Develop};
use ocs_core::document::{Descriptive, Document};
use ocs_core::library;
use ocs_core::output::Format;
use ocs_core::process::{self, RawScan};
use ocs_core::protocol::{Capabilities, Model};
use ocs_core::scanner::{Exposure, Progress, ScanParams, Scanner};
use ocs_core::sim::SimConfig;
use ocs_core::{transport, workflow, RawImage};

pub enum Cmd {
    Connect {
        sim: Option<SimConfig>,
    },
    /// Re-read the holder information (page C1) while idle. Silent: no status, no
    /// error, no Idle event; answers with `Event::Holder` only.
    Poll,
    Eject,
    Load,
    Autofocus {
        params: ScanParams,
    },
    /// Previews of one frame or of several, one after the other.
    Preview(PreviewJob),
    /// Preview of `params.area` at `params.dpi` (zoomed preview). It measures nothing the
    /// frame's scan reuses.
    PreviewArea {
        params: ScanParams,
        hdr_ev: f32,
    },
    /// Low-res scans of the given (label, params) frames.
    Thumbnails {
        jobs: Vec<(u32, ScanParams)>,
    },
    /// Detect the pictures actually on the strip.
    Detect {
        params: ScanParams,
        negative: bool,
    },
    Scan(Box<ScanJob>),
}

pub struct ScanJob {
    /// The frames to scan, in order, each with its own settings.
    pub frames: Vec<FrameJob>,
    pub passes: u32,
    /// Descriptive metadata of the new scans (film stock, roll).
    pub meta: Descriptive,
    /// Where to save each frame (same order as `frames`).
    pub save: SaveSpec,
    /// Stop at the first frame that fails (batch scans).
    pub stop_on_errors: bool,
}

/// One frame of a scan job, with its own settings.
pub struct FrameJob {
    pub frame: u32,
    /// How the frame is scanned: its exposure (analog gain included), auto exposure mode
    /// and focus.
    pub params: ScanParams,
    /// HDR: EV step of the exposure bracket (0 = a single exposure).
    pub hdr_ev: f32,
    /// The edit the new scan starts from (processed with it, stored in its sidecar).
    pub develop: Develop,
    /// The exposure and focus measured at the frame's preview: when given, the scan uses
    /// them (`params`' analog gain on top) instead of the auto exposure and focus of
    /// `params`, with no metering or focusing pass. An HDR bracket is built around it.
    pub locked: Option<Measured>,
}

/// Previews of frames, one after the other, each at preview resolution.
pub struct PreviewJob {
    /// The frames to preview, in order, each with its own settings.
    pub frames: Vec<FramePreview>,
}

/// One frame of a preview job, with its own settings.
pub struct FramePreview {
    pub frame: u32,
    /// How the frame is scanned (its resolution is brought down to the preview's).
    pub params: ScanParams,
    /// `hdr_ev` > 0: also scan the HDR bracket (-ev, metered, +ev).
    pub hdr_ev: f32,
}

/// The exposure and focus measured during a frame's preview (auto exposure and autofocus
/// as the preview preferences ask), kept with the frame so that its scan matches the
/// preview: the scan reuses them instead of metering and focusing again.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Measured {
    /// The metered exposure, without the analog gain (applied on top at scan time).
    pub exposure: Exposure,
    /// The focus position.
    pub focus: u32,
}

impl Measured {
    /// What `s` measured for the preview it just scanned with `asked` (`bracket`: as an
    /// HDR bracket).
    fn of(s: &Scanner, bracket: Option<&RawScan>, asked: &ScanParams) -> Measured {
        let e = match bracket {
            Some(b) => library::metered_exposure(s, b),
            None => s.last_scan_exposure,
        }
        .unwrap_or(asked.exposure);
        Measured {
            exposure: Exposure {
                gain: [1.0; 3],
                ..e
            },
            focus: s.focus_position,
        }
    }

    /// `p` with this exposure and focus instead of its auto exposure and focus, its
    /// analog gain applied on top as after an auto exposure.
    pub fn apply(&self, p: &ScanParams) -> ScanParams {
        ScanParams {
            exposure: Exposure {
                gain: p.exposure.gain,
                ..self.exposure
            },
            auto_exposure: ocs_core::AutoExposure::Off,
            focus: ocs_core::Focus::Manual(self.focus),
            ..p.clone()
        }
    }
}

/// Every scan is saved at once: its raw DNGs and sidecar in `raw_dir`, its export at
/// `paths[k]` (the export's file stem names the document).
pub struct SaveSpec {
    pub paths: Vec<PathBuf>,
    pub raw_dir: PathBuf,
    pub format: Format,
    pub jpeg_quality: u8,
    /// Files of an earlier scan with the same name go to the Trash first.
    pub replace: bool,
}

pub enum Event {
    Connected {
        desc: String,
        model: Model,
        caps: Capabilities,
        firmware: String,
    },
    Status(String),
    Progress(f32),
    Preview {
        frame: u32,
        /// The metered exposure.
        raw: RawImage,
        /// Every exposure, when the preview was scanned as an HDR bracket.
        bracket: Option<Box<RawScan>>,
        /// The exposure (the bracket's base) and focus the preview was scanned with, for
        /// the frame's scan to reuse; none for a zoomed preview (it measured a part of
        /// the frame only, which the frame's lock must not follow).
        measured: Option<Measured>,
    },
    Thumb {
        frame: u32,
        raw: RawImage,
    },
    /// Pictures detected on the strip, and the low-resolution overview of the whole holder
    /// (vignettes are cut from it).
    Strip {
        frames: Vec<workflow::DetectedFrame>,
        overview: Box<RawImage>,
    },
    Scanned {
        frame: u32,
        /// The export written at scan time.
        path: Option<PathBuf>,
        image: Box<RawImage>,
        /// The unprocessed scan (RGB + IR; every exposure of an HDR scan), kept to
        /// re-process without rescanning.
        raw: Box<RawScan>,
        /// The document's sidecar, and the document.
        sidecar: Option<PathBuf>,
        doc: Option<Box<Document>>,
        /// The edit the scan was processed with.
        develop: Box<Develop>,
        warnings: Vec<String>,
    },
    /// One line for the progress window's log.
    Log(String),
    /// Result of a `Cmd::Poll`: current capabilities (frames = holder capacity, 0 = no holder).
    Holder(Capabilities),
    Focus(u32),
    Error(String),
    Idle,
}

pub fn spawn(
    rx: Receiver<Cmd>,
    tx: Sender<Event>,
    cancel: Arc<AtomicBool>,
    repaint: impl Fn() + Send + 'static,
) {
    std::thread::Builder::new()
        .name("scanner".into())
        .spawn(move || {
            let mut sc: Option<Scanner> = None;
            let send = |e: Event| {
                let _ = tx.send(e);
                repaint();
            };
            while let Ok(cmd) = rx.recv() {
                if let Cmd::Poll = cmd {
                    if let Some(s) = sc.as_mut() {
                        if s.refresh_capabilities().is_ok() {
                            let _ = tx.send(Event::Holder(s.caps.clone()));
                            repaint();
                        }
                    }
                    continue;
                }
                cancel.store(false, Ordering::SeqCst);
                let res: anyhow::Result<()> = (|| {
                    match cmd {
                        Cmd::Connect { sim } => {
                            sc = None;
                            send(Event::Status("connecting...".into()));
                            let s = match sim {
                                Some(cfg) => Scanner::open(Box::new(ocs_core::sim::open_sim(cfg)))?,
                                None => {
                                    let found = transport::usb::list()?;
                                    let f = found.first().ok_or_else(|| {
                                        anyhow::anyhow!("no Nikon Coolscan found on USB — is it switched on and connected?")
                                    })?;
                                    Scanner::open(Box::new(transport::NikonUsb::new(transport::usb::UsbPipe::open(f)?)))?
                                }
                            };
                            send(Event::Connected {
                                desc: s.describe(),
                                model: s.model,
                                caps: s.caps.clone(),
                                firmware: s.inquiry.revision.clone(),
                            });
                            sc = Some(s);
                        }
                        other => {
                            let s = sc.as_mut().ok_or_else(|| anyhow::anyhow!("not connected"))?;
                            run(s, other, &send, &cancel)?;
                        }
                    }
                    Ok(())
                })();
                if let Err(e) = res {
                    send(Event::Error(format!("{e:#}")));
                }
                send(Event::Idle);
            }
        })
        .expect("spawn scanner thread");
}

fn progress_cb<'a>(
    send: &'a dyn Fn(Event),
    cancel: &'a AtomicBool,
    base: f32,
    span: f32,
) -> impl FnMut(Progress) -> bool + 'a {
    labelled_progress(send, cancel, base, span, "")
}

/// Progress of one item of a job: `label` (e.g. "frame 2/5") follows its status lines.
fn labelled_progress<'a>(
    send: &'a dyn Fn(Event),
    cancel: &'a AtomicBool,
    base: f32,
    span: f32,
    label: &'a str,
) -> impl FnMut(Progress) -> bool + 'a {
    move |p| {
        match p {
            Progress::Status(s) if label.is_empty() => send(Event::Status(s.to_string())),
            Progress::Status(s) => send(Event::Status(format!("{s} ({label})"))),
            Progress::Lines { done, total } => send(Event::Progress(
                base + span * done as f32 / total.max(1) as f32,
            )),
        }
        !cancel.load(Ordering::SeqCst)
    }
}

/// Progress Window log line at the start of each exposure of an HDR bracket.
fn hdr_pass_logger<'a>(send: &'a dyn Fn(Event), step: f32, what: &'a str) -> impl FnMut(u32) + 'a {
    let mut last = 0;
    move |e| {
        if e != last {
            last = e;
            let ev = match e {
                1 => "metered exposure".to_string(),
                2 => format!("{:+.1} EV, focus and exposure locked", -step),
                _ => format!("{:+.1} EV, focus and exposure locked", step),
            };
            send(Event::Log(format!("{what}: exposure {e}/3 ({ev}).")));
        }
    }
}

/// Progress Window log lines with the light each exposure actually got.
fn log_hdr_ratios(send: &dyn Fn(Event), rep: &process::hdr::MergeReport, ev: &[f32]) {
    let mean = |f: &[f32; 3]| (f[0] + f[1] + f[2]) / 3.0;
    let got: Vec<String> = rep
        .factors
        .iter()
        .map(|f| format!("x{:.2}", mean(f)))
        .collect();
    let asked: Vec<String> = ev.iter().map(|e| format!("x{:.2}", e.exp2())).collect();
    send(Event::Log(format!(
        "HDR: light measured {} (asked {}), alignment {:?}.",
        got.join(" / "),
        asked.join(" / "),
        rep.shifts
    )));
    for (f, e) in rep.factors.iter().zip(ev) {
        let m = mean(f);
        if (m / e.exp2() - 1.0).abs() > 0.15 {
            send(Event::Log(format!(
                "HDR: the {e:+.1} EV exposure got x{m:.2} the light instead of x{:.2} (scanner limit?); the measured value is used.",
                e.exp2()
            )));
        }
    }
}

/// Scan a preview (one exposure, or the HDR bracket) and send it, with what it measured
/// when it is a preview of the whole frame (`whole`). `(k, n)`: the preview is the k-th
/// (from 0) of a job of `n`.
fn preview(
    s: &mut Scanner,
    p: ScanParams,
    hdr_ev: f32,
    whole: bool,
    (k, n): (usize, usize),
    send: &dyn Fn(Event),
    cancel: &AtomicBool,
) -> anyhow::Result<()> {
    let frame = p.frame;
    let n = n.max(1);
    let label = if n > 1 {
        format!("frame {}/{n}", k + 1)
    } else {
        String::new()
    };
    let (base, span) = (k as f32 / n as f32, 1.0 / n as f32);
    if hdr_ev > 0.0 {
        let mut pass_log = hdr_pass_logger(send, hdr_ev, "HDR preview");
        let scan = workflow::hdr_bracket(s, &p, hdr_ev, 1, &mut |e, _pass, pr| {
            pass_log(e);
            let label = if label.is_empty() {
                format!("exposure {e}/3")
            } else {
                format!("{label}, exposure {e}/3")
            };
            let go = labelled_progress(
                send,
                cancel,
                base + span * (e - 1) as f32 / 3.0,
                span / 3.0,
                &label,
            )(pr);
            go
        })?;
        log_hdr_ratios(send, &process::hdr::measure(&scan, p.hw_negative), &scan.ev);
        send(Event::Focus(s.focus_position));
        send(Event::Preview {
            frame,
            raw: scan.base().clone(),
            measured: whole.then(|| Measured::of(s, Some(&scan), &p)),
            bracket: Some(Box::new(scan)),
        });
    } else {
        let raw = workflow::scan_frame(
            s,
            &p,
            &mut labelled_progress(send, cancel, base, span, &label),
        )?;
        send(Event::Focus(s.focus_position));
        send(Event::Preview {
            frame,
            raw,
            bracket: None,
            measured: whole.then(|| Measured::of(s, None, &p)),
        });
    }
    Ok(())
}

/// Preview the frames of a job one after the other, each at preview resolution and with
/// its own settings. Stopping keeps the previews already sent.
pub fn preview_frames(
    s: &mut Scanner,
    job: &PreviewJob,
    send: &dyn Fn(Event),
    cancel: &AtomicBool,
) -> anyhow::Result<()> {
    let n = job.frames.len();
    for (k, fp) in job.frames.iter().enumerate() {
        if n > 1 {
            send(Event::Log(format!(
                "Preview of frame {} started ({}/{n}).",
                fp.frame,
                k + 1
            )));
        }
        let p = workflow::preview_params(&fp.params, s.caps.res_x_max);
        if let Err(e) = preview(s, p, fp.hdr_ev, true, (k, n), send, cancel) {
            if cancel.load(Ordering::SeqCst) {
                send(Event::Log(format!(
                    "Preview stopped: {k} of {n} frame(s) previewed."
                )));
                return Ok(());
            }
            return Err(e);
        }
    }
    Ok(())
}

fn run(s: &mut Scanner, cmd: Cmd, send: &dyn Fn(Event), cancel: &AtomicBool) -> anyhow::Result<()> {
    match cmd {
        Cmd::Eject => {
            send(Event::Status("ejecting".into()));
            s.eject()?;
            send(Event::Status("ejected".into()));
        }
        Cmd::Load => {
            send(Event::Status("loading".into()));
            s.load()?;
            s.refresh_capabilities()?;
            send(Event::Connected {
                desc: s.describe(),
                model: s.model,
                caps: s.caps.clone(),
                firmware: s.inquiry.revision.clone(),
            });
        }
        Cmd::Autofocus { params } => {
            send(Event::Status("focusing".into()));
            let g = s.geometry(&params)?;
            let pos = match params.focus {
                ocs_core::Focus::AutoAt(x, y) => {
                    s.autofocus_at(x, y + (params.frame - 1) * s.caps.frame_offset)?
                }
                _ => s.autofocus_at(g.x + g.real_width / 2, g.y + g.real_height / 2)?,
            };
            send(Event::Focus(pos));
        }
        Cmd::Preview(job) => preview_frames(s, &job, send, cancel)?,
        Cmd::PreviewArea { params, hdr_ev } => {
            preview(s, params, hdr_ev, false, (0, 1), send, cancel)?
        }
        Cmd::Thumbnails { jobs } => {
            let n = jobs.len().max(1);
            let span = 1.0 / n as f32;
            for (k, (f, p)) in jobs.into_iter().enumerate() {
                send(Event::Status(format!("thumbnail {}/{n}", k + 1)));
                let raw = workflow::scan_frame(
                    s,
                    &p,
                    &mut progress_cb(send, cancel, k as f32 * span, span),
                )?;
                send(Event::Thumb { frame: f, raw });
            }
        }
        Cmd::Detect { params, negative } => {
            send(Event::Status("detecting frames on the strip".into()));
            let n = s.caps.frames.max(1) as f32;
            let mut slot = 0.0f32;
            let layout = workflow::detect_strip(s, &params, negative, &mut |p| {
                if let Progress::Lines { done, total } = p {
                    if done == total {
                        slot += 1.0;
                    }
                    send(Event::Progress(
                        ((slot + done as f32 / total.max(1) as f32) / n).min(1.0),
                    ));
                }
                !cancel.load(Ordering::SeqCst)
            })?;
            send(Event::Strip {
                frames: layout.frames,
                overview: Box::new(layout.overview),
            });
        }
        Cmd::Scan(job) => scan_frames(s, &job, send, cancel)?,
        Cmd::Connect { .. } | Cmd::Poll => unreachable!(),
    }
    Ok(())
}

/// Scan the frames of a job one after the other, each with its own settings, and save
/// each one (raw DNGs, sidecar and export) as soon as it is scanned.
pub fn scan_frames(
    s: &mut Scanner,
    job: &ScanJob,
    send: &dyn Fn(Event),
    cancel: &AtomicBool,
) -> anyhow::Result<()> {
    let n = job.frames.len().max(1) as f32;
    for (k, fj) in job.frames.iter().enumerate() {
        let frame = fj.frame;
        let span = 1.0 / n / job.passes.max(1) as f32;
        send(Event::Status(format!("Performing Scan... (frame {frame})")));
        send(Event::Log(format!("Scan of frame {frame} started.")));
        let locked = fj.locked.map(|m| m.apply(&fj.params));
        if let Some(m) = &fj.locked {
            let e = m.exposure;
            send(Event::Log(format!(
                "Frame {frame}: exposure and focus from preview (r={:.0} g={:.0} b={:.0}, focus {}), no metering pass.",
                e.r * e.multiplier,
                e.g * e.multiplier,
                e.b * e.multiplier,
                m.focus
            )));
        }
        let params = locked.as_ref().unwrap_or(&fj.params);
        let res = (|| -> anyhow::Result<()> {
            let raw = if fj.hdr_ev > 0.0 {
                // three exposures, each with its passes
                let steps = 3.0 * job.passes.max(1) as f32;
                let span = 1.0 / n / steps;
                let mut pass_log = hdr_pass_logger(send, fj.hdr_ev, "HDR scan");
                workflow::hdr_bracket(s, params, fj.hdr_ev, job.passes, &mut |e, pass, p| {
                    pass_log(e);
                    if let Progress::Status("scanning") = p {
                        send(Event::Status(format!(
                            "Performing Scan... (frame {frame}, exposure {e}/3)"
                        )));
                    }
                    let i = (e - 1) as f32 * job.passes.max(1) as f32 + (pass - 1) as f32;
                    progress_cb(send, cancel, (k as f32 + i / steps) / n, span)(p)
                })?
            } else {
                RawScan::single(workflow::multi_pass(
                    s,
                    params,
                    job.passes,
                    &mut |pass, p| {
                        let base = (k as f32 + (pass - 1) as f32 / job.passes.max(1) as f32) / n;
                        progress_cb(send, cancel, base, span)(p)
                    },
                )?)
            };
            send(Event::Status(format!(
                "Processing Image... (frame {frame})"
            )));
            let settings = develop::effective(&fj.develop, false);
            let (img, rep) = process::process_scan(&raw, &settings);
            if let Some(h) = &rep.hdr {
                log_hdr_ratios(send, h, &raw.ev);
            }
            let save = &job.save;
            let p = save
                .paths
                .get(k)
                .cloned()
                .unwrap_or_else(|| PathBuf::from(format!("scan-{frame:02}.tif")));
            let stem = p
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| format!("scan-{frame:02}"));
            let out_dir = p.parent().map(|d| d.to_path_buf()).unwrap_or_default();
            if save.replace {
                let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("tif");
                match library::trash_frame(&out_dir, &save.raw_dir, &stem, &raw.ev, ext) {
                    Ok(f) if !f.is_empty() => send(Event::Log(format!(
                        "The earlier scan \"{stem}\" was moved to the Trash ({} files).",
                        f.len()
                    ))),
                    Ok(_) => {}
                    Err(e) => send(Event::Log(format!(
                        "Could not move the earlier scan \"{stem}\" to the Trash: {e}"
                    ))),
                }
            }
            let info = library::scan_info_of(s, params, &raw, job.passes);
            let (sidecar, mut doc) = library::save_scan(
                &save.raw_dir,
                &stem,
                &raw,
                &info,
                &fj.develop,
                &job.meta,
                Some(&img),
            )?;
            library::export(
                &mut doc,
                &sidecar,
                "",
                &img,
                &p,
                save.format,
                save.jpeg_quality,
                settings.keep_ir,
            )?;
            doc.save(&sidecar)?;
            send(Event::Log(format!(
                "The image was saved as \"{}\", its raw scan as \"{}\".",
                p.display(),
                sidecar.display()
            )));
            send(Event::Scanned {
                frame,
                path: Some(p),
                image: Box::new(img),
                raw: Box::new(raw),
                sidecar: Some(sidecar),
                doc: Some(Box::new(doc)),
                develop: Box::new(fj.develop.clone()),
                warnings: rep.warnings,
            });
            Ok(())
        })();
        match res {
            Ok(()) => send(Event::Log(format!("Scan of frame {frame} completed."))),
            Err(e) if job.stop_on_errors || cancel.load(Ordering::SeqCst) => return Err(e),
            Err(e) => {
                send(Event::Log(format!("Scan of frame {frame} failed: {e:#}")));
                send(Event::Error(format!("frame {frame}: {e:#}")));
            }
        }
    }
    send(Event::Status("Ready.".into()));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    use ocs_core::document::{Document, ScanInfo};
    use ocs_core::scanner::{AutoExposure, Exposure, Focus};
    use ocs_core::sim::{open_sim, SimConfig};

    /// One frame of a batch, scanned small and fast.
    fn frame_job(frame: u32, hdr_ev: f32, gain: f64, develop: Develop) -> FrameJob {
        let mut params = ScanParams {
            dpi: 290,
            frame,
            bits: 8,
            auto_exposure: AutoExposure::Off,
            focus: Focus::Keep,
            lines_per_read: 16,
            ..Default::default()
        };
        params.exposure.gain = [gain; 3];
        FrameJob {
            frame,
            params,
            hdr_ev,
            develop,
            locked: None,
        }
    }

    fn develop(midpoint: f32, shadows: f32) -> Develop {
        let mut d = Develop::default();
        d.proc.curve.points = vec![(0.0, 0.0), (0.5, midpoint), (1.0, 1.0)];
        d.proc.shadows_highlights.shadows.amount = shadows;
        d
    }

    #[test]
    fn each_frame_of_a_batch_is_scanned_and_saved_with_its_own_settings() {
        let dir = std::env::temp_dir().join(format!("ocs-gui-batch-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        let raw_dir = dir.join("raw");
        let mut s = Scanner::open(Box::new(open_sim(SimConfig::default()))).unwrap();
        let job = ScanJob {
            frames: vec![
                frame_job(1, 0.0, 1.0, develop(0.7, 0.3)),
                frame_job(3, 1.0, 1.5, develop(0.5, 0.6)),
                frame_job(5, 0.0, 2.0, develop(0.3, 0.0)),
            ],
            passes: 1,
            meta: Descriptive::default(),
            save: SaveSpec {
                paths: ["a", "b", "c"]
                    .iter()
                    .map(|n| dir.join(format!("{n}.tif")))
                    .collect(),
                raw_dir: raw_dir.clone(),
                format: Format::Tiff8,
                jpeg_quality: 90,
                replace: false,
            },
            stop_on_errors: true,
        };
        let events = RefCell::new(vec![]);
        let send = |e: Event| events.borrow_mut().push(e);
        scan_frames(&mut s, &job, &send, &AtomicBool::new(false)).unwrap();

        let scanned: Vec<u32> = events
            .borrow()
            .iter()
            .filter_map(|e| match e {
                Event::Scanned { frame, .. } => Some(*frame),
                _ => None,
            })
            .collect();
        assert_eq!(scanned, vec![1, 3, 5]);

        // (stem, curve midpoint, shadows amount, exposures, analog gain)
        let want = [
            ("a", 0.7, 0.3, 1, 1.0),
            ("b", 0.5, 0.6, 3, 1.5),
            ("c", 0.3, 0.0, 1, 2.0),
        ];
        for (stem, mid, shadows, n, gain) in want {
            let doc = Document::load(&library::sidecar_path(&raw_dir, stem)).unwrap();
            let p = &doc.develop.proc;
            assert_eq!(p.curve.points[1], (0.5, mid), "{stem}: curve");
            assert_eq!(
                p.shadows_highlights.shadows.amount, shadows,
                "{stem}: shadows"
            );
            assert_eq!(doc.exposures.len(), n, "{stem}: exposures in the sidecar");
            let dngs = std::fs::read_dir(&raw_dir)
                .unwrap()
                .filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|f| f.starts_with(stem) && f.ends_with(".dng"))
                .count();
            assert_eq!(dngs, n, "{stem}: raw DNGs");
            let metered = doc.exposures.iter().find(|x| x.ev == 0.0).unwrap();
            let info = library::scan_info(&raw_dir.join(&metered.file)).unwrap();
            assert_eq!(info.analog_gain, [gain; 3], "{stem}: analog gain");
            assert!(dir.join(format!("{stem}.tif")).exists(), "{stem}: export");
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A preview job of `frames`, with the settings a preview uses (focus kept: the
    /// simulator's film is flat).
    fn preview_job(frames: &[u32]) -> PreviewJob {
        PreviewJob {
            frames: frames
                .iter()
                .map(|&frame| FramePreview {
                    frame,
                    params: ScanParams {
                        frame,
                        auto_exposure: AutoExposure::Off,
                        focus: Focus::Keep,
                        lines_per_read: 16,
                        ..Default::default()
                    },
                    hdr_ev: 0.0,
                })
                .collect(),
        }
    }

    fn previewed(events: &[Event]) -> Vec<u32> {
        events
            .iter()
            .filter_map(|e| match e {
                Event::Preview { frame, .. } => Some(*frame),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_batch_preview_previews_each_frame_in_turn() {
        let mut s = Scanner::open(Box::new(open_sim(SimConfig::default()))).unwrap();
        let events = RefCell::new(vec![]);
        let send = |e: Event| events.borrow_mut().push(e);
        preview_frames(
            &mut s,
            &preview_job(&[2, 3, 4, 5, 6]),
            &send,
            &AtomicBool::new(false),
        )
        .unwrap();
        let events = events.into_inner();
        assert_eq!(previewed(&events), vec![2, 3, 4, 5, 6]);
        // at preview resolution
        for e in &events {
            if let Event::Preview { raw, .. } = e {
                assert_eq!(raw.res_x, 290);
            }
        }
        // the progress window counts the frames
        let status = |t: &str| {
            events
                .iter()
                .any(|e| matches!(e, Event::Status(s) if s.contains(t)))
        };
        assert!(status("frame 1/5") && status("frame 5/5"));
    }

    /// A preview job of `frames` that meters (scanner auto exposure with white balance)
    /// and focuses each frame, as Preferences > Preview may ask.
    fn metering_preview_job(frames: &[u32], hdr_ev: f32) -> PreviewJob {
        let mut job = preview_job(frames);
        for fp in &mut job.frames {
            fp.params.auto_exposure = AutoExposure::WhiteBalance;
            fp.params.focus = Focus::AutoCentre;
            fp.hdr_ev = hdr_ev;
        }
        job
    }

    /// The exposure and focus each preview of `events` reports, by frame.
    fn measured(events: &[Event]) -> Vec<(u32, Measured)> {
        events
            .iter()
            .filter_map(|e| match e {
                Event::Preview {
                    frame,
                    measured: Some(m),
                    ..
                } => Some((*frame, *m)),
                _ => None,
            })
            .collect()
    }

    fn preview_events(s: &mut Scanner, job: &PreviewJob) -> Vec<Event> {
        let events = RefCell::new(vec![]);
        let send = |e: Event| events.borrow_mut().push(e);
        preview_frames(s, job, &send, &AtomicBool::new(false)).unwrap();
        events.into_inner()
    }

    #[test]
    fn a_preview_reports_the_exposure_and_focus_it_measured() {
        let mut s = Scanner::open(Box::new(open_sim(SimConfig::default()))).unwrap();
        let ev = preview_events(&mut s, &metering_preview_job(&[2], 0.0));
        let m = measured(&ev);
        assert_eq!(m.len(), 1);
        let (frame, m) = m[0];
        assert_eq!(frame, 2);
        // the simulator's autofocus lands on 287
        assert_eq!(m.focus, 287);
        // the scanner's auto exposure, not the exposure the preview was asked for
        let asked = Exposure::default();
        assert!(m.exposure.r != asked.r && m.exposure.b != asked.b, "{m:?}");
        assert_eq!(
            m.exposure.gain, [1.0; 3],
            "measured without the analog gain"
        );
    }

    #[test]
    fn a_zoomed_preview_reports_nothing_to_lock() {
        let mut s = Scanner::open(Box::new(open_sim(SimConfig::default()))).unwrap();
        let params = ScanParams {
            frame: 2,
            dpi: 1450,
            area: Some(ocs_core::scanner::AreaMm {
                x0: 5.0,
                y0: 10.0,
                x1: 15.0,
                y1: 20.0,
            }),
            auto_exposure: AutoExposure::WhiteBalance,
            focus: Focus::AutoCentre,
            lines_per_read: 16,
            ..Default::default()
        };
        let events = RefCell::new(vec![]);
        let send = |e: Event| events.borrow_mut().push(e);
        run(
            &mut s,
            Cmd::PreviewArea {
                params,
                hdr_ev: 0.0,
            },
            &send,
            &AtomicBool::new(false),
        )
        .unwrap();
        let events = events.into_inner();
        assert_eq!(previewed(&events), vec![2], "the zoomed preview came in");
        // it measured a part of the frame only: the frame keeps the lock of its last
        // preview of the whole frame
        assert_eq!(measured(&events), vec![]);
    }

    #[test]
    fn an_hdr_preview_reports_the_metered_exposure_of_its_bracket() {
        let mut s = Scanner::open(Box::new(open_sim(SimConfig::default()))).unwrap();
        let single = measured(&preview_events(&mut s, &metering_preview_job(&[3], 0.0)))[0].1;
        let hdr = measured(&preview_events(&mut s, &metering_preview_job(&[3], 1.0)))[0].1;
        assert_eq!(hdr, single);
    }

    /// A frame of a scan job that meters and focuses at scan time unless `locked`.
    fn metering_frame_job(
        frame: u32,
        hdr_ev: f32,
        gain: f64,
        locked: Option<Measured>,
    ) -> FrameJob {
        let mut fj = frame_job(frame, hdr_ev, gain, Develop::default());
        fj.params.auto_exposure = AutoExposure::WhiteBalance;
        fj.params.focus = Focus::AutoCentre;
        fj.locked = locked;
        fj
    }

    /// Scan `frames` (saved under `dir`); the events, and how the metered exposure of
    /// each frame was scanned (from its DNG), by frame number.
    fn scan_events(
        s: &mut Scanner,
        frames: Vec<FrameJob>,
        dir: &std::path::Path,
    ) -> (Vec<Event>, Vec<(u32, ScanInfo)>) {
        std::fs::remove_dir_all(dir).ok();
        let raw_dir = dir.join("raw");
        let numbers: Vec<u32> = frames.iter().map(|f| f.frame).collect();
        let job = ScanJob {
            frames,
            passes: 1,
            meta: Descriptive::default(),
            save: SaveSpec {
                paths: numbers
                    .iter()
                    .map(|f| dir.join(format!("frame{f}.tif")))
                    .collect(),
                raw_dir: raw_dir.clone(),
                format: Format::Tiff8,
                jpeg_quality: 90,
                replace: false,
            },
            stop_on_errors: true,
        };
        let events = RefCell::new(vec![]);
        let send = |e: Event| events.borrow_mut().push(e);
        scan_frames(s, &job, &send, &AtomicBool::new(false)).unwrap();
        let infos = numbers
            .iter()
            .map(|&f| {
                let stem = format!("frame{f}");
                let doc = Document::load(&library::sidecar_path(&raw_dir, &stem)).unwrap();
                let metered = doc.exposures.iter().find(|x| x.ev == 0.0).unwrap();
                (f, library::scan_info(&raw_dir.join(&metered.file)).unwrap())
            })
            .collect();
        std::fs::remove_dir_all(dir).ok();
        (events.into_inner(), infos)
    }

    /// The status and log lines of the scan of `frame`, from its start to its end.
    fn lines_of_frame(events: &[Event], frame: u32) -> Vec<String> {
        let start = format!("Scan of frame {frame} started.");
        let mut on = false;
        let mut out = vec![];
        for e in events {
            let line = match e {
                Event::Status(l) | Event::Log(l) => l,
                _ => continue,
            };
            if line.starts_with("Scan of frame ") && line.ends_with(" started.") {
                on = *line == start;
            }
            if on {
                out.push(line.clone());
            }
        }
        out
    }

    fn metered_or_focused(lines: &[String]) -> bool {
        lines
            .iter()
            .any(|l| l.contains("measuring exposure") || l.contains("focusing"))
    }

    #[test]
    fn a_previewed_frame_is_scanned_with_the_exposure_and_focus_of_its_preview() {
        let dir = std::env::temp_dir().join(format!("ocs-gui-lock1-{}", std::process::id()));
        let mut s = Scanner::open(Box::new(open_sim(SimConfig::default()))).unwrap();
        let (_, m) = measured(&preview_events(&mut s, &metering_preview_job(&[2], 0.0)))[0];
        // something else moved the focus since
        s.set_focus(100).unwrap();

        let (events, infos) =
            scan_events(&mut s, vec![metering_frame_job(2, 0.0, 1.5, Some(m))], &dir);
        let lines = lines_of_frame(&events, 2);
        assert!(!metered_or_focused(&lines), "no metering pass: {lines:#?}");
        assert!(
            lines
                .iter()
                .any(|l| l.contains("exposure and focus from preview")),
            "{lines:#?}"
        );
        let info = &infos[0].1;
        let e = m.exposure;
        assert_eq!(info.exposure, [1.0, e.r as f32, e.g as f32, e.b as f32]);
        assert_eq!(info.analog_gain, [1.5; 3], "the analog gain applies on top");
        assert_eq!(info.focus_position, m.focus);
    }

    /// Slides, frame 6 left unexposed: the auto exposure of frame 6 differs from the
    /// others'.
    fn slides_with_a_blank_frame_6() -> Scanner {
        Scanner::open(Box::new(open_sim(SimConfig {
            film: ocs_core::sim::FilmKind::Slide,
            exposed_frames: 5,
            ..SimConfig::default()
        })))
        .unwrap()
    }

    fn exposure_of(info: &ScanInfo) -> [f32; 3] {
        [info.exposure[1], info.exposure[2], info.exposure[3]]
    }

    fn rgb(m: &Measured) -> [f32; 3] {
        [
            m.exposure.r as f32,
            m.exposure.g as f32,
            m.exposure.b as f32,
        ]
    }

    #[test]
    fn frames_previewed_with_different_exposures_are_each_scanned_with_their_own() {
        let dir = std::env::temp_dir().join(format!("ocs-gui-lock2-{}", std::process::id()));
        let mut s = slides_with_a_blank_frame_6();
        let m = measured(&preview_events(&mut s, &metering_preview_job(&[2, 6], 0.0)));
        let (two, six) = (m[0].1, m[1].1);
        assert_ne!(rgb(&two), rgb(&six), "the two frames measure differently");

        let (events, infos) = scan_events(
            &mut s,
            vec![
                metering_frame_job(2, 0.0, 1.0, Some(two)),
                metering_frame_job(6, 0.0, 1.0, Some(six)),
            ],
            &dir,
        );
        for f in [2, 6] {
            let lines = lines_of_frame(&events, f);
            assert!(!metered_or_focused(&lines), "frame {f}: {lines:#?}");
        }
        assert_eq!(exposure_of(&infos[0].1), rgb(&two));
        assert_eq!(exposure_of(&infos[1].1), rgb(&six));
    }

    #[test]
    fn a_frame_never_previewed_is_metered_and_focused_at_scan_time() {
        let dir = std::env::temp_dir().join(format!("ocs-gui-lock3-{}", std::process::id()));
        let mut s = slides_with_a_blank_frame_6();
        let (_, two) = measured(&preview_events(&mut s, &metering_preview_job(&[2], 0.0)))[0];
        // frame 6 measured as it would be at its preview
        let (_, six) = measured(&preview_events(&mut s, &metering_preview_job(&[6], 0.0)))[0];

        let (events, infos) = scan_events(
            &mut s,
            vec![
                metering_frame_job(2, 0.0, 1.0, Some(two)),
                metering_frame_job(6, 0.0, 1.0, None),
            ],
            &dir,
        );
        let lines = lines_of_frame(&events, 6);
        assert!(metered_or_focused(&lines), "frame 6 is metered: {lines:#?}");
        assert!(
            !lines.iter().any(|l| l.contains("from preview")),
            "{lines:#?}"
        );
        assert_eq!(
            exposure_of(&infos[1].1),
            rgb(&six),
            "its own exposure, not frame 2's"
        );
        assert_eq!(infos[1].1.auto_exposure, "WhiteBalance");
    }

    #[test]
    fn an_hdr_frame_brackets_around_the_exposure_of_its_preview() {
        let dir = std::env::temp_dir().join(format!("ocs-gui-lock4-{}", std::process::id()));
        let mut s = slides_with_a_blank_frame_6();
        let (_, three) = measured(&preview_events(&mut s, &metering_preview_job(&[3], 1.0)))[0];

        let (events, infos) = scan_events(
            &mut s,
            vec![metering_frame_job(3, 1.0, 1.0, Some(three))],
            &dir,
        );
        let lines = lines_of_frame(&events, 3);
        assert!(!metered_or_focused(&lines), "{lines:#?}");
        // the bracket's base is the preview's exposure (the others are at -1 / +1 EV)
        assert_eq!(exposure_of(&infos[0].1), rgb(&three));
        assert_eq!(infos[0].1.exposure[0], 1.0);
    }

    #[test]
    fn a_locked_frame_across_two_holder_slots_keeps_its_exposure_in_both_pieces() {
        let dir = std::env::temp_dir().join(format!("ocs-gui-lock5-{}", std::process::id()));
        let mut s = slides_with_a_blank_frame_6();
        let (_, two) = measured(&preview_events(&mut s, &metering_preview_job(&[2], 0.0)))[0];
        // the last auto exposure the scanner ran is frame 6's
        let (_, six) = measured(&preview_events(&mut s, &metering_preview_job(&[6], 0.0)))[0];
        assert_ne!(rgb(&two), rgb(&six));

        let mut fj = metering_frame_job(2, 0.0, 1.5, Some(two));
        fj.params.offset_mm = 2.0; // runs into slot 3
        let (_, infos) = scan_events(&mut s, vec![fj], &dir);
        assert_eq!(exposure_of(&infos[0].1), rgb(&two));
        assert_eq!(infos[0].1.analog_gain, [1.5; 3]);
    }

    #[test]
    fn a_frame_previewed_again_is_scanned_with_its_new_measure() {
        let dir = std::env::temp_dir().join(format!("ocs-gui-lock6-{}", std::process::id()));
        let mut s = slides_with_a_blank_frame_6();
        // first preview without auto exposure: the exposure asked for is locked
        let (_, before) = measured(&preview_events(&mut s, &preview_job(&[2])))[0];
        assert_eq!(
            rgb(&before),
            rgb(&Measured {
                exposure: Exposure::default(),
                focus: 0
            })
        );
        // auto exposure turned on: the re-preview measures again
        let (_, after) = measured(&preview_events(&mut s, &metering_preview_job(&[2], 0.0)))[0];
        assert_ne!(rgb(&after), rgb(&before));
        let (events, infos) = scan_events(
            &mut s,
            vec![metering_frame_job(2, 0.0, 1.0, Some(after))],
            &dir,
        );
        assert!(!metered_or_focused(&lines_of_frame(&events, 2)));
        assert_eq!(exposure_of(&infos[0].1), rgb(&after));
    }

    #[test]
    fn cancelling_a_batch_preview_keeps_the_finished_ones_and_the_scanner_ready() {
        let mut s = Scanner::open(Box::new(open_sim(SimConfig::default()))).unwrap();
        let cancel = AtomicBool::new(false);
        let events = RefCell::new(vec![]);
        // Stop pressed while the third frame is being read
        let send = |e: Event| {
            let mut ev = events.borrow_mut();
            if matches!(e, Event::Progress(_)) && previewed(&ev).len() == 2 {
                cancel.store(true, Ordering::SeqCst);
            }
            ev.push(e);
        };
        preview_frames(&mut s, &preview_job(&[1, 2, 3, 4, 5]), &send, &cancel).unwrap();
        let ev = events.into_inner();
        assert_eq!(previewed(&ev), vec![1, 2]);
        assert!(!ev.iter().any(|e| matches!(e, Event::Error(_))));

        // the scanner previews again at once
        cancel.store(false, Ordering::SeqCst);
        let events = RefCell::new(vec![]);
        let send = |e: Event| events.borrow_mut().push(e);
        preview_frames(&mut s, &preview_job(&[4]), &send, &cancel).unwrap();
        assert_eq!(previewed(&events.into_inner()), vec![4]);
    }
}
