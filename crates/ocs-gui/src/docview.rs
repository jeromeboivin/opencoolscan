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

use ocs_core::process::{self, ProcessSettings, RawScan};
use ocs_core::RawImage;

use crate::settings::GuiSettings;

pub use ocs_core::develop::effective;
/// Everything the tool palette and the film menus edit for one window.
pub use ocs_core::develop::Develop as EditState;

/// The edit state of the scan window's settings.
pub fn edit_of(st: &GuiSettings) -> EditState {
    EditState {
        proc: st.proc.clone(),
        enables: st.enables,
        film_kind: st.film_kind,
        grayscale: st.grayscale,
    }
}

/// Put an edit state into the scan window's settings.
pub fn store_edit(e: &EditState, st: &mut GuiSettings) {
    st.proc = e.proc.clone();
    st.enables = e.enables;
    st.film_kind = e.film_kind;
    st.grayscale = e.grayscale;
}

/// A rendering request for an image window.
pub struct Job {
    pub doc: u64,
    /// The "before" image of the window's before/after comparison.
    pub before: bool,
    pub gen: u64,
    pub raw: Arc<RawScan>,
    pub settings: ProcessSettings,
}

/// A rendered image: `full` = full resolution (else the quick proxy).
pub struct Done {
    pub doc: u64,
    pub before: bool,
    pub gen: u64,
    pub full: bool,
    pub img: RawImage,
}

/// Longest side of the quick proxy rendering.
const PROXY_SIDE: u32 = 1400;

/// Prepared scans (exposures merged, dust removed, film measured) of the last window
/// rendered, at proxy and full size, for its image and its "before" image:
/// re-rendering after a palette change or a brush stroke only redoes what follows.
#[derive(Default)]
struct PrepCache {
    entries: Vec<(u64, usize, bool, process::Prepared)>,
}

impl PrepCache {
    fn get(&mut self, job: &Job, full: bool, f: u32) -> &process::Prepared {
        let key = process::PrepareKey::of(&job.settings);
        let ptr = Arc::as_ptr(&job.raw) as usize;
        // one window at a time: drop the others' data
        self.entries.retain(|e| e.0 == job.doc);
        let i = match self
            .entries
            .iter()
            .position(|e| e.1 == ptr && e.2 == full && e.3.key == key)
        {
            Some(i) => i,
            None => {
                self.entries.retain(|e| !(e.1 == ptr && e.2 == full));
                let prep = if full {
                    process::prepare(&job.raw, &job.settings)
                } else {
                    process::prepare(&job.raw.downsample(f), &job.settings)
                };
                self.entries.push((job.doc, ptr, full, prep));
                self.entries.len() - 1
            }
        };
        &self.entries[i].3
    }
}

/// Background renderer: keeps only the latest request per window, renders a proxy, then
/// the full resolution unless a newer request for that window arrived meanwhile.
pub fn spawn(rx: Receiver<Job>, tx: Sender<Done>, repaint: impl Fn() + Send + 'static) {
    std::thread::Builder::new()
        .name("render".into())
        .spawn(move || {
            let mut pending: BTreeMap<(u64, bool), Job> = BTreeMap::new();
            let mut cache = PrepCache::default();
            loop {
                if pending.is_empty() {
                    match rx.recv() {
                        Ok(j) => {
                            pending.insert((j.doc, j.before), j);
                        }
                        Err(_) => return,
                    }
                }
                while let Ok(j) = rx.try_recv() {
                    pending.insert((j.doc, j.before), j);
                }
                let Some(key) = pending.keys().next().copied() else {
                    continue;
                };
                let job = pending.remove(&key).unwrap();
                let (doc, before) = key;
                let f = job
                    .raw
                    .width()
                    .max(job.raw.height())
                    .div_ceil(PROXY_SIDE)
                    .max(1);
                if f > 1 {
                    // the proxy of the document, which is the final scan
                    let proxy = ProcessSettings {
                        final_res: Some(job.raw.base().res_x),
                        ..job.settings.clone()
                    };
                    let (img, _) = process::finish(cache.get(&job, false, f), &proxy);
                    let _ = tx.send(Done {
                        doc,
                        before,
                        gen: job.gen,
                        full: false,
                        img,
                    });
                    repaint();
                    // a newer request for this window: skip the full rendering
                    while let Ok(j) = rx.try_recv() {
                        pending.insert((j.doc, j.before), j);
                    }
                    if pending.contains_key(&key) {
                        continue;
                    }
                }
                let t0 = std::time::Instant::now();
                // a newer request for this window (the next brush stroke...) interrupts
                // the full-resolution rendering
                let newer = std::cell::RefCell::new(Vec::new());
                let cancel = || {
                    while let Ok(j) = rx.try_recv() {
                        newer.borrow_mut().push(j);
                    }
                    newer.borrow().iter().any(|j| (j.doc, j.before) == key)
                };
                let done =
                    process::finish_cancellable(cache.get(&job, true, 1), &job.settings, &cancel);
                for j in newer.into_inner() {
                    pending.insert((j.doc, j.before), j);
                }
                let Some((img, _)) = done else {
                    log::debug!("image {doc}: full rendering interrupted");
                    continue;
                };
                log::info!(
                    "image {doc}: {}x{} rendered in {:.2?}",
                    img.width,
                    img.height,
                    t0.elapsed()
                );
                let _ = tx.send(Done {
                    doc,
                    before,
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
        let e = edit_of(&st);
        let s = effective(&e, false);
        assert_eq!(s.sharpen, 0.0, "unsharp mask switched off");
        assert_eq!(s.unscratch, 0.4, "scratch removal kept");
        let n = effective(&e, true);
        assert_eq!(n.unscratch, 0.0, "natural = film rendering only");
        // round trip through the settings
        let mut st2 = GuiSettings::default();
        store_edit(&e, &mut st2);
        assert_eq!(edit_of(&st2), e);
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
            before: false,
            gen: 1,
            raw: Arc::new(RawScan::single(raw)),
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
