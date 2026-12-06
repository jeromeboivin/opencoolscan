//! The automatic re-preview queue: when a change makes a frame's preview and its locked
//! exposure and focus stale (film type, auto exposure mode, exposure, analog gain, frame
//! position), the frames concerned are previewed again in the background, the frame
//! shown first, so that their previews and locks stay right. Only frames that already
//! had a preview are concerned; HDR never is.
//!
//! The decisions only (which frames, in what order, when to start, restart, or let a
//! scan go), kept apart from the app and the scanner.

use std::time::{Duration, Instant};

use crate::settings::FrameSettings;
use crate::sync::Control;

/// How long the settings must stay put before the queue starts (a slider being dragged
/// changes them at every frame).
pub const DEBOUNCE_MS: u64 = 600;

/// Whether a change of `controls` makes the previews and locks of the frames it reaches
/// stale: film type, auto exposure mode, exposure, analog gain.
pub fn invalidates(controls: &[Control]) -> bool {
    controls.iter().any(|c| {
        matches!(
            c,
            Control::FilmKind
                | Control::AutoExposure
                | Control::Exposure
                | Control::AnalogMaster
                | Control::AnalogRed
                | Control::AnalogGreen
                | Control::AnalogBlue
        )
    })
}

/// The frames whose previews and locks a write of settings made stale: of `written`
/// (each frame with the controls that changed for it, as "Copy settings" reports them),
/// those whose changes [`invalidate`](invalidates) them.
pub fn stale(written: &[(u32, Vec<Control>)]) -> Vec<u32> {
    written
        .iter()
        .filter(|(_, controls)| invalidates(controls))
        .map(|&(f, _)| f)
        .collect()
}

/// The frames to preview again after a change of `shown` (the frame shown) that also
/// went to `others`: those of them with a preview (`previewed`), `shown` first.
pub fn affected(shown: u32, others: &[u32], previewed: impl Fn(u32) -> bool) -> Vec<u32> {
    let mut v = vec![];
    for f in std::iter::once(shown).chain(others.iter().copied()) {
        if previewed(f) && !v.contains(&f) {
            v.push(f);
        }
    }
    v
}

/// The frames to preview again after settings were loaded (Settings > Load, Import,
/// Reset) for the frame shown, `shown`, whose settings went from `before` to `after`:
/// loaded settings are the shown frame's alone, never synced to the selection, so only
/// `shown`, if it has a preview (`previewed`) and they change its film type, auto
/// exposure mode, exposure or analog gain.
pub fn loaded(
    shown: u32,
    before: &FrameSettings,
    after: &FrameSettings,
    previewed: impl Fn(u32) -> bool,
) -> Vec<u32> {
    if invalidates(&crate::sync::changed(before, after)) {
        affected(shown, &[], previewed)
    } else {
        vec![]
    }
}

/// What the app should do now.
#[derive(Debug, PartialEq)]
pub enum Poll<S> {
    /// Nothing for now.
    Wait,
    /// Send a preview job of these frames, in this order.
    Start(Vec<u32>),
    /// The queue is done: start the scan that waited for it.
    Scan(S),
}

/// The re-preview queue. `S`: what a scan pressed meanwhile needs to start.
#[derive(Debug)]
pub struct Queue<S> {
    /// Frames waiting for a re-preview, in order.
    pending: Vec<u32>,
    /// When the pending frames may start (the settings stayed put long enough).
    due: Option<Instant>,
    /// Frames of the re-preview job in the worker not previewed yet; `None`: no job.
    running: Option<Vec<u32>>,
    /// The running job was stopped by a change (it restarts), not by the user.
    restarting: bool,
    /// A scan waiting for the queue.
    scan: Option<S>,
}

impl<S> Default for Queue<S> {
    fn default() -> Self {
        Queue {
            pending: vec![],
            due: None,
            running: None,
            restarting: false,
            scan: None,
        }
    }
}

impl<S> Queue<S> {
    /// A change at `now` made the previews of `frames` (shown frame first) stale. They
    /// go first in the queue, which starts once the settings stay put for
    /// [`DEBOUNCE_MS`]. Returns true when the running re-preview job must be stopped: it
    /// restarts with the frames it had left.
    pub fn change(&mut self, frames: &[u32], now: Instant) -> bool {
        if frames.is_empty() {
            return false;
        }
        let left = self.running.as_deref().unwrap_or(&[]);
        let mut pending: Vec<u32> = frames.to_vec();
        for &f in self.pending.iter().chain(left) {
            if !pending.contains(&f) {
                pending.push(f);
            }
        }
        self.pending = pending;
        self.due = Some(now + Duration::from_millis(DEBOUNCE_MS));
        let stop = self.running.is_some() && !self.restarting;
        if self.running.is_some() {
            self.restarting = true;
        }
        stop
    }

    /// The user asked for previews of `frames` (Preview button and the like): they
    /// measure the settings as they are now, so they leave the queue.
    pub fn previewing(&mut self, frames: &[u32]) {
        self.pending.retain(|f| !frames.contains(f));
    }

    /// Scan pressed: with frames waiting for a re-preview, the scan `s` waits for them
    /// (`Ok`; [`Queue::poll`] gives it back when they are done), else it goes now (`Err`).
    pub fn wait_scan(&mut self, s: S) -> Result<(), S> {
        if self.active() {
            self.scan = Some(s);
            Ok(())
        } else {
            Err(s)
        }
    }

    /// A preview of `frame` came in (from the queue or not). Returns whether what it
    /// measured is fresh: false when a change made it stale after it was asked for (the
    /// frame waits for another preview).
    pub fn previewed(&mut self, frame: u32) -> bool {
        if let Some(r) = self.running.as_mut() {
            r.retain(|&f| f != frame);
        }
        !self.pending.contains(&frame)
    }

    /// The scanner finished the re-preview job (done, stopped or failed). Stopped by the
    /// user, or failed, the queue gives up, with the scan that waited for it.
    pub fn idle(&mut self) {
        let left = self.running.take().unwrap_or_default();
        if !left.is_empty() && !self.restarting {
            self.forget();
        }
        self.restarting = false;
    }

    /// Whether frames wait for a re-preview or are being previewed again.
    pub fn active(&self) -> bool {
        self.running.is_some() || !self.pending.is_empty()
    }

    /// The scan waiting for the queue, if any.
    pub fn waiting_scan(&self) -> Option<&S> {
        self.scan.as_ref()
    }

    /// Whether the re-preview job is in the scanner.
    pub fn running(&self) -> bool {
        self.running.is_some()
    }

    /// Drop everything: the queue, and the scan that waited for it.
    pub fn forget(&mut self) {
        *self = Queue::default();
    }

    /// What to do at `now`; `idle`: the scanner has nothing to do, `shown`: the frame
    /// shown in the preview area (previewed first).
    pub fn poll(&mut self, now: Instant, idle: bool, shown: u32) -> Poll<S> {
        if self.running.is_some() || !idle {
            return Poll::Wait;
        }
        if !self.pending.is_empty() {
            if self.due.is_some_and(|d| now < d) {
                return Poll::Wait;
            }
            self.due = None;
            let mut frames = std::mem::take(&mut self.pending);
            if let Some(k) = frames.iter().position(|&f| f == shown) {
                frames[..=k].rotate_right(1);
            }
            self.running = Some(frames.clone());
            return Poll::Start(frames);
        }
        match self.scan.take() {
            Some(s) => Poll::Scan(s),
            None => Poll::Wait,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    use crate::sync::Control;

    fn ms(t: Instant, ms: u64) -> Instant {
        t + Duration::from_millis(ms)
    }

    #[test]
    fn a_film_type_change_re_previews_the_previewed_selection_shown_frame_first() {
        assert!(invalidates(&[Control::FilmKind]));
        // frame 3 shown, 1, 2 and 4 synced, all four previewed
        let frames = affected(3, &[1, 2, 4], |_| true);
        assert_eq!(frames, vec![3, 1, 2, 4]);

        let t = Instant::now();
        let mut q = Queue::<()>::default();
        assert!(!q.change(&frames, t), "nothing to cancel");
        assert_eq!(q.poll(ms(t, 100), true, 0), Poll::Wait, "debounced");
        assert_eq!(
            q.poll(ms(t, DEBOUNCE_MS), true, 0),
            Poll::Start(vec![3, 1, 2, 4])
        );
        assert_eq!(
            q.poll(ms(t, DEBOUNCE_MS + 10), true, 0),
            Poll::Wait,
            "running"
        );
    }

    #[test]
    fn loaded_settings_re_preview_the_shown_frame_alone() {
        use crate::settings::GuiSettings;
        // frames 1 to 4 selected and previewed, frame 2 shown
        let st = GuiSettings::default();
        let before = FrameSettings::of(&st);
        let mut exposure = st.clone();
        exposure.analog_ev[0] = 0.5;
        exposure.proc.curve.points = vec![(0.0, 0.0), (0.5, 0.7), (1.0, 1.0)];
        assert_eq!(
            loaded(2, &before, &FrameSettings::of(&exposure), |_| true),
            vec![2]
        );
        // settings that keep its exposure keep its preview
        let mut curve = st.clone();
        curve.proc.curve.points = vec![(0.0, 0.0), (0.5, 0.7), (1.0, 1.0)];
        assert_eq!(
            loaded(2, &before, &FrameSettings::of(&curve), |_| true),
            Vec::<u32>::new()
        );
        // and a frame without a preview has none to make again
        assert_eq!(
            loaded(2, &before, &FrameSettings::of(&exposure), |f| f != 2),
            Vec::<u32>::new()
        );
    }

    #[test]
    fn two_quick_analog_gain_changes_start_the_queue_once() {
        assert!(invalidates(&[Control::AnalogMaster]));
        let t = Instant::now();
        let mut q = Queue::<()>::default();
        q.change(&[2, 1], t);
        q.change(&[2, 1], ms(t, 300));
        assert_eq!(
            q.poll(ms(t, DEBOUNCE_MS), true, 0),
            Poll::Wait,
            "the second one delays it"
        );
        assert_eq!(
            q.poll(ms(t, 300 + DEBOUNCE_MS), true, 0),
            Poll::Start(vec![2, 1])
        );
        q.previewed(2);
        q.previewed(1);
        q.idle();
        assert_eq!(q.poll(ms(t, 2000), true, 0), Poll::Wait, "not run twice");
        assert!(!q.active());
    }

    #[test]
    fn a_change_while_the_queue_runs_stops_it_and_starts_it_again() {
        let t = Instant::now();
        let mut q = Queue::<()>::default();
        q.change(&[3, 1, 2, 4], t);
        assert_eq!(
            q.poll(ms(t, DEBOUNCE_MS), true, 0),
            Poll::Start(vec![3, 1, 2, 4])
        );
        assert!(q.previewed(3));
        // the gain changes again, twice, while frame 1 is being previewed
        assert!(q.change(&[3, 1, 2, 4], ms(t, 1000)), "stop the job");
        assert!(!q.change(&[3, 1, 2, 4], ms(t, 1100)), "already stopping");
        // the stopped job's preview of frame 1 measured the old settings
        assert!(!q.previewed(1), "its lock is stale");
        q.idle();
        assert_eq!(q.poll(ms(t, 1200), true, 0), Poll::Wait);
        assert_eq!(
            q.poll(ms(t, 1100 + DEBOUNCE_MS), true, 0),
            Poll::Start(vec![3, 1, 2, 4])
        );
    }

    #[test]
    fn toggling_hdr_starts_nothing() {
        let mut st = crate::settings::GuiSettings::default();
        let before = FrameSettings::of(&st);
        st.hdr_ev = 2.0;
        let controls = crate::sync::changed(&before, &FrameSettings::of(&st));
        assert!(!invalidates(&controls));
        // nor does a palette change that leaves exposure alone
        st.proc.brightness = 0.3;
        let controls = crate::sync::changed(&before, &FrameSettings::of(&st));
        assert!(!controls.is_empty() && !invalidates(&controls));
    }

    #[test]
    fn copied_settings_make_stale_only_the_frames_whose_exposure_settings_changed() {
        let copied = vec![
            (2, vec![Control::MasterCurve, Control::FilmKind]),
            (3, vec![Control::MasterCurve]),
            (5, vec![Control::AnalogRed]),
            (6, vec![]),
        ];
        assert_eq!(stale(&copied), vec![2, 5]);
    }

    #[test]
    fn selected_frames_never_previewed_are_not_previewed() {
        // frames 1 to 4 selected, 2 shown; only 2 and 4 have a preview
        assert_eq!(affected(2, &[1, 3, 4], |f| f == 2 || f == 4), vec![2, 4]);
        // the frame shown without a preview: only the others
        assert_eq!(affected(1, &[2, 4], |f| f != 1), vec![2, 4]);
        let mut q = Queue::<()>::default();
        assert!(!q.change(&affected(1, &[3], |_| false), Instant::now()));
        assert!(!q.active());
    }

    #[test]
    fn a_scan_pressed_during_the_queue_starts_after_it() {
        let t = Instant::now();
        let mut q = Queue::<&str>::default();
        assert_eq!(q.wait_scan("scan"), Err("scan"), "no queue: scan now");
        q.change(&[2, 6], t);
        // pressed while the queue waits for the settings to stay put
        assert_eq!(q.wait_scan("scan"), Ok(()));
        assert_eq!(q.poll(ms(t, DEBOUNCE_MS), true, 0), Poll::Start(vec![2, 6]));
        assert_eq!(
            q.poll(ms(t, 1000), true, 0),
            Poll::Wait,
            "not during the previews"
        );
        assert!(q.previewed(2) && q.previewed(6), "fresh measures");
        q.idle();
        // the scan starts now: it reads the locks the previews just made
        assert_eq!(q.poll(ms(t, 2000), true, 0), Poll::Scan("scan"));
        assert_eq!(q.poll(ms(t, 2100), true, 0), Poll::Wait);
    }

    #[test]
    fn a_scan_waits_for_a_restarted_queue_too() {
        let t = Instant::now();
        let mut q = Queue::<&str>::default();
        q.change(&[2], t);
        assert_eq!(q.poll(ms(t, DEBOUNCE_MS), true, 0), Poll::Start(vec![2]));
        assert_eq!(q.wait_scan("scan"), Ok(()));
        assert!(q.change(&[2], ms(t, 700)));
        q.idle(); // stopped for the restart
        assert_eq!(q.poll(ms(t, 800), true, 0), Poll::Wait);
        assert_eq!(
            q.poll(ms(t, 700 + DEBOUNCE_MS), true, 0),
            Poll::Start(vec![2])
        );
        q.previewed(2);
        q.idle();
        assert_eq!(q.poll(ms(t, 3000), true, 0), Poll::Scan("scan"));
    }

    #[test]
    fn stop_drops_the_queue_and_the_scan_waiting_for_it() {
        let t = Instant::now();
        let mut q = Queue::<&str>::default();
        q.change(&[2, 6], t);
        assert_eq!(q.poll(ms(t, DEBOUNCE_MS), true, 0), Poll::Start(vec![2, 6]));
        q.wait_scan("scan").unwrap();
        q.previewed(2);
        q.idle(); // the user pressed Stop during frame 6
        assert!(!q.active());
        assert_eq!(q.poll(ms(t, 3000), true, 0), Poll::Wait);
    }

    #[test]
    fn a_preview_asked_for_by_hand_takes_its_frames_out_of_the_queue() {
        let t = Instant::now();
        let mut q = Queue::<()>::default();
        q.change(&[2, 6], t);
        q.previewing(&[6]); // Preview pressed on frame 6 before the queue started
        assert!(q.previewed(6), "its preview measures the new settings");
        assert_eq!(q.poll(ms(t, DEBOUNCE_MS), true, 0), Poll::Start(vec![2]));
    }

    #[test]
    fn the_queue_waits_for_the_scanner() {
        let t = Instant::now();
        let mut q = Queue::<()>::default();
        q.change(&[2], t);
        assert_eq!(
            q.poll(ms(t, DEBOUNCE_MS), false, 0),
            Poll::Wait,
            "a scan of the user's runs"
        );
        assert_eq!(
            q.poll(ms(t, DEBOUNCE_MS + 500), true, 0),
            Poll::Start(vec![2])
        );
    }

    #[test]
    fn the_frame_shown_goes_first_whatever_changed_last() {
        let t = Instant::now();
        let mut q = Queue::<()>::default();
        q.change(&[3, 1], t); // gain of frame 3, shown, synced to 1
        q.change(&[5], ms(t, 100)); // frame 5 nudged
        assert_eq!(
            q.poll(ms(t, 100 + DEBOUNCE_MS), true, 3),
            Poll::Start(vec![3, 5, 1])
        );
    }
}
