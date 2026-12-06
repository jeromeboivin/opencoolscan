//! What the scan window keeps for each frame of the film in the holder.
//!
//! A frame gets its own copy of the settings when it is first previewed: the palette
//! as it is when Preview is clicked. From then on the frame shown in the preview area
//! is edited in the palette itself (the scan window's settings), and the others keep
//! their copies; showing another frame swaps them. Frames never previewed have no
//! settings of their own and are scanned with the palette. Kept in memory only, for
//! the film in the holder.
//!
//! With several frames selected, a change in the palette is also written to the other
//! selected frames, that control only (auto-sync, see [`crate::sync`]); "Copy settings
//! to selected frames" writes them every control. HDR (its step and its fusion strength)
//! is never written to another frame.
//!
//! HDR is chosen frame by frame: frames start with it off (in a preview of several
//! frames, all but the one shown, which keeps the palette's), and a frame never previewed
//! is scanned without it, unless it was left with HDR on: it then keeps its HDR alone
//! (step and fusion strength), still uses the palette as it is at scan time for the
//! rest, gets its HDR back in the palette when it is shown again, and keeps it when it
//! is first previewed.
//!
//! Each preview of the whole frame locks the exposure and focus it measured to its frame:
//! the frame's scan reuses them, so that it matches the preview. A zoomed preview locks
//! nothing. The lock is not a setting: it never goes to another frame.

use std::collections::BTreeMap;

use crate::settings::{FrameSettings, GuiSettings};
use crate::sync::{self, Control};
use crate::worker::Measured;

/// A frame's HDR: the step of its exposure bracket (0 = a single exposure) and the
/// strength of its fusion.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hdr {
    pub ev: f32,
    pub fusion: f32,
}

impl Hdr {
    fn of_palette(st: &GuiSettings) -> Hdr {
        Hdr {
            ev: st.hdr_ev,
            fusion: st.proc.hdr_fusion,
        }
    }

    fn store(self, fs: &mut FrameSettings) {
        fs.hdr_ev = self.ev;
        fs.edit.proc.hdr_fusion = self.fusion;
    }

    fn store_in_palette(self, st: &mut GuiSettings) {
        st.hdr_ev = self.ev;
        st.proc.hdr_fusion = self.fusion;
    }
}

/// What a frame has of its own.
#[derive(Debug, Clone, PartialEq)]
enum Own {
    /// Its settings, from its first preview on (stale while the frame is shown: the
    /// palette has them).
    Settings(Box<FrameSettings>),
    /// A frame never previewed, left with HDR on: its HDR only (stale while it is
    /// shown); the rest is the palette's at scan time.
    Hdr(Hdr),
}

/// What is kept for one frame.
#[derive(Debug, Clone, PartialEq)]
pub struct FrameState {
    own: Own,
    /// The exposure and focus measured at its last preview, reused for its scan.
    pub locked: Option<Measured>,
}

impl FrameState {
    /// The state a frame starts with when it is first previewed: the palette's settings.
    fn new(palette: &GuiSettings) -> FrameState {
        FrameState {
            own: Own::Settings(Box::new(FrameSettings::of(palette))),
            locked: None,
        }
    }

    /// The state a frame without settings of its own takes from another frame's
    /// settings `fs` when they are synced or copied to it, or when it is previewed while
    /// another is shown: all of them but what that frame chose for itself alone, HDR
    /// (`hdr`, its own if it chose one, else off).
    fn adopting(fs: &FrameSettings, hdr: Option<Hdr>) -> FrameState {
        FrameState {
            own: Own::Settings(Box::new(adopted(fs, hdr))),
            locked: None,
        }
    }

    /// Its settings, if it has its own.
    fn settings(&self) -> Option<&FrameSettings> {
        match &self.own {
            Own::Settings(s) => Some(s.as_ref()),
            Own::Hdr(_) => None,
        }
    }

    /// Its HDR, if it chose one without settings of its own.
    fn hdr_only(&self) -> Option<Hdr> {
        match self.own {
            Own::Hdr(h) => Some(h),
            Own::Settings(_) => None,
        }
    }
}

/// The settings `fs` of another frame, with HDR `hdr` (off when `None`).
fn adopted(fs: &FrameSettings, hdr: Option<Hdr>) -> FrameSettings {
    let mut settings = FrameSettings {
        hdr_ev: 0.0,
        ..fs.clone()
    };
    if let Some(h) = hdr {
        h.store(&mut settings);
    }
    settings
}

/// What an auto-sync wrote: the controls that changed and the frames that received them.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Synced {
    pub controls: Vec<Control>,
    pub frames: Vec<u32>,
}

/// The state of each frame that has one, by frame number.
#[derive(Debug, Default)]
pub struct FrameStates {
    frames: BTreeMap<u32, FrameState>,
    /// Rotation and flip frames without settings of their own start with, once the
    /// picture of one of them was turned (until then they all follow the palette).
    /// A picture's orientation is its own: turning the frame shown must not turn the
    /// frames that merely follow the palette.
    default_orient: Option<Orient>,
    /// The orientation of frames without settings of their own that left the preview
    /// area turned another way than `default_orient`.
    orient: BTreeMap<u32, Orient>,
}

/// Rotation (quarter turns) and flip of a picture.
type Orient = (u8, bool);

fn orient_of(st: &GuiSettings) -> Orient {
    (st.proc.rotate, st.proc.flip)
}

impl FrameStates {
    /// `frames` are about to be previewed: those without settings of their own take a
    /// copy of the palette `st` (the settings of `shown`, the frame shown), with HDR off
    /// but for `shown` itself, whose HDR is the palette's, and for a frame that chose its
    /// HDR before, which keeps it.
    pub fn previewing(&mut self, frames: &[u32], shown: u32, st: &GuiSettings) {
        let palette = FrameSettings::of(st);
        for &f in frames {
            let hdr = match self.frames.get(&f) {
                Some(s) => match s.hdr_only() {
                    Some(h) => Some(h),
                    None => continue,
                },
                None => None,
            };
            let state = if f == shown {
                FrameState::new(st)
            } else {
                FrameState::adopting(&self.oriented(f, &palette), hdr)
            };
            self.frames.insert(f, state);
            self.orient.remove(&f);
        }
    }

    /// The preview area goes from frame `from` to frame `to`: `from` keeps the palette's
    /// settings if it has its own, or its HDR alone if HDR was turned on for it (HDR is
    /// chosen frame by frame); the palette shows `to`'s if it has its own, else it stays
    /// as it is but for HDR, `to`'s own or off.
    pub fn show(&mut self, from: u32, to: u32, st: &mut GuiSettings) {
        if from == to {
            return;
        }
        // a frame without settings of its own keeps the orientation it was left with
        if self.default_orient.is_some() && self.own_settings(from, to).is_none() {
            self.orient.insert(from, orient_of(st));
        }
        match self.frames.get_mut(&from) {
            Some(FrameState {
                own: Own::Settings(s),
                ..
            }) => **s = FrameSettings::of(st),
            _ if st.hdr_ev > 0.0 => {
                let locked = self.locked(from);
                self.frames.insert(
                    from,
                    FrameState {
                        own: Own::Hdr(Hdr::of_palette(st)),
                        locked,
                    },
                );
            }
            _ => {
                self.frames.remove(&from);
            }
        }
        match self.frames.get(&to).map(|s| &s.own) {
            Some(Own::Settings(s)) => s.store(st),
            Some(Own::Hdr(h)) => h.store_in_palette(st),
            None => st.hdr_ev = 0.0,
        }
        if !matches!(self.frames.get(&to).map(|s| &s.own), Some(Own::Settings(_))) {
            if let Some((rotate, flip)) = self.orientation(to) {
                st.proc.rotate = rotate;
                st.proc.flip = flip;
            }
        }
    }

    /// The picture of the frame shown is about to be turned or flipped: from now on the
    /// frames without settings of their own keep the orientation they have now.
    pub fn pin_orientation(&mut self, st: &GuiSettings) {
        self.default_orient.get_or_insert_with(|| orient_of(st));
    }

    /// The orientation of `frame` if it differs from the palette's, because it has no
    /// settings of its own and another frame was turned (`None`: it follows the palette).
    fn orientation(&self, frame: u32) -> Option<Orient> {
        self.orient.get(&frame).copied().or(self.default_orient)
    }

    /// `fs` (the palette's settings) as `frame`, which has none of its own, sees them.
    fn oriented(&self, frame: u32, fs: &FrameSettings) -> FrameSettings {
        let mut fs = fs.clone();
        if let Some((rotate, flip)) = self.orientation(frame) {
            fs.edit.proc.rotate = rotate;
            fs.edit.proc.flip = flip;
        }
        fs
    }

    /// The rotation and flip `frame` is previewed and scanned with when it is not the
    /// frame shown and has no settings of its own, `None` if they are the palette's.
    pub fn own_orientation(&self, frame: u32, shown: u32) -> Option<(u8, bool)> {
        if frame == shown || self.own_settings(frame, shown).is_some() {
            return None;
        }
        self.orientation(frame)
    }

    /// The settings `frame` is previewed or scanned with, `shown` being the frame in
    /// the preview area and `st` the palette: its own, else the palette's (with its own
    /// HDR, or HDR off, for a frame other than `shown`).
    pub fn settings_for(&self, frame: u32, shown: u32, st: &GuiSettings) -> FrameSettings {
        match self.own_settings(frame, shown) {
            Some(s) => s.clone(),
            None if frame == shown => FrameSettings::of(st),
            None => adopted(
                &self.oriented(frame, &FrameSettings::of(st)),
                self.frames.get(&frame).and_then(FrameState::hdr_only),
            ),
        }
    }

    /// `frame`'s own settings when they are not in the palette (`shown` is the frame
    /// shown in the preview area).
    pub fn own_settings(&self, frame: u32, shown: u32) -> Option<&FrameSettings> {
        self.frames
            .get(&frame)
            .filter(|_| frame != shown)
            .and_then(FrameState::settings)
    }

    /// Auto-sync: the palette (the shown frame `shown`) went from `before` to `after`;
    /// each of `frames` but `shown` receives the controls that changed, and only them.
    pub fn sync(
        &mut self,
        frames: &[u32],
        shown: u32,
        before: &FrameSettings,
        after: &FrameSettings,
    ) -> Synced {
        let controls = sync::changed(before, after);
        if controls.is_empty() {
            return Synced::default();
        }
        let frames = self
            .write(frames, shown, &controls, after, before)
            .into_iter()
            .map(|(f, _)| f)
            .collect();
        Synced { controls, frames }
    }

    /// "Copy settings to selected frames": each of `frames` but `shown` takes the
    /// palette's settings `st` (the shown frame's), all its controls (not its HDR).
    /// Returns the frames that received them, each with the controls that changed for
    /// it (none for a frame that had no settings of its own: it already used these).
    pub fn copy_settings(
        &mut self,
        frames: &[u32],
        shown: u32,
        st: &GuiSettings,
    ) -> Vec<(u32, Vec<Control>)> {
        let from = FrameSettings::of(st);
        self.write(frames, shown, Control::ALL, &from, &from)
    }

    /// Write `controls` from `from` to each of `frames` but `shown`; a frame without
    /// settings of its own first takes `base`'s (and keeps its HDR, if it chose one).
    /// Returns the frames written, each with the controls that changed for it.
    fn write(
        &mut self,
        frames: &[u32],
        shown: u32,
        controls: &[Control],
        from: &FrameSettings,
        base: &FrameSettings,
    ) -> Vec<(u32, Vec<Control>)> {
        let mut written = vec![];
        for &f in frames.iter().filter(|&&f| f != shown) {
            let base = self.oriented(f, base);
            self.orient.remove(&f);
            let state = self
                .frames
                .entry(f)
                .or_insert_with(|| FrameState::adopting(&base, None));
            if let Some(h) = state.hdr_only() {
                *state = FrameState {
                    locked: state.locked,
                    ..FrameState::adopting(&base, Some(h))
                };
            }
            let Own::Settings(s) = &mut state.own else {
                unreachable!("a frame written has settings of its own");
            };
            let before = s.clone();
            sync::apply(controls, from, s);
            written.push((f, sync::changed(&before, s)));
        }
        written
    }

    /// `frame`'s HDR step (0 = a single exposure), `shown` being the frame in the
    /// preview area and `st` the palette.
    pub fn hdr(&self, frame: u32, shown: u32, st: &GuiSettings) -> f32 {
        if frame == shown {
            return st.hdr_ev;
        }
        match self.frames.get(&frame).map(|s| &s.own) {
            Some(Own::Settings(s)) => s.hdr_ev,
            Some(Own::Hdr(h)) => h.ev,
            None => 0.0, // a frame never previewed is scanned without HDR
        }
    }

    /// `frame`'s preview measured `m`: its scan will use it. Not kept for a frame
    /// without a state (its preview was for a film that has gone since).
    pub fn lock(&mut self, frame: u32, m: Measured) {
        if let Some(s) = self.frames.get_mut(&frame) {
            s.locked = Some(m);
        }
    }

    /// The exposure and focus `frame` is scanned with, if its preview measured them.
    pub fn locked(&self, frame: u32) -> Option<Measured> {
        self.frames.get(&frame).and_then(|s| s.locked)
    }

    /// `frame`'s exposure and focus are no longer valid: it is metered and focused again
    /// at its next preview or scan. Its settings stay.
    pub fn unlock(&mut self, frame: u32) {
        if let Some(s) = self.frames.get_mut(&frame) {
            s.locked = None;
        }
    }

    /// The film changed (or its frames did): every frame's state goes.
    pub fn forget_film(&mut self) {
        self.frames.clear();
        self.orient.clear();
        self.default_orient = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::GuiSettings;
    use crate::worker::Measured;

    fn with_curve(st: &mut GuiSettings, mid: f32) {
        st.proc.curve.points = vec![(0.0, 0.0), (0.5, mid), (1.0, 1.0)];
    }

    fn mid(fs: &crate::settings::FrameSettings) -> f32 {
        fs.edit.proc.curve.points[1].1
    }

    #[test]
    fn turning_the_frame_shown_leaves_the_others_as_they_were() {
        let mut st = GuiSettings::default();
        st.proc.rotate = 3;
        let mut frames = FrameStates::default();
        // frame 1 turned to portrait
        frames.pin_orientation(&st);
        st.proc.rotate = 0;
        // the others, never previewed, keep the landscape orientation
        assert_eq!(frames.settings_for(2, 1, &st).edit.proc.rotate, 3);
        assert_eq!(frames.own_orientation(2, 1), Some((3, false)));
        // showing frame 2 puts its orientation in the palette, frame 1 keeps its own
        frames.show(1, 2, &mut st);
        assert_eq!(st.proc.rotate, 3);
        assert_eq!(frames.settings_for(1, 2, &st).edit.proc.rotate, 0);
        // back to frame 1, then previewing frame 3 with frame 1 shown
        frames.show(2, 1, &mut st);
        assert_eq!(st.proc.rotate, 0);
        frames.previewing(&[3], 1, &st);
        assert_eq!(frames.settings_for(3, 1, &st).edit.proc.rotate, 3);
    }

    #[test]
    fn each_frame_keeps_its_own_curve_when_switching() {
        let mut st = GuiSettings::default();
        with_curve(&mut st, 0.5);
        let mut frames = FrameStates::default();
        // frames 2 and 5 previewed while frame 2 is shown
        frames.previewing(&[2, 5], 2, &st);
        with_curve(&mut st, 0.7); // frame 2's curve
        frames.show(2, 5, &mut st);
        assert_eq!(
            st.proc.curve.points[1].1, 0.5,
            "frame 5 starts from the snapshot"
        );
        with_curve(&mut st, 0.3); // frame 5's curve
        frames.show(5, 2, &mut st);
        assert_eq!(st.proc.curve.points[1].1, 0.7);
        frames.show(2, 5, &mut st);
        assert_eq!(st.proc.curve.points[1].1, 0.3);
        // and each frame is scanned with its own, the shown one with the palette
        assert_eq!(mid(&frames.settings_for(2, 5, &st)), 0.7);
        assert_eq!(mid(&frames.settings_for(5, 5, &st)), 0.3);
    }

    #[test]
    fn a_frame_without_settings_of_its_own_leaves_the_palette_as_it_is() {
        let mut st = GuiSettings::default();
        let mut frames = FrameStates::default();
        frames.previewing(&[2], 2, &st);
        with_curve(&mut st, 0.7);
        frames.show(2, 4, &mut st);
        assert_eq!(st.proc.curve.points[1].1, 0.7);
        // frame 2 kept what it had when it was left
        assert_eq!(mid(&frames.settings_for(2, 4, &st)), 0.7);
    }

    #[test]
    fn a_batch_preview_gives_every_new_frame_the_palette_as_it_is() {
        let mut st = GuiSettings::default();
        let mut frames = FrameStates::default();
        frames.previewing(&[1], 1, &st); // frame 1 shown, curve 0.5 below
        with_curve(&mut st, 0.6);
        frames.show(1, 3, &mut st); // frame 3: no settings yet, the palette stays
        with_curve(&mut st, 0.8);
        frames.previewing(&[1, 3, 4, 6], 3, &st);
        assert_eq!(mid(&frames.settings_for(4, 3, &st)), 0.8);
        assert_eq!(mid(&frames.settings_for(6, 3, &st)), 0.8);
        // a frame that already had its own keeps it
        assert_eq!(mid(&frames.settings_for(1, 3, &st)), 0.6);
        // later edits change the shown frame only
        with_curve(&mut st, 0.2);
        frames.show(3, 4, &mut st);
        assert_eq!(st.proc.curve.points[1].1, 0.8);
        assert_eq!(mid(&frames.settings_for(3, 4, &st)), 0.2);
        assert_eq!(mid(&frames.settings_for(6, 4, &st)), 0.8);
    }

    #[test]
    fn a_frame_never_previewed_is_scanned_with_the_palette_at_scan_time() {
        let mut st = GuiSettings::default();
        let mut frames = FrameStates::default();
        frames.previewing(&[2], 2, &st);
        frames.show(2, 1, &mut st);
        with_curve(&mut st, 0.9);
        assert_eq!(mid(&frames.settings_for(4, 1, &st)), 0.9);
        assert_eq!(mid(&frames.settings_for(1, 1, &st)), 0.9);
        assert_eq!(
            frames.settings_for(2, 1, &st).edit.proc.curve,
            Default::default()
        );
    }

    #[test]
    fn a_new_film_forgets_every_frame() {
        let mut st = GuiSettings::default();
        let mut frames = FrameStates::default();
        frames.previewing(&[2, 3], 1, &st);
        with_curve(&mut st, 0.7);
        frames.forget_film();
        // frames 2 and 3 have no settings of their own any more: the palette's are used
        assert_eq!(mid(&frames.settings_for(2, 1, &st)), 0.7);
        assert_eq!(mid(&frames.settings_for(3, 1, &st)), 0.7);
        with_curve(&mut st, 0.4);
        frames.show(1, 2, &mut st);
        assert_eq!(st.proc.curve.points[1].1, 0.4);
    }

    /// Frames 1 to 4 previewed, each with its own analog gain; frame 1 shown.
    fn four_frames(st: &mut GuiSettings) -> FrameStates {
        let mut frames = FrameStates::default();
        frames.previewing(&[1, 2, 3, 4], 1, st);
        let mut shown = 1;
        for f in [2, 3, 4, 1] {
            frames.show(shown, f, st);
            shown = f;
            st.analog_ev[0] = f as f32 / 10.0;
        }
        frames
    }

    #[test]
    fn raising_the_master_curve_of_a_selection_gives_it_to_every_selected_frame() {
        let mut st = GuiSettings::default();
        with_curve(&mut st, 0.5);
        let mut frames = four_frames(&mut st);
        let before = FrameSettings::of(&st);
        with_curve(&mut st, 0.7);
        let synced = frames.sync(&[1, 2, 3, 4], 1, &before, &FrameSettings::of(&st));
        assert_eq!(synced.frames, vec![2, 3, 4]);
        assert_eq!(synced.controls, vec![Control::MasterCurve]);
        for f in 2..=4 {
            let fs = frames.settings_for(f, 1, &st);
            assert_eq!(mid(&fs), 0.7, "frame {f}");
            assert_eq!(fs.analog_ev[0], f as f32 / 10.0, "frame {f} keeps its gain");
        }
    }

    #[test]
    fn an_unpreviewed_selected_frame_takes_the_shown_frame_plus_the_change() {
        let mut st = GuiSettings::default();
        with_curve(&mut st, 0.5);
        let mut frames = four_frames(&mut st); // frame 1 shown, gain 0.1
        st.hdr_ev = 2.0; // HDR on the shown frame: it does not spread
        st.proc.channel_curves[0].points = vec![(0.0, 0.1), (1.0, 0.9)];
        let before = FrameSettings::of(&st);
        with_curve(&mut st, 0.7);
        let synced = frames.sync(&[1, 4, 6], 1, &before, &FrameSettings::of(&st));
        assert_eq!(synced.frames, vec![4, 6]);
        let six = frames
            .own_settings(6, 1)
            .expect("frame 6 has its own now")
            .clone();
        assert_eq!(mid(&six), 0.7);
        assert_eq!(six.analog_ev[0], 0.1);
        assert_eq!(six.edit.proc.channel_curves[0], st.proc.channel_curves[0]);
        assert_eq!(six.hdr_ev, 0.0);
        // and keeps them: later edits of frame 1 alone do not reach it
        with_curve(&mut st, 0.2);
        assert_eq!(mid(&frames.settings_for(6, 1, &st)), 0.7);
    }

    #[test]
    fn toggling_hdr_with_a_selection_changes_the_shown_frame_only() {
        let mut st = GuiSettings::default();
        let mut frames = four_frames(&mut st);
        let before = FrameSettings::of(&st);
        st.hdr_ev = 2.0;
        let synced = frames.sync(&[1, 2, 3, 4, 6], 1, &before, &FrameSettings::of(&st));
        assert!(synced.frames.is_empty());
        for f in 2..=4 {
            assert_eq!(frames.settings_for(f, 1, &st).hdr_ev, 0.0, "frame {f}");
        }
        assert!(
            frames.own_settings(6, 1).is_none(),
            "frame 6 still has none"
        );
    }

    #[test]
    fn copy_settings_makes_the_selected_frames_match_the_shown_one_but_hdr() {
        let mut st = GuiSettings::default();
        let mut frames = four_frames(&mut st); // each its own gain, frame 1 shown
        frames.show(1, 3, &mut st);
        st.hdr_ev = 1.0; // frame 3 is scanned in HDR
        st.proc.hdr_fusion = 0.7;
        st.crop.resolution = 600.0;
        frames.show(3, 1, &mut st);
        with_curve(&mut st, 0.8);
        st.proc.color_balance = [0.1, 0.0, -0.1];
        st.crop.aspect = crate::settings::Aspect::R3x2;
        st.hdr_ev = 2.0;
        st.proc.hdr_fusion = 0.4;

        let copied = frames.copy_settings(&[1, 2, 3, 6], 1, &st);
        let copied: Vec<u32> = copied.into_iter().map(|(f, _)| f).collect();
        assert_eq!(copied, vec![2, 3, 6]);
        let shown = FrameSettings::of(&st);
        for (f, hdr, fusion) in [(2, 0.0, 1.0), (3, 1.0, 0.7)] {
            let mut fs = frames.settings_for(f, 1, &st);
            assert_eq!(fs.hdr_ev, hdr, "frame {f} keeps its HDR");
            assert_eq!(fs.edit.proc.hdr_fusion, fusion, "and its HDR fusion");
            fs.hdr_ev = shown.hdr_ev;
            fs.edit.proc.hdr_fusion = shown.edit.proc.hdr_fusion;
            assert_eq!(fs, shown, "frame {f}");
        }
        // frame 6, never previewed, uses the palette (without HDR)
        let six = frames.settings_for(6, 1, &st);
        assert_eq!(six.hdr_ev, 0.0);
        assert_eq!(FrameSettings { hdr_ev: 2.0, ..six }, shown);
        // a frame outside the selection keeps its own
        assert_eq!(frames.settings_for(4, 1, &st).analog_ev[0], 0.4);
    }

    #[test]
    fn copy_settings_tells_what_changed_for_each_frame() {
        let mut st = GuiSettings::default();
        let mut frames = four_frames(&mut st); // gains 0.1 to 0.4, frame 1 shown
        frames.show(1, 3, &mut st);
        st.analog_ev[0] = 0.1; // frame 3 has frame 1's gain
        frames.show(3, 1, &mut st);
        with_curve(&mut st, 0.8);

        let copied = frames.copy_settings(&[1, 2, 3, 6], 1, &st);
        assert_eq!(
            copied,
            vec![
                (2, vec![Control::MasterCurve, Control::AnalogMaster]),
                (3, vec![Control::MasterCurve]),
                (6, vec![]), // never previewed: it already used the shown frame's
            ]
        );
    }

    fn hdr_frames(frames: &FrameStates, shown: u32, st: &GuiSettings) -> Vec<u32> {
        (1..=6)
            .filter(|&f| frames.hdr(f, shown, st) > 0.0)
            .collect()
    }

    #[test]
    fn hdr_on_for_frame_3_only_and_only_frame_3_reports_it() {
        let mut st = GuiSettings::default();
        let mut frames = FrameStates::default();
        frames.previewing(&[1, 2, 3, 4, 5], 1, &st);
        frames.show(1, 3, &mut st);
        st.hdr_ev = 2.0;
        assert_eq!(hdr_frames(&frames, 3, &st), vec![3]);
        frames.show(3, 1, &mut st);
        assert_eq!(st.hdr_ev, 0.0, "frame 1 has no HDR");
        assert_eq!(hdr_frames(&frames, 1, &st), vec![3]);
        assert_eq!(frames.hdr(3, 1, &st), 2.0);
    }

    #[test]
    fn new_previews_start_with_hdr_off_but_the_frame_shown_keeps_its_own() {
        let mut st = GuiSettings::default();
        let mut frames = FrameStates::default();
        st.hdr_ev = 2.0; // turned on for frame 1, before any preview
        frames.previewing(&[1, 2, 3], 1, &st);
        assert_eq!(hdr_frames(&frames, 1, &st), vec![1]);
        frames.show(1, 2, &mut st);
        assert_eq!(st.hdr_ev, 0.0, "frame 2 starts without HDR");
        frames.show(2, 1, &mut st);
        assert_eq!(st.hdr_ev, 2.0, "frame 1 kept its HDR");
        // a later batch preview of new frames, frame 1 shown with HDR on
        frames.previewing(&[1, 4, 5], 1, &st);
        assert_eq!(hdr_frames(&frames, 1, &st), vec![1]);
    }

    #[test]
    fn hdr_turned_on_for_a_frame_never_previewed_stays_with_that_frame() {
        let mut st = GuiSettings::default();
        let mut frames = FrameStates::default();
        with_curve(&mut st, 0.6);
        st.hdr_ev = 1.5; // frame 1, never previewed
        st.proc.hdr_fusion = 0.5;
        frames.show(1, 4, &mut st); // frame 4, never previewed either
        assert_eq!(st.hdr_ev, 0.0, "frame 4 starts without HDR");
        assert_eq!(
            st.proc.curve.points[1].1, 0.6,
            "the rest of the palette stays"
        );
        assert_eq!(hdr_frames(&frames, 4, &st), vec![1]);
        assert!(
            frames.own_settings(1, 4).is_none(),
            "frame 1 keeps its HDR only, not a copy of the palette"
        );
        st.proc.hdr_fusion = 0.9;
        frames.show(4, 1, &mut st);
        assert_eq!(st.hdr_ev, 1.5);
        assert_eq!(st.proc.hdr_fusion, 0.5, "and its HDR fusion");
        // turned off again, it has nothing of its own left
        st.hdr_ev = 0.0;
        frames.show(1, 4, &mut st);
        assert_eq!(hdr_frames(&frames, 4, &st), Vec::<u32>::new());
    }

    #[test]
    fn a_frame_never_previewed_with_hdr_follows_later_palette_edits_and_keeps_its_hdr() {
        let mut st = GuiSettings::default();
        let mut frames = FrameStates::default();
        with_curve(&mut st, 0.5);
        st.hdr_ev = 1.0; // frame 2, never previewed
        st.proc.hdr_fusion = 0.6;
        frames.show(2, 3, &mut st);
        // edits made on frame 3 afterwards
        with_curve(&mut st, 0.8);
        st.analog_ev[0] = 0.3;
        st.proc.hdr_fusion = 1.0;
        let two = frames.settings_for(2, 3, &st);
        assert_eq!(mid(&two), 0.8, "frame 2 is scanned with the palette");
        assert_eq!(two.analog_ev[0], 0.3);
        assert_eq!(two.hdr_ev, 1.0, "in HDR");
        assert_eq!(two.edit.proc.hdr_fusion, 0.6);
        // previewed later: it takes a copy of the palette, with its own HDR
        frames.previewing(&[2, 3], 3, &st);
        with_curve(&mut st, 0.2);
        let two = frames.settings_for(2, 3, &st);
        assert_eq!(mid(&two), 0.8, "the copy no longer follows the palette");
        assert_eq!((two.hdr_ev, two.edit.proc.hdr_fusion), (1.0, 0.6));
        frames.show(3, 2, &mut st);
        assert_eq!((st.hdr_ev, st.proc.hdr_fusion), (1.0, 0.6));
        assert_eq!(st.proc.curve.points[1].1, 0.8);
    }

    #[test]
    fn a_new_film_forgets_the_hdr_of_frames_never_previewed() {
        let mut st = GuiSettings::default();
        let mut frames = FrameStates::default();
        st.hdr_ev = 1.0; // frame 2, never previewed
        frames.show(2, 3, &mut st);
        frames.forget_film();
        assert_eq!(frames.hdr(2, 3, &st), 0.0);
        frames.show(3, 2, &mut st);
        assert_eq!(st.hdr_ev, 0.0);
    }

    #[test]
    fn a_frame_never_previewed_is_scanned_with_the_palette_but_without_hdr() {
        let mut st = GuiSettings::default();
        let frames = FrameStates::default();
        with_curve(&mut st, 0.6);
        st.hdr_ev = 2.0; // the frame shown, 1
        let four = frames.settings_for(4, 1, &st);
        assert_eq!(four.hdr_ev, 0.0);
        assert_eq!(mid(&four), 0.6);
        assert_eq!(frames.settings_for(1, 1, &st).hdr_ev, 2.0);
    }

    fn measured(r: f64, focus: u32) -> Measured {
        Measured {
            exposure: ocs_core::Exposure {
                r,
                ..Default::default()
            },
            focus,
        }
    }

    #[test]
    fn each_previewed_frame_keeps_the_exposure_and_focus_of_its_preview_until_the_film_goes() {
        let st = GuiSettings::default();
        let mut frames = FrameStates::default();
        frames.previewing(&[2, 6], 2, &st);
        frames.lock(2, measured(900.0, 280));
        frames.lock(6, measured(4000.0, 290));
        assert_eq!(frames.locked(2), Some(measured(900.0, 280)));
        assert_eq!(frames.locked(6), Some(measured(4000.0, 290)));
        assert_eq!(frames.locked(4), None, "never previewed");
        // a later preview measures again
        frames.lock(2, measured(950.0, 281));
        assert_eq!(frames.locked(2), Some(measured(950.0, 281)));
        frames.forget_film();
        assert_eq!(frames.locked(2), None);
        assert_eq!(frames.locked(6), None);
    }

    #[test]
    fn a_frame_without_a_state_is_not_locked() {
        // its preview was for a film that went meanwhile
        let mut frames = FrameStates::default();
        frames.lock(3, measured(900.0, 280));
        assert_eq!(frames.locked(3), None);
    }

    #[test]
    fn neither_auto_sync_nor_copy_settings_carries_a_lock() {
        let mut st = GuiSettings::default();
        let mut frames = four_frames(&mut st); // frame 1 shown
        frames.lock(1, measured(900.0, 280));
        frames.lock(3, measured(2000.0, 300));
        let before = FrameSettings::of(&st);
        st.analog_ev[0] = 0.7;
        frames.sync(&[1, 2, 3, 6], 1, &before, &FrameSettings::of(&st));
        frames.copy_settings(&[1, 2, 3, 6], 1, &st);
        assert_eq!(frames.locked(2), None);
        assert_eq!(frames.locked(6), None);
        assert_eq!(
            frames.locked(3),
            Some(measured(2000.0, 300)),
            "keeps its own"
        );
        frames.show(1, 3, &mut st);
        frames.show(3, 1, &mut st);
        assert_eq!(frames.locked(1), Some(measured(900.0, 280)));
    }

    #[test]
    fn unlocking_a_frame_leaves_the_others_and_its_settings() {
        let mut st = GuiSettings::default();
        let mut frames = four_frames(&mut st);
        frames.lock(2, measured(900.0, 280));
        frames.lock(3, measured(2000.0, 300));
        frames.unlock(2);
        assert_eq!(frames.locked(2), None);
        assert_eq!(frames.locked(3), Some(measured(2000.0, 300)));
        assert_eq!(frames.settings_for(2, 1, &st).analog_ev[0], 0.2);
    }
}
