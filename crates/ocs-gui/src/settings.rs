//! Persistent GUI settings (~/.config/opencoolscan/settings.json), like Nikon Scan's
//! remembered preferences.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use ocs_core::output::Format;
use ocs_core::process::{FilmType, ProcessSettings};
use ocs_core::scanner::{AutoExposure, Exposure};


#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GuiSettings {
    pub dpi: u32,
    pub bits16: bool,
    pub ae: AutoExposure,
    pub exposure: Exposure,
    pub autofocus: bool,
    pub passes: u32,
    pub hw_samples: u8,
    pub hw_negative: bool,
    pub offset_mm: f64,
    pub out_dir: PathBuf,
    pub basename: String,
    pub format: Format,
    pub save_raw: bool,
    pub proc: ProcessSettings,
}

impl Default for GuiSettings {
    fn default() -> Self {
        GuiSettings {
            dpi: 2900,
            bits16: true,
            ae: AutoExposure::Smart,
            exposure: Exposure::default(),
            autofocus: true,
            passes: 1,
            hw_samples: 1,
            hw_negative: false,
            offset_mm: 0.0,
            out_dir: std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default().join("Pictures").join("OpenCoolScan"),
            basename: "scan".into(),
            format: Format::Tiff16,
            save_raw: false,
            proc: ProcessSettings { film: FilmType::ColorNegative, ..Default::default() },
        }
    }
}

fn enabled() -> bool {
    std::env::var_os("OCS_NO_SETTINGS").is_none()
}

pub fn path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("opencoolscan").join("settings.json")
}

pub fn load() -> GuiSettings {
    if !enabled() {
        return GuiSettings::default();
    }
    match std::fs::read_to_string(path()) {
        Ok(s) => serde_json::from_str(&s).unwrap_or_else(|e| {
            log::warn!("ignoring unreadable settings {}: {e}", path().display());
            GuiSettings::default()
        }),
        Err(_) => GuiSettings::default(),
    }
}

/// Serialise; the caller compares with the last saved text to avoid needless writes.
pub fn to_json(s: &GuiSettings) -> String {
    serde_json::to_string_pretty(s).unwrap_or_default()
}

pub fn save_json(json: &str) {
    if !enabled() {
        return;
    }
    let p = path();
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Err(e) = std::fs::write(&p, json) {
        log::warn!("cannot save settings to {}: {e}", p.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_tolerant_of_missing_fields() {
        let mut s = GuiSettings::default();
        s.dpi = 1450;
        s.proc.unscratch = 0.5;
        let j = to_json(&s);
        let back: GuiSettings = serde_json::from_str(&j).unwrap();
        assert_eq!(back, s);
        // older files with fewer fields still load
        let partial: GuiSettings = serde_json::from_str(r#"{"dpi": 725}"#).unwrap();
        assert_eq!(partial.dpi, 725);
        assert_eq!(partial.basename, "scan");
    }
}
