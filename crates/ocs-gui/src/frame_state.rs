//! What the scan window keeps for each frame of the film in the holder.
//!
//! A frame gets its own copy of the settings when it is first previewed: the palette
//! as it is when Preview is clicked. From then on the frame shown in the preview area
//! is edited in the palette itself (the scan window's settings), and the others keep
//! their copies; showing another frame swaps them. Frames never previewed have no
//! settings of their own and are scanned with the palette. Kept in memory only, for
//! the film in the holder.

use std::collections::BTreeMap;

use crate::settings::{FrameSettings, GuiSettings};

/// What is kept for one frame.
#[derive(Debug, Clone, PartialEq)]
pub struct FrameState {
    /// The frame's settings (stale while the frame is shown: the palette has them).
    pub settings: FrameSettings,
}

impl FrameState {
    /// The state a frame starts with when it is first previewed: the palette's settings.
    fn new(palette: &GuiSettings) -> FrameState {
        FrameState {
            settings: FrameSettings::of(palette),
        }
    }
}

/// The state of each frame that has one, by frame number.
#[derive(Debug, Default)]
pub struct FrameStates {
    frames: BTreeMap<u32, FrameState>,
}

impl FrameStates {
    /// `frames` are about to be previewed: those without settings of their own take a
    /// copy of the palette `st` (the shown frame's settings).
    pub fn previewing(&mut self, frames: &[u32], st: &GuiSettings) {
        for &f in frames {
            self.frames.entry(f).or_insert_with(|| FrameState::new(st));
        }
    }

    /// The preview area goes from frame `from` to frame `to`: `from` keeps the palette's
    /// settings if it has its own, and the palette shows `to`'s if it has its own (else
    /// it stays as it is).
    pub fn show(&mut self, from: u32, to: u32, st: &mut GuiSettings) {
        if from == to {
            return;
        }
        if let Some(s) = self.frames.get_mut(&from) {
            s.settings = FrameSettings::of(st);
        }
        if let Some(s) = self.frames.get(&to) {
            s.settings.store(st);
        }
    }

    /// The settings `frame` is previewed or scanned with, `shown` being the frame in
    /// the preview area and `st` the palette: its own, else the palette's.
    pub fn settings_for(&self, frame: u32, shown: u32, st: &GuiSettings) -> FrameSettings {
        self.own_settings(frame, shown)
            .cloned()
            .unwrap_or_else(|| FrameSettings::of(st))
    }

    /// `frame`'s own settings when they are not in the palette (`shown` is the frame
    /// shown in the preview area).
    pub fn own_settings(&self, frame: u32, shown: u32) -> Option<&FrameSettings> {
        self.frames
            .get(&frame)
            .filter(|_| frame != shown)
            .map(|s| &s.settings)
    }

    /// The film changed (or its frames did): every frame's state goes.
    pub fn forget_film(&mut self) {
        self.frames.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::GuiSettings;

    fn with_curve(st: &mut GuiSettings, mid: f32) {
        st.proc.curve.points = vec![(0.0, 0.0), (0.5, mid), (1.0, 1.0)];
    }

    fn mid(fs: &crate::settings::FrameSettings) -> f32 {
        fs.edit.proc.curve.points[1].1
    }

    #[test]
    fn each_frame_keeps_its_own_curve_when_switching() {
        let mut st = GuiSettings::default();
        with_curve(&mut st, 0.5);
        let mut frames = FrameStates::default();
        // frames 2 and 5 previewed while frame 2 is shown
        frames.previewing(&[2, 5], &st);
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
        frames.previewing(&[2], &st);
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
        frames.previewing(&[1], &st); // frame 1 shown, curve 0.5 below
        with_curve(&mut st, 0.6);
        frames.show(1, 3, &mut st); // frame 3: no settings yet, the palette stays
        with_curve(&mut st, 0.8);
        frames.previewing(&[1, 3, 4, 6], &st);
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
        frames.previewing(&[2], &st);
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
        frames.previewing(&[2, 3], &st);
        with_curve(&mut st, 0.7);
        frames.forget_film();
        // frames 2 and 3 have no settings of their own any more: the palette's are used
        assert_eq!(mid(&frames.settings_for(2, 1, &st)), 0.7);
        assert_eq!(mid(&frames.settings_for(3, 1, &st)), 0.7);
        with_curve(&mut st, 0.4);
        frames.show(1, 2, &mut st);
        assert_eq!(st.proc.curve.points[1].1, 0.4);
    }
}
