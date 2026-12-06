//! Auto-sync: what changed in a frame's settings, control by control, so that the change
//! alone can be written to other frames (Lightroom's Auto Sync).
//!
//! A [`Control`] is the smallest part of the settings the palette edits on its own: one
//! curve channel, one slider, one check box or menu. The marquee and HDR are not
//! controls: the marquee is not in the frame settings, HDR (step, on/off and fusion
//! strength) is chosen per frame, and the dodge & burn strokes, crop and straightening of
//! `proc` belong to one picture.

use crate::settings::FrameSettings;

macro_rules! controls {
    ($($(#[$m:meta])* $name:ident => $($f:ident).+ $([$i:literal])?;)*) => {
        /// One control of a frame's settings.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum Control {
            $($(#[$m])* $name,)*
        }

        impl Control {
            /// Every control, in the palette's order.
            pub const ALL: &'static [Control] = &[$(Control::$name,)*];

            /// Whether `a` and `b` differ in this control.
            pub fn differs(self, a: &FrameSettings, b: &FrameSettings) -> bool {
                match self {
                    $(Control::$name => a$(.$f)+$([$i])? != b$(.$f)+$([$i])?,)*
                }
            }

            /// Write this control from `from` to `to`.
            pub fn copy(self, from: &FrameSettings, to: &mut FrameSettings) {
                match self {
                    $(Control::$name => to$(.$f)+$([$i])?.clone_from(&from$(.$f)+$([$i])?),)*
                }
            }
        }
    };
}

controls! {
    // film type and colour model menus
    FilmKind => edit.film_kind;
    Grayscale => edit.grayscale;
    // palette on/off switches
    CurvesOn => edit.enables.curves;
    ColorBalanceOn => edit.enables.color_balance;
    UsmOn => edit.enables.usm;
    LchOn => edit.enables.lch;
    IceOn => edit.enables.ice;
    PostProcessingOn => edit.enables.post_processing;
    ShadowsHighlightsOn => edit.enables.shadows_highlights;
    LocalOn => edit.enables.local;
    // film rendering
    Film => edit.proc.film;
    HwInverted => edit.proc.hw_inverted;
    AutoLevels => edit.proc.auto_levels;
    FilmBase => edit.proc.film_base;
    NegativeClip => edit.proc.negative_clip;
    NegativeWhiteClip => edit.proc.negative_white_clip;
    // Digital ICE4 Advanced
    Dust => edit.proc.dust;
    DustOnBw => edit.proc.dust_on_bw;
    RestoreColors => edit.proc.restore_colors;
    Unscratch => edit.proc.unscratch;
    ScratchPolarity => edit.proc.scratch_polarity;
    Despot => edit.proc.despot;
    Grain => edit.proc.grain;
    // Shadows/Highlights
    ShadowsAmount => edit.proc.shadows_highlights.shadows.amount;
    ShadowsTone => edit.proc.shadows_highlights.shadows.tone;
    ShadowsRadius => edit.proc.shadows_highlights.shadows.radius;
    HighlightsAmount => edit.proc.shadows_highlights.highlights.amount;
    HighlightsTone => edit.proc.shadows_highlights.highlights.tone;
    HighlightsRadius => edit.proc.shadows_highlights.highlights.radius;
    ShColor => edit.proc.shadows_highlights.color;
    MidtoneContrast => edit.proc.shadows_highlights.midtone_contrast;
    HighlightClarity => edit.proc.shadows_highlights.highlight_clarity;
    // Curves, one channel each
    MasterCurve => edit.proc.curve;
    RedCurve => edit.proc.channel_curves[0];
    GreenCurve => edit.proc.channel_curves[1];
    BlueCurve => edit.proc.channel_curves[2];
    // Color Balance
    Brightness => edit.proc.brightness;
    Contrast => edit.proc.contrast;
    Gamma => edit.proc.gamma;
    Saturation => edit.proc.saturation;
    BalanceRed => edit.proc.color_balance[0];
    BalanceGreen => edit.proc.color_balance[1];
    BalanceBlue => edit.proc.color_balance[2];
    // LCH Editor
    LchLightness => edit.proc.lch.lightness;
    LchChroma => edit.proc.lch.chroma;
    LchHue => edit.proc.lch.hue;
    // Unsharp Mask
    Sharpen => edit.proc.sharpen;
    SharpenRadius => edit.proc.sharpen_radius;
    SharpenThreshold => edit.proc.sharpen_threshold;
    // Layout Tools
    Rotate => edit.proc.rotate;
    Flip => edit.proc.flip;
    // Scanner Extras, HDR / Dodge & Burn (HDR fusion strength goes with HDR)
    KeepIr => edit.proc.keep_ir;
    // exposure metering, exposure, Analog Gain
    AutoExposure => ae;
    Exposure => exposure;
    AnalogMaster => analog_ev[0];
    AnalogRed => analog_ev[1];
    AnalogGreen => analog_ev[2];
    AnalogBlue => analog_ev[3];
    // Crop palette
    CropMode => crop.mode;
    CropUnit => crop.unit;
    CropResolution => crop.resolution;
    CropScale => crop.scale;
    CropOutW => crop.out_w;
    CropOutH => crop.out_h;
    CropFileMb => crop.file_mb;
    CropAspect => crop.aspect;
    CropAspectCustom => crop.aspect_custom;
    CropPortrait => crop.portrait;
}

/// The controls that differ between `before` and `after`.
pub fn changed(before: &FrameSettings, after: &FrameSettings) -> Vec<Control> {
    Control::ALL
        .iter()
        .copied()
        .filter(|c| c.differs(before, after))
        .collect()
}

/// Write `controls` from `from` to `to`, leaving the rest of `to` as it is.
pub fn apply(controls: &[Control], from: &FrameSettings, to: &mut FrameSettings) {
    for c in controls {
        c.copy(from, to);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::GuiSettings;

    fn frame() -> FrameSettings {
        FrameSettings::of(&GuiSettings::default())
    }

    fn mid(fs: &FrameSettings) -> f32 {
        fs.edit.proc.curve.points[1].1
    }

    #[test]
    fn raising_the_master_curve_writes_only_the_master_curve() {
        let mut before = frame();
        before.edit.proc.curve.points = vec![(0.0, 0.0), (0.5, 0.5), (1.0, 1.0)];
        let mut after = before.clone();
        after.edit.proc.curve.points[1].1 = 0.7;

        // another frame with its own red curve, exposure and master curve
        let mut other = frame();
        other.edit.proc.curve.points = vec![(0.0, 0.0), (0.5, 0.3), (1.0, 1.0)];
        other.edit.proc.channel_curves[0].points = vec![(0.0, 0.1), (1.0, 0.9)];
        other.analog_ev = [0.5, 0.0, 0.0, 0.0];
        let red = other.edit.proc.channel_curves[0].clone();

        apply(&changed(&before, &after), &after, &mut other);
        assert_eq!(mid(&other), 0.7);
        assert_eq!(other.edit.proc.channel_curves[0], red);
        assert_eq!(other.analog_ev, [0.5, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn hdr_its_fusion_strokes_crop_and_straightening_are_no_control() {
        let before = frame();
        let mut after = before.clone();
        after.hdr_ev = 2.0;
        after.edit.proc.hdr_fusion = 0.4;
        after.edit.proc.local.push(Default::default());
        after.edit.proc.crop = Some([0.1, 0.1, 0.9, 0.9]);
        after.edit.proc.straighten = 1.5;
        assert_eq!(changed(&before, &after), vec![]);
    }

    /// Every setting of a frame but HDR (step and fusion strength, chosen frame by frame)
    /// and its picture's own (strokes, crop, straightening) is a control (the final
    /// scan's resolution is no setting), so that "Copy settings" copies it. Built field
    /// by field without `..`: a new setting does not compile until it is listed here.
    #[test]
    fn every_other_setting_is_a_control() {
        use crate::settings::{
            Aspect, CropMode, CropSettings, Develop, FilmKind, ToolEnables, Unit,
        };
        use ocs_core::process::enhance::{Curve, Lch, Levels};
        use ocs_core::process::scratch::Polarity;
        use ocs_core::process::shadows::{ShadowsHighlights, ToneRange};
        use ocs_core::process::{DustMode, FilmType, ProcessSettings};
        use ocs_core::scanner::{AutoExposure, Exposure};

        let curve = |y: f32| Curve {
            points: vec![(0.0, 0.0), (0.5, y), (1.0, 1.0)],
            levels: Levels::default(),
        };
        let range = |a: f32| ToneRange {
            amount: a,
            tone: 0.11,
            radius: 77.0,
        };
        let all_changed = FrameSettings {
            edit: Develop {
                proc: ProcessSettings {
                    film: FilmType::BwPositive,
                    hw_inverted: true,
                    dust: DustMode::Strong,
                    dust_on_bw: true,
                    auto_levels: 0.01,
                    film_base: Some([0.5, 0.4, 0.3]),
                    negative_clip: 0.02,
                    negative_white_clip: 0.03,
                    restore_colors: 0.4,
                    unscratch: 0.5,
                    scratch_polarity: Polarity::Dark,
                    despot: true,
                    grain: 0.6,
                    shadows_highlights: ShadowsHighlights {
                        shadows: range(0.3),
                        highlights: range(0.4),
                        color: 0.7,
                        midtone_contrast: 0.2,
                        highlight_clarity: 0.3,
                    },
                    brightness: 0.1,
                    contrast: 0.2,
                    gamma: 1.3,
                    saturation: 1.4,
                    curve: curve(0.6),
                    channel_curves: [curve(0.61), curve(0.62), curve(0.63)],
                    color_balance: [0.1, 0.2, 0.3],
                    lch: Lch {
                        lightness: curve(0.64),
                        chroma: curve(0.65),
                        hue: curve(0.66),
                    },
                    sharpen: 0.5,
                    sharpen_radius: 2.0,
                    sharpen_threshold: 0.05,
                    rotate: 1,
                    flip: true,
                    straighten: 2.0,
                    crop: Some([0.2, 0.2, 0.8, 0.8]),
                    keep_ir: true,
                    hdr_fusion: 0.5,
                    local: vec![Default::default()],
                    final_res: Some(1000),
                },
                enables: ToolEnables {
                    curves: false,
                    color_balance: false,
                    usm: false,
                    lch: false,
                    ice: true,
                    post_processing: true,
                    shadows_highlights: false,
                    local: false,
                },
                film_kind: FilmKind::NegMono,
                grayscale: true,
            },
            ae: AutoExposure::Off,
            exposure: Exposure {
                multiplier: 2.0,
                r: 1.0,
                g: 2.0,
                b: 3.0,
                gain: [1.1, 1.2, 1.3],
            },
            analog_ev: [0.1, 0.2, 0.3, 0.4],
            hdr_ev: 2.0,
            crop: CropSettings {
                mode: CropMode::KeepFileSize,
                unit: Unit::Cm,
                resolution: 300.0,
                scale: 50.0,
                out_w: 10.0,
                out_h: 8.0,
                file_mb: 5.0,
                aspect: Aspect::R1x1,
                aspect_custom: (5.0, 4.0),
                portrait: true,
            },
        };
        let mut f = frame();
        assert_eq!(changed(&f, &all_changed).len(), Control::ALL.len());

        apply(Control::ALL, &all_changed, &mut f);
        let mut expected = all_changed.clone();
        let base = frame();
        expected.hdr_ev = base.hdr_ev;
        expected.edit.proc.hdr_fusion = base.edit.proc.hdr_fusion;
        expected.edit.proc.local = base.edit.proc.local;
        expected.edit.proc.crop = base.edit.proc.crop;
        expected.edit.proc.straighten = base.edit.proc.straighten;
        expected.edit.proc.final_res = base.edit.proc.final_res;
        assert_eq!(f, expected);
    }
}
