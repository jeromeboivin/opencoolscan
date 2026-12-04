//! OpenCoolScan core library.
//!
//! An open-source replacement for Nikon Scan for the Nikon Coolscan IV ED (LS-40)
//! and related USB Coolscans (LS-50, LS-5000):
//!
//! * [`transport`]: Nikon's USB framing over bulk endpoints (pure Rust, `nusb`),
//! * [`protocol`]: the SCSI-like command set (inquiry, windows, focus, scan...),
//! * [`scanner`]: high-level driver (open, autofocus, auto-exposure, scan),
//! * [`process`]: the image pipeline (IR dust removal, negative conversion,
//!   colour restoration, grain reduction, shadows, sharpening, frame splitting),
//! * [`output`]: TIFF/PNG/JPEG writers,
//! * [`sim`]: a byte-accurate simulated LS-40 for testing without hardware,
//! * [`workflow`]: preview / batch strip / multi-pass helpers.

pub mod develop;
pub mod dng;
pub mod document;
pub mod error;
pub mod image;
pub mod library;
pub mod output;
pub mod process;
pub mod protocol;
pub mod scanner;
pub mod sim;
pub mod transport;
pub mod workflow;
pub mod xmp;

pub use error::{Error, Result};
pub use image::RawImage;
pub use scanner::{AreaMm, AutoExposure, Exposure, Focus, Progress, ScanParams, Scanner};

/// Open the first connected scanner, or the simulator when `OCS_SIM` is set.
pub fn open_default() -> Result<Scanner> {
    if std::env::var_os("OCS_SIM").is_some() {
        return Scanner::open(Box::new(sim::open_sim(sim::SimConfig::default())));
    }
    Scanner::open(Box::new(transport::usb::open_first()?))
}
