//! Background thread owning the scanner. The UI talks to it with commands and
//! receives events, so the interface never blocks during long USB operations.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;

use ocs_core::output::{self, Format};
use ocs_core::process::{self, ProcessSettings, RawScan};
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
    /// `hdr_ev` > 0: also scan the HDR bracket (-ev, metered, +ev).
    Preview {
        params: ScanParams,
        hdr_ev: f32,
    },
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
    /// (frame, params) for each frame to scan.
    pub frames: Vec<(u32, ScanParams)>,
    pub passes: u32,
    /// HDR: EV step of the exposure bracket (0 = a single exposure).
    pub hdr_ev: f32,
    pub settings: ProcessSettings,
    /// Where to save each frame (same order as `frames`); `None` = keep in memory only
    /// (the image opens in an image window, like Nikon Scan without "Save to disk").
    pub save: Option<SaveSpec>,
    /// Stop at the first frame that fails (batch scans).
    pub stop_on_errors: bool,
    /// Folder of the session raw cache.
    pub raw_dir: PathBuf,
}

/// Every raw scan is also written to the session raw cache, unless it is saved next to
/// the output file.
pub fn raw_cache_name(save_path: Option<&std::path::Path>, frame: u32) -> String {
    match save_path
        .and_then(|p| p.file_stem())
        .and_then(|s| s.to_str())
    {
        Some(stem) => format!("{stem}-raw.tif"),
        None => {
            let t = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            format!("scan-{t}-frame{frame}-raw.tif")
        }
    }
}

pub struct SaveSpec {
    pub paths: Vec<PathBuf>,
    pub format: Format,
    pub jpeg_quality: u8,
    pub save_raw: bool,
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
        path: Option<PathBuf>,
        image: Box<RawImage>,
        /// The unprocessed scan (RGB + IR; every exposure of an HDR scan), kept to
        /// re-process without rescanning.
        raw: Box<RawScan>,
        raw_path: Option<PathBuf>,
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
    move |p| {
        match p {
            Progress::Status(s) => send(Event::Status(s.to_string())),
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

/// Scan a preview (one exposure, or the HDR bracket) and send it.
fn preview(
    s: &mut Scanner,
    p: ScanParams,
    hdr_ev: f32,
    send: &dyn Fn(Event),
    cancel: &AtomicBool,
) -> anyhow::Result<()> {
    let frame = p.frame;
    if hdr_ev > 0.0 {
        let mut pass_log = hdr_pass_logger(send, hdr_ev, "HDR preview");
        let scan = workflow::hdr_bracket(s, &p, hdr_ev, 1, &mut |e, _pass, pr| {
            pass_log(e);
            if let Progress::Status("scanning") = pr {
                send(Event::Status(format!(
                    "Acquiring preview... (exposure {e}/3)"
                )));
            }
            progress_cb(send, cancel, (e - 1) as f32 / 3.0, 1.0 / 3.0)(pr)
        })?;
        log_hdr_ratios(send, &process::hdr::measure(&scan, p.hw_negative), &scan.ev);
        send(Event::Focus(s.focus_position));
        send(Event::Preview {
            frame,
            raw: scan.base().clone(),
            bracket: Some(Box::new(scan)),
        });
    } else {
        let raw = workflow::scan_frame(s, &p, &mut progress_cb(send, cancel, 0.0, 1.0))?;
        send(Event::Focus(s.focus_position));
        send(Event::Preview {
            frame,
            raw,
            bracket: None,
        });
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
        Cmd::Preview { params, hdr_ev } => {
            let p = workflow::preview_params(&params, s.caps.res_x_max);
            preview(s, p, hdr_ev, send, cancel)?;
        }
        Cmd::PreviewArea { params, hdr_ev } => preview(s, params, hdr_ev, send, cancel)?,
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
        Cmd::Scan(job) => {
            let n = job.frames.len().max(1) as f32;
            for (k, (frame, params)) in job.frames.iter().enumerate() {
                let span = 1.0 / n / job.passes.max(1) as f32;
                send(Event::Status(format!("Performing Scan... (frame {frame})")));
                send(Event::Log(format!("Scan of frame {frame} started.")));
                let res = (|| -> anyhow::Result<()> {
                    let raw = if job.hdr_ev > 0.0 {
                        // three exposures, each with its passes
                        let steps = 3.0 * job.passes.max(1) as f32;
                        let span = 1.0 / n / steps;
                        let mut pass_log = hdr_pass_logger(send, job.hdr_ev, "HDR scan");
                        workflow::hdr_bracket(
                            s,
                            params,
                            job.hdr_ev,
                            job.passes,
                            &mut |e, pass, p| {
                                pass_log(e);
                                if let Progress::Status("scanning") = p {
                                    send(Event::Status(format!(
                                        "Performing Scan... (frame {frame}, exposure {e}/3)"
                                    )));
                                }
                                let i =
                                    (e - 1) as f32 * job.passes.max(1) as f32 + (pass - 1) as f32;
                                progress_cb(send, cancel, (k as f32 + i / steps) / n, span)(p)
                            },
                        )?
                    } else {
                        RawScan::single(workflow::multi_pass(
                            s,
                            params,
                            job.passes,
                            &mut |pass, p| {
                                let base =
                                    (k as f32 + (pass - 1) as f32 / job.passes.max(1) as f32) / n;
                                progress_cb(send, cancel, base, span)(p)
                            },
                        )?)
                    };
                    send(Event::Status(format!(
                        "Processing Image... (frame {frame})"
                    )));
                    let (img, rep) = process::process_scan(&raw, &job.settings);
                    if let Some(h) = &rep.hdr {
                        log_hdr_ratios(send, h, &raw.ev);
                    }
                    let mut path = None;
                    let mut raw_path = None;
                    if let Some(save) = &job.save {
                        let p = save
                            .paths
                            .get(k)
                            .cloned()
                            .unwrap_or_else(|| PathBuf::from(format!("scan-{frame:02}.tif")));
                        if let Some(dir) = p.parent() {
                            std::fs::create_dir_all(dir)?;
                        }
                        if save.save_raw {
                            let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("scan");
                            let rp = p.with_file_name(format!("{stem}-raw.tif"));
                            output::save_scan(&raw, &rp)?;
                            raw_path = Some(rp);
                        }
                        output::save(&img, &p, save.format, save.jpeg_quality)?;
                        send(Event::Log(format!(
                            "The image was saved as \"{}\".",
                            p.display()
                        )));
                        path = Some(p);
                    } else {
                        send(Event::Log("The image was not saved to a file.".into()));
                    }
                    // always keep the unprocessed scan, to re-process it without rescanning
                    if raw_path.is_none() {
                        let rp = job.raw_dir.join(raw_cache_name(path.as_deref(), *frame));
                        let saved = std::fs::create_dir_all(&job.raw_dir)
                            .map_err(anyhow::Error::from)
                            .and_then(|_| Ok(output::save_scan(&raw, &rp)?));
                        match saved {
                            Ok(_) => {
                                send(Event::Log(format!(
                                    "Raw scan kept as \"{}\".",
                                    rp.display()
                                )));
                                raw_path = Some(rp);
                            }
                            Err(e) => {
                                send(Event::Log(format!("Could not keep the raw scan: {e:#}")))
                            }
                        }
                    }
                    send(Event::Scanned {
                        frame: *frame,
                        path,
                        image: Box::new(img),
                        raw: Box::new(raw),
                        raw_path,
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
        }
        Cmd::Connect { .. } | Cmd::Poll => unreachable!(),
    }
    Ok(())
}
