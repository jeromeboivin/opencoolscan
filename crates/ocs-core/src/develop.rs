//! The edit of a picture: processing settings plus the palettes' on/off switches and
//! the film type menus, as the GUI edits them and the XMP sidecar stores them.

use serde::{Deserialize, Serialize};

use crate::process::{DustMode, FilmType, ProcessSettings};

/// The scan window's "Film Type" menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum FilmKind {
    #[default]
    Positive,
    NegColor,
    NegMono,
}

impl FilmKind {
    pub const ALL: [FilmKind; 3] = [FilmKind::Positive, FilmKind::NegColor, FilmKind::NegMono];
    pub fn label(self) -> &'static str {
        match self {
            FilmKind::Positive => "Positive",
            FilmKind::NegColor => "Neg (Color)",
            FilmKind::NegMono => "Neg (Mono)",
        }
    }
    pub fn is_negative(self) -> bool {
        self != FilmKind::Positive
    }
}

/// Film type for the processing pipeline from the film type and colour model menus.
pub fn film_type(kind: FilmKind, grayscale: bool) -> FilmType {
    match (kind, grayscale) {
        (FilmKind::Positive, false) => FilmType::Positive,
        (FilmKind::Positive, true) => FilmType::BwPositive,
        (FilmKind::NegColor, false) => FilmType::ColorNegative,
        (FilmKind::NegColor, true) | (FilmKind::NegMono, _) => FilmType::BwNegative,
    }
}

/// On/off check boxes in the palette title bars.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ToolEnables {
    pub curves: bool,
    pub color_balance: bool,
    pub usm: bool,
    pub lch: bool,
    /// Digital ICE4 Advanced: "Enable Digital ICE" (the mode is `proc.dust`).
    pub ice: bool,
    /// "Enable Post Processing" (Digital ROC / GEM).
    pub post_processing: bool,
    /// Shadows/Highlights (OpenCoolScan).
    pub shadows_highlights: bool,
    /// HDR fusion and dodge & burn strokes (OpenCoolScan).
    pub local: bool,
}

impl Default for ToolEnables {
    fn default() -> Self {
        ToolEnables {
            curves: true,
            color_balance: true,
            usm: true,
            lch: true,
            ice: false,
            post_processing: false,
            shadows_highlights: true,
            local: true,
        }
    }
}

/// Everything the tool palette and the film menus edit for one picture.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Develop {
    pub proc: ProcessSettings,
    pub enables: ToolEnables,
    pub film_kind: FilmKind,
    pub grayscale: bool,
}

impl Develop {
    /// The same edit without what belongs to one picture only (brush strokes, crop,
    /// straightening): what a new scan starts from.
    pub fn for_new_scan(&self) -> Develop {
        let mut d = self.clone();
        d.proc.local.clear();
        d.proc.crop = None;
        d.proc.straighten = 0.0;
        d
    }
}

/// Processing settings for an edit, with the palettes' on/off switches applied.
/// `natural` = film rendering only (the "Natural" preview tab).
pub fn effective(e: &Develop, natural: bool) -> ProcessSettings {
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
    // raws are always scanned linear: the inversion is the pipeline's
    s.hw_inverted = false;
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
        if !en.shadows_highlights {
            s.shadows_highlights = Default::default();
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
        if !en.local {
            s.local.clear();
            s.hdr_fusion = 0.0;
            s.highlight_recovery = 0.0;
            s.highlight_clarity = 0.0;
        }
    } else {
        s.local.clear();
    }
    if natural {
        s.rotate = base.rotate;
        s.flip = base.flip;
        s.crop = base.crop;
        s.straighten = base.straighten;
    }
    s
}
