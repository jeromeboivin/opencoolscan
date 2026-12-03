//! Background thread owning the scanner. The UI talks to it with commands and
//! receives events, so the interface never blocks during long USB operations.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;

use ocs_core::output::{self, Format};
use ocs_core::process::{self, ProcessSettings};
use ocs_core::protocol::{Capabilities, Model};
use ocs_core::scanner::{Progress, ScanParams, Scanner};
use ocs_core::sim::SimConfig;
use ocs_core::{transport, workflow, RawImage};

pub enum Cmd {
    Connect {
        sim: Option<SimConfig>,
    },
    Eject,
    Load,
    Autofocus {
        params: ScanParams,
    },
    Preview {
        params: ScanParams,
    },
    /// Preview of `params.area` at `params.dpi` (zoomed preview).
    PreviewArea {
        params: ScanParams,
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
    pub settings: ProcessSettings,
    /// Where to save each frame (same order as `frames`); `None` = keep in memory only
    /// (the image opens in an image window, like Nikon Scan without "Save to disk").
    pub save: Option<SaveSpec>,
    /// Stop at the first frame that fails (batch scans).
    pub stop_on_errors: bool,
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
        raw: RawImage,
    },
    Thumb {
        frame: u32,
        raw: RawImage,
    },
    Strip {
        frames: Vec<workflow::DetectedFrame>,
        thumbs: Vec<RawImage>,
    },
    Scanned {
        frame: u32,
        path: Option<PathBuf>,
        image: Box<RawImage>,
        warnings: Vec<String>,
    },
    /// One line for the progress window's log.
    Log(String),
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
        Cmd::Preview { params } => {
            let frame = params.frame;
            let raw = workflow::preview(s, &params, &mut progress_cb(send, cancel, 0.0, 1.0))?;
            send(Event::Focus(s.focus_position));
            send(Event::Preview { frame, raw });
        }
        Cmd::PreviewArea { params } => {
            let frame = params.frame;
            let raw = workflow::scan_frame(s, &params, &mut progress_cb(send, cancel, 0.0, 1.0))?;
            send(Event::Focus(s.focus_position));
            send(Event::Preview { frame, raw });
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
            // thumbnails cut from the overview
            let k = layout.overview.res_y as f64 / 25.4;
            let thumbs = layout
                .frames
                .iter()
                .map(|f| {
                    let y0 = (f.y0_mm * k) as u32;
                    let y1 = ((f.y1_mm * k) as u32).min(layout.overview.height);
                    layout
                        .overview
                        .crop(0, y0, layout.overview.width, y1.saturating_sub(y0).max(1))
                })
                .collect();
            send(Event::Status(format!(
                "{} picture(s) found on the strip",
                layout.frames.len()
            )));
            send(Event::Strip {
                frames: layout.frames,
                thumbs,
            });
        }
        Cmd::Scan(job) => {
            let n = job.frames.len().max(1) as f32;
            for (k, (frame, params)) in job.frames.iter().enumerate() {
                let span = 1.0 / n / job.passes.max(1) as f32;
                send(Event::Status(format!("Performing Scan... (frame {frame})")));
                send(Event::Log(format!("Scan of frame {frame} started.")));
                let res = (|| -> anyhow::Result<()> {
                    let raw = workflow::multi_pass(s, params, job.passes, &mut |pass, p| {
                        let base = (k as f32 + (pass - 1) as f32 / job.passes.max(1) as f32) / n;
                        progress_cb(send, cancel, base, span)(p)
                    })?;
                    send(Event::Status(format!(
                        "Processing Image... (frame {frame})"
                    )));
                    let (img, rep) = process::process(&raw, &job.settings);
                    let mut path = None;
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
                            output::save(
                                &raw,
                                &p.with_file_name(format!("{stem}-raw.tif")),
                                Format::Tiff16,
                                95,
                            )?;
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
                    send(Event::Scanned {
                        frame: *frame,
                        path,
                        image: Box::new(img),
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
        Cmd::Connect { .. } => unreachable!(),
    }
    Ok(())
}
