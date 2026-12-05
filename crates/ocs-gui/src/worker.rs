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
use ocs_core::scanner::{Progress, ScanParams, Scanner};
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
    /// Preview of `params.area` at `params.dpi` (zoomed preview).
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
    /// and focus. An exposure and focus measured earlier are used as they are with
    /// `AutoExposure::Off` and `Focus::Manual`.
    pub params: ScanParams,
    /// HDR: EV step of the exposure bracket (0 = a single exposure).
    pub hdr_ev: f32,
    /// The edit the new scan starts from (processed with it, stored in its sidecar).
    pub develop: Develop,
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

/// Scan a preview (one exposure, or the HDR bracket) and send it. `(k, n)`: the
/// preview is the k-th (from 0) of a job of `n`.
fn preview(
    s: &mut Scanner,
    p: ScanParams,
    hdr_ev: f32,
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
        if let Err(e) = preview(s, p, fp.hdr_ev, (k, n), send, cancel) {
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
        Cmd::PreviewArea { params, hdr_ev } => preview(s, params, hdr_ev, (0, 1), send, cancel)?,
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
        let (frame, params) = (fj.frame, &fj.params);
        let span = 1.0 / n / job.passes.max(1) as f32;
        send(Event::Status(format!("Performing Scan... (frame {frame})")));
        send(Event::Log(format!("Scan of frame {frame} started.")));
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

    use ocs_core::document::Document;
    use ocs_core::scanner::{AutoExposure, Focus};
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
