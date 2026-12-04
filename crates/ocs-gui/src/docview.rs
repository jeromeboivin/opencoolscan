//! Edit states and live re-processing of image windows.
//!
//! The tool palette always edits the *active* window: the scan window, or an image
//! window that holds a raw scan. Each window keeps its own [`EditState`]; an image window
//! re-processes its raw (unprocessed, full resolution) scan in the background whenever
//! its settings change, first at a reduced size for immediate feedback, then at full
//! resolution, so that the 1:1 view shows exactly what will be saved.

use std::collections::BTreeMap;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;

use ocs_core::process::{self, DustMode, ProcessSettings};
use ocs_core::RawImage;

use crate::settings::{film_type, FilmKind, GuiSettings, ToolEnables};

/// Everything the tool palette and the film menus edit for one window.
#[derive(Debug, Clone, PartialEq)]
pub struct EditState {
    pub proc: ProcessSettings,
    pub enables: ToolEnables,
    pub film_kind: FilmKind,
    pub grayscale: bool,
    pub hw_negative: bool,
}

impl EditState {
    pub fn of(st: &GuiSettings) -> EditState {
        EditState {
            proc: st.proc.clone(),
            enables: st.enables,
            film_kind: st.film_kind,
            grayscale: st.grayscale,
            hw_negative: st.hw_negative,
        }
    }

    pub fn store(&self, st: &mut GuiSettings) {
        st.proc = self.proc.clone();
        st.enables = self.enables;
        st.film_kind = self.film_kind;
        st.grayscale = self.grayscale;
        st.hw_negative = self.hw_negative;
    }
}

/// Processing settings for an edit state, with the palettes' on/off switches applied.
/// `natural` = film rendering only (the "Natural" preview tab).
pub fn effective(e: &EditState, natural: bool) -> ProcessSettings {
    let base = &e.proc;
    let mut s = if natural {
        ProcessSettings {
            film: base.film,
            auto_levels: base.auto_levels,
            negative_clip: base.negative_clip,
            negative_white_clip: base.negative_white_clip,
            film_base: base.film_base,
            ..Default::default()
        }
    } else {
        base.clone()
    };
    s.film = film_type(e.film_kind, e.grayscale);
    s.hw_inverted = e.hw_negative;
    let en = e.enables;
    s.dust = if en.ice {
        if base.dust == DustMode::Off {
            DustMode::Normal
        } else {
            base.dust
        }
    } else {
        DustMode::Off
    };
    if !natural {
        if !en.post_processing {
            s.restore_colors = 0.0;
            s.grain = 0.0;
        }
        if !en.dee {
            s.shadows = 0.0;
            s.highlights = 0.0;
        }
        if !en.curves {
            s.curve = Default::default();
            s.channel_curves = Default::default();
        }
        if !en.color_balance {
            s.brightness = 0.0;
            s.contrast = 0.0;
            s.color_balance = [0.0; 3];
        }
        if !en.usm {
            s.sharpen = 0.0;
        }
        if !en.lch {
            s.lch = Default::default();
        }
    }
    if natural {
        s.rotate = base.rotate;
        s.flip = base.flip;
    }
    s
}

/// A rendering request for an image window.
pub struct Job {
    pub doc: u64,
    pub gen: u64,
    pub raw: Arc<RawImage>,
    pub settings: ProcessSettings,
}

/// A rendered image: `full` = full resolution (else the quick proxy).
pub struct Done {
    pub doc: u64,
    pub gen: u64,
    pub full: bool,
    pub img: RawImage,
}

/// Longest side of the quick proxy rendering.
const PROXY_SIDE: u32 = 1400;

/// Background renderer: keeps only the latest request per window, renders a proxy, then
/// the full resolution unless a newer request for that window arrived meanwhile.
pub fn spawn(rx: Receiver<Job>, tx: Sender<Done>, repaint: impl Fn() + Send + 'static) {
    std::thread::Builder::new()
        .name("render".into())
        .spawn(move || {
            let mut pending: BTreeMap<u64, Job> = BTreeMap::new();
            loop {
                if pending.is_empty() {
                    match rx.recv() {
                        Ok(j) => {
                            pending.insert(j.doc, j);
                        }
                        Err(_) => return,
                    }
                }
                while let Ok(j) = rx.try_recv() {
                    pending.insert(j.doc, j);
                }
                let Some(doc) = pending.keys().next().copied() else {
                    continue;
                };
                let job = pending.remove(&doc).unwrap();
                let f = job
                    .raw
                    .width
                    .max(job.raw.height)
                    .div_ceil(PROXY_SIDE)
                    .max(1);
                if f > 1 {
                    let small = job.raw.downsample(f);
                    let (img, _) = process::process(&small, &job.settings);
                    let _ = tx.send(Done {
                        doc,
                        gen: job.gen,
                        full: false,
                        img,
                    });
                    repaint();
                    // a newer request for this window: skip the full rendering
                    while let Ok(j) = rx.try_recv() {
                        pending.insert(j.doc, j);
                    }
                    if pending.contains_key(&doc) {
                        continue;
                    }
                }
                let t0 = std::time::Instant::now();
                let (img, _) = process::process(&job.raw, &job.settings);
                log::info!(
                    "image {doc}: {}x{} rendered in {:.2?}",
                    img.width,
                    img.height,
                    t0.elapsed()
                );
                let _ = tx.send(Done {
                    doc,
                    gen: job.gen,
                    full: true,
                    img,
                });
                repaint();
            }
        })
        .expect("spawn render thread");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effective_settings_follow_the_switches() {
        let mut st = GuiSettings::default();
        st.proc.sharpen = 1.0;
        st.proc.unscratch = 0.4;
        st.enables.usm = false;
        let e = EditState::of(&st);
        let s = effective(&e, false);
        assert_eq!(s.sharpen, 0.0, "unsharp mask switched off");
        assert_eq!(s.unscratch, 0.4, "scratch removal kept");
        let n = effective(&e, true);
        assert_eq!(n.unscratch, 0.0, "natural = film rendering only");
        // round trip through the settings
        let mut st2 = GuiSettings::default();
        e.store(&mut st2);
        assert_eq!(EditState::of(&st2), e);
    }

    #[test]
    fn renderer_answers_with_proxy_and_full_resolution() {
        let (tx, rx) = std::sync::mpsc::channel();
        let (dtx, drx) = std::sync::mpsc::channel();
        spawn(rx, dtx, || {});
        let mut raw = RawImage::new(3000, 200, 3, 2900, 2900, 14);
        raw.data.iter_mut().for_each(|v| *v = 30000);
        tx.send(Job {
            doc: 7,
            gen: 1,
            raw: Arc::new(raw),
            settings: ProcessSettings::default(),
        })
        .unwrap();
        let a = drx.recv().unwrap();
        let b = drx.recv().unwrap();
        assert!(!a.full && b.full && a.doc == 7 && b.gen == 1);
        assert_eq!(b.img.width, 3000);
        assert!(a.img.width <= PROXY_SIDE);
    }
}
