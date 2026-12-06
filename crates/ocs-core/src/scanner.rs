//! High level scanner driver.

use std::thread::sleep;
use std::time::{Duration, Instant};

use log::{debug, info, warn};

use crate::error::{Error, Result};
use crate::image::RawImage;
use crate::protocol::{
    cmd, Capabilities, Inquiry, Model, ScanKind, Sense, Status, Window, COLOR_BLUE, COLOR_GREEN,
    COLOR_IR, COLOR_RED,
};
use crate::transport::Transport;

/// Exposure per channel, in microseconds-equivalent units used by Nikon/coolscan3
/// (the device unit is 10 ns, value sent = exposure * multiplier * 100).
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Exposure {
    pub multiplier: f64,
    pub r: f64,
    pub g: f64,
    pub b: f64,
    /// Analog gain per colour (R, G, B; 1.0 = neutral), applied on top of the exposure
    /// and *after* auto-exposure, like Nikon Scan's "Analog Gain" palette.
    #[serde(default = "unity_gain")]
    pub gain: [f64; 3],
}

fn unity_gain() -> [f64; 3] {
    [1.0; 3]
}

impl Default for Exposure {
    fn default() -> Self {
        // coolscan3 defaults
        Exposure {
            multiplier: 1.0,
            r: 1200.0,
            g: 1200.0,
            b: 1000.0,
            gain: unity_gain(),
        }
    }
}

impl Exposure {
    fn device(&self, color: u8) -> u32 {
        let v = match color {
            COLOR_RED => self.r * self.gain[0],
            COLOR_GREEN => self.g * self.gain[1],
            COLOR_BLUE => self.b * self.gain[2],
            _ => 0.0,
        };
        ((v * self.multiplier * 100.0).round() as u32).max(1)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Focus {
    /// Keep the scanner's current focus position.
    Keep,
    /// Autofocus at the centre of the scan area.
    AutoCentre,
    /// Autofocus at a point given in max-resolution pixels (frame-relative).
    AutoAt(u32, u32),
    /// Set an absolute focus position.
    Manual(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum AutoExposure {
    Off,
    /// Overall exposure.
    On,
    /// Exposure with per-channel white balance (scanner firmware AE).
    WhiteBalance,
    /// OpenCoolScan's own AE: a quick pre-scan measured *inside the picture only*
    /// (frame gaps, sprockets and holder excluded), each channel scaled so the
    /// thinnest density in the picture sits just under full scale. Best for
    /// negatives, where the firmware AE is fooled by the clear film between frames.
    Smart,
}

/// Scan area in millimetres, relative to the selected frame's origin.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AreaMm {
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ScanParams {
    /// Dots per inch; rounded to the nearest supported resolution (max / n).
    pub dpi: u32,
    /// `None` = whole frame.
    pub area: Option<AreaMm>,
    /// 1-based frame number for strip adapters.
    pub frame: u32,
    /// Bits per channel requested from the scanner (8..=max_bits).
    pub bits: u8,
    pub infrared: bool,
    /// Let the scanner invert the film (Nikon-style negative scanning).
    pub hw_negative: bool,
    /// Hardware multi-sampling (1 = off). Only on models that support it.
    pub hw_samples: u8,
    pub exposure: Exposure,
    pub auto_exposure: AutoExposure,
    pub focus: Focus,
    /// Lines per READ command; 1 is what coolscan3 does and is always safe.
    pub lines_per_read: u32,
    /// Shift of the frame origin along the film, in mm (negative = towards the
    /// strip start). Nikon Scan's frame-position adjustment; also used to scan
    /// frames at their detected positions instead of the nominal 38.1 mm pitch.
    pub offset_mm: f64,
}

impl Default for ScanParams {
    fn default() -> Self {
        ScanParams {
            dpi: 2900,
            area: None,
            frame: 1,
            bits: 14,
            infrared: false,
            hw_negative: false,
            hw_samples: 1,
            exposure: Exposure::default(),
            auto_exposure: AutoExposure::Off,
            focus: Focus::AutoCentre,
            lines_per_read: 1,
            offset_mm: 0.0,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum Progress {
    Status(&'static str),
    Lines { done: u32, total: u32 },
}

/// Computed geometry of a scan (all in device units).
#[derive(Debug, Clone, PartialEq)]
pub struct Geometry {
    pub pitch_x: u32,
    pub pitch_y: u32,
    pub res_x: u32,
    pub res_y: u32,
    pub x: u32,
    pub y: u32,
    /// Output (logical) width/height in pixels.
    pub width: u32,
    pub height: u32,
    /// Real width/height in max-resolution pixels.
    pub real_width: u32,
    pub real_height: u32,
    /// Fine position shift (max-res pixels) applied to the frame table *and* the
    /// window, exactly like coolscan3's "subframe": the scanner positions windows
    /// relative to the frame-table slots and returns garbage for a window that
    /// crosses a slot boundary.
    pub slot_shift: i64,
}

pub struct Scanner {
    t: Box<dyn Transport>,
    pub inquiry: Inquiry,
    pub model: Model,
    pub caps: Capabilities,
    /// Last known focus position.
    pub focus_position: u32,
    /// Exposure computed by the last auto-exposure run.
    pub last_exposure: Option<Exposure>,
    /// Exposure (with analog gain) actually used by the last scan: HDR bracketing derives
    /// the other exposures from the metered one.
    pub last_scan_exposure: Option<Exposure>,
    reserved: bool,
}

const READY_TIMEOUT: Duration = Duration::from_secs(120);

impl Scanner {
    /// Identify the device behind `t` and initialise it (coolscan3's open sequence).
    pub fn open(t: Box<dyn Transport>) -> Result<Self> {
        let mut s = Scanner {
            t,
            inquiry: Inquiry {
                vendor: String::new(),
                product: String::new(),
                revision: String::new(),
            },
            model: Model::Ls40,
            caps: Capabilities::parse(&[0u8; 0x60]).unwrap(),
            focus_position: 0,
            last_exposure: None,
            last_scan_exposure: None,
            reserved: false,
        };
        if let Err(e) = s.wait_ready(true) {
            warn!("scanner not answering ({e}); trying to resynchronise");
            s.t.recover()?;
            s.wait_ready(true)?;
        }
        let (c, n) = cmd::inquiry_std();
        let r = s.t.command(&c, n)?;
        s.inquiry =
            Inquiry::parse(&r.data).ok_or_else(|| Error::Protocol("short INQUIRY".into()))?;
        info!(
            "found {} {} rev {}",
            s.inquiry.vendor, s.inquiry.product, s.inquiry.revision
        );
        s.model = Model::from_product(&s.inquiry.product).ok_or_else(|| {
            Error::Unsupported(format!("{} {}", s.inquiry.vendor, s.inquiry.product))
        })?;
        s.refresh_capabilities()?;
        s.wait_ready(true)?;
        match s.check(cmd::mode_select(s.caps.res_x_max as u16), 0) {
            Ok(_) => {}
            Err(Error::Sense(sense)) => {
                // A previous program that died mid-command leaves the command parser out
                // of step: MODE SELECT then gets no data phase and is refused (05/2c).
                warn!("MODE SELECT refused ({sense}); resynchronising");
                s.t.recover()?;
                s.wait_ready(true)?;
                s.check(cmd::mode_select(s.caps.res_x_max as u16), 0)?;
            }
            Err(e) => return Err(e),
        }
        s.check(cmd::reserve_unit(), 0)?;
        s.reserved = true;
        Ok(s)
    }

    pub fn describe(&self) -> String {
        format!("{} [{}]", self.model.name(), self.t.describe())
    }

    /// Re-read page 0xC1 (needed after the film adapter changes).
    pub fn refresh_capabilities(&mut self) -> Result<()> {
        self.wait_ready(true)?;
        let (c, n) = cmd::inquiry_page(0xc1, 4);
        let r = self.t.command(&c, n)?;
        let size = r.data.get(3).copied().unwrap_or(0) as usize + 4;
        self.wait_ready(true)?;
        let (c, n) = cmd::inquiry_page(0xc1, size.min(255) as u8);
        let r = self.t.command(&c, n)?;
        self.caps = Capabilities::parse(&r.data).ok_or_else(|| {
            Error::Protocol(format!("page C1 too short ({} bytes)", r.data.len()))
        })?;
        debug!("capabilities: {:?}", self.caps);
        Ok(())
    }

    fn check(&mut self, packet: Vec<u8>, data_in: usize) -> Result<Vec<u8>> {
        let r = self.t.command(&packet, data_in)?;
        match r.sense.status() {
            Status::Ready | Status::Reissue => Ok(r.data),
            Status::NoDocument => Err(Error::NoDocument),
            Status::Processing => Err(Error::Sense(r.sense)),
            Status::Error => Err(Error::Sense(r.sense)),
        }
    }

    /// Poll TEST UNIT READY until the scanner is idle.
    pub fn wait_ready(&mut self, allow_no_doc: bool) -> Result<Status> {
        let start = Instant::now();
        let mut errors = 0;
        loop {
            let r = self.t.command(&cmd::test_unit_ready(), 0)?;
            match r.sense.status() {
                Status::Ready | Status::Reissue => return Ok(Status::Ready),
                Status::NoDocument if allow_no_doc => return Ok(Status::NoDocument),
                Status::NoDocument => return Err(Error::NoDocument),
                Status::Processing => {}
                Status::Error => {
                    errors += 1;
                    if errors > 3 {
                        return Err(Error::Sense(r.sense));
                    }
                }
            }
            if start.elapsed() > READY_TIMEOUT {
                return Err(Error::BusyTimeout);
            }
            sleep(Duration::from_millis(50));
        }
    }

    /// True if a film holder is inserted.
    pub fn has_document(&mut self) -> Result<bool> {
        Ok(self.wait_ready(true)? == Status::Ready)
    }

    fn issue_and_execute(&mut self, packet: Vec<u8>) -> Result<()> {
        self.check(packet, 0)?;
        self.wait_ready(true)?;
        self.check(cmd::execute(), 0)?;
        Ok(())
    }

    pub fn eject(&mut self) -> Result<()> {
        self.wait_ready(true)?;
        self.issue_and_execute(cmd::vendor_simple(crate::protocol::vendor::EJECT))?;
        self.wait_ready(true)?;
        Ok(())
    }

    pub fn load(&mut self) -> Result<()> {
        self.wait_ready(true)?;
        self.issue_and_execute(cmd::vendor_simple(crate::protocol::vendor::LOAD))?;
        self.wait_ready(true)?;
        Ok(())
    }

    pub fn read_focus(&mut self) -> Result<u32> {
        self.wait_ready(false)?;
        let (c, n) = cmd::read_focus();
        let d = self.check(c, n)?;
        if d.len() < 5 {
            return Err(Error::Protocol("short focus reply".into()));
        }
        self.focus_position = u32::from_be_bytes([d[1], d[2], d[3], d[4]]);
        debug!("focus at {}", self.focus_position);
        Ok(self.focus_position)
    }

    pub fn set_focus(&mut self, pos: u32) -> Result<()> {
        self.wait_ready(false)?;
        self.issue_and_execute(cmd::set_focus(pos))?;
        self.focus_position = pos;
        Ok(())
    }

    /// Autofocus at an absolute device point (max-res pixels).
    pub fn autofocus_at(&mut self, x: u32, y: u32) -> Result<u32> {
        self.wait_ready(false)?;
        self.issue_and_execute(cmd::autofocus(x, y))?;
        self.read_focus()
    }

    /// Compute device geometry for a scan request.
    pub fn geometry(&self, p: &ScanParams) -> Result<Geometry> {
        let caps = &self.caps;
        if p.dpi == 0 {
            return Err(Error::InvalidParameter("dpi must be > 0".into()));
        }
        let pitch_x = (caps.res_x_max as f64 / p.dpi as f64).round().max(1.0) as u32;
        let max_pitch_x = (caps.res_x_max / caps.res_x_min.max(1)).max(1);
        let pitch_x = pitch_x.min(max_pitch_x);
        let pitch_y = ((caps.res_y_max as f64 / p.dpi as f64).round().max(1.0) as u32)
            .min((caps.res_y_max / caps.res_y_min.max(1)).max(1));
        let res_x = caps.res_x_max / pitch_x;
        let res_y = caps.res_y_max / pitch_y;

        let (mut x0, mut y0, mut x1, mut y1) =
            (0u32, 0u32, caps.boundary_x - 1, caps.boundary_y - 1);
        let _ = (&mut y0, &mut y1);
        if let Some(a) = p.area {
            let to_px = |mm: f64| (mm / caps.unit_mm).round().max(0.0) as u32;
            x0 = to_px(a.x0.min(a.x1)).min(caps.boundary_x - 1);
            x1 = to_px(a.x0.max(a.x1)).min(caps.boundary_x - 1);
            y0 = to_px(a.y0.min(a.y1)).min(caps.boundary_y - 1);
            y1 = to_px(a.y0.max(a.y1)).min(caps.boundary_y - 1);
        }
        if p.frame == 0 || (caps.frames > 0 && p.frame > caps.frames.max(1)) {
            return Err(Error::InvalidParameter(format!(
                "frame {} out of range 1..={}",
                p.frame,
                caps.frames.max(1)
            )));
        }
        // Total travel of the holder (strip adapter: frames x pitch). Note: the LS-40
        // rejects windows taller than `boundary_y` (sense 05/26), so long areas must be tiled.
        let offset_px = (p.offset_mm / caps.unit_mm).round() as i64;
        let slot = (p.frame as i64 - 1) * caps.frame_offset as i64;
        // never shift before the strip start
        let shift = offset_px.max(-(slot + y0 as i64));
        let y0 = (slot + shift + y0 as i64) as u32;
        let y1 = (slot + shift + y1 as i64) as u32;
        let frame_y = 0u32;
        let width = (x1 + 1 - x0) / pitch_x;
        let height = (y1 + 1 - y0) / pitch_y;
        if width == 0 || height == 0 {
            return Err(Error::InvalidParameter("empty scan area".into()));
        }
        Ok(Geometry {
            pitch_x,
            pitch_y,
            res_x,
            res_y,
            x: x0,
            y: y0 + frame_y,
            width,
            height,
            real_width: width * pitch_x,
            real_height: height * pitch_y,
            slot_shift: shift,
        })
    }

    fn colors(&self, p: &ScanParams) -> Vec<u8> {
        // The LS-40 rejects a SCAN without all three colours (sense 05/26/02).
        let mut v = vec![COLOR_RED, COLOR_GREEN, COLOR_BLUE];
        if p.infrared {
            v.push(COLOR_IR);
        }
        v
    }

    fn device_bits(&self, bits: u8) -> u8 {
        bits.clamp(8, self.caps.max_bits.max(8))
    }

    /// Set up and start a scan (coolscan3's `cs3_scan`).
    fn start(
        &mut self,
        p: &ScanParams,
        g: &Geometry,
        kind: ScanKind,
        exposure: &Exposure,
    ) -> Result<()> {
        match self.wait_ready(true)? {
            Status::NoDocument => return Err(Error::NoDocument),
            _ => {}
        }
        // Frame table (always sent by coolscan3).
        let n = self.caps.frames.max(1);
        // Every slot shifted by the film offset, like coolscan3's "subframe". (Tested on
        // an LS-40: the slot *end* is mechanical, see workflow::scan_span.)
        let frames: Vec<(u32, u32, u32)> = (0..n)
            .map(|i| {
                let y0 = (i as i64 * self.caps.frame_offset as i64 + g.slot_shift).max(0) as u32;
                (
                    y0,
                    y0 + self.caps.frame_offset - 1,
                    self.caps.boundary_x - 1,
                )
            })
            .collect();
        debug!("frame table: {frames:?}");
        self.wait_ready(false)?;
        self.check(cmd::send_frame_table(&frames), 0)?;

        self.set_focus(self.focus_position)?;
        self.wait_ready(false)?;

        let colors = self.colors(p);
        if kind == ScanKind::Normal {
            let lut: Vec<u16> = (0..self.caps.lut_size).map(|i| i as u16).collect();
            for &c in &colors {
                self.check(cmd::send_lut(c, &lut), 0)?;
            }
        }
        let bits = self.device_bits(p.bits);
        let samples = if self.model.hw_multisample() {
            p.hw_samples.clamp(1, 16)
        } else {
            1
        };
        for &c in &colors {
            self.wait_ready(false)?;
            let w = Window {
                color: c,
                res_x: g.res_x as u16,
                res_y: g.res_y as u16,
                x: g.x,
                y: g.y,
                width: g.real_width,
                height: g.real_height,
                bits,
                samples,
                negative: p.hw_negative,
                kind,
                exposure: exposure.device(c),
            };
            self.check(cmd::set_window(self.model, &w), 0)?;
        }
        self.read_exposure()?;
        let r = self.t.command(&cmd::scan(&colors), 0)?;
        match r.sense.status() {
            Status::Ready => {}
            Status::Reissue => {
                debug!("re-issuing SCAN");
                self.check(cmd::scan(&colors), 0)?;
            }
            Status::NoDocument => return Err(Error::NoDocument),
            _ => return Err(Error::Sense(r.sense)),
        }
        Ok(())
    }

    /// GET WINDOW for R, G, B, returning the scanner's exposure values.
    pub fn read_exposure(&mut self) -> Result<Exposure> {
        self.wait_ready(true)?;
        let mut e = Exposure {
            multiplier: 1.0,
            ..Default::default()
        };
        for c in [COLOR_RED, COLOR_GREEN, COLOR_BLUE] {
            let (pkt, n) = cmd::get_window(c);
            let d = self.check(pkt, n)?;
            if d.len() >= 0x3a {
                let v = u32::from_be_bytes([d[0x36], d[0x37], d[0x38], d[0x39]]) as f64 / 100.0;
                match c {
                    COLOR_RED => e.r = v,
                    COLOR_GREEN => e.g = v,
                    _ => e.b = v,
                }
            }
        }
        debug!("scanner exposure: {e:?}");
        Ok(e)
    }

    /// Run the scanner's auto-exposure and return the computed exposures.
    pub fn auto_exposure(&mut self, p: &ScanParams, wb: bool) -> Result<Exposure> {
        let g = self.geometry(p)?;
        let kind = if wb {
            ScanKind::AutoExposureWb
        } else {
            ScanKind::AutoExposure
        };
        self.start(p, &g, kind, &p.exposure)?;
        let e = self.read_exposure()?;
        self.last_exposure = Some(e);
        info!("auto exposure: r={:.0} g={:.0} b={:.0}", e.r, e.g, e.b);
        Ok(e)
    }

    /// Software auto-exposure (see [`AutoExposure::Smart`]).
    pub fn smart_exposure(&mut self, p: &ScanParams) -> Result<Exposure> {
        const TARGET: f64 = 0.90;
        // measure without the analog gain: it is applied to the result
        let mut e = Exposure {
            multiplier: 1.0,
            gain: unity_gain(),
            ..p.exposure
        };
        e.r *= p.exposure.multiplier;
        e.g *= p.exposure.multiplier;
        e.b *= p.exposure.multiplier;
        let probe = ScanParams {
            dpi: (self.caps.res_x_max / 16).max(self.caps.res_x_min).max(90),
            bits: 12,
            infrared: false,
            hw_samples: 1,
            hw_negative: false,
            auto_exposure: AutoExposure::Off,
            focus: Focus::Keep,
            lines_per_read: p.lines_per_read,
            ..p.clone()
        };
        let g = self.geometry(&probe)?;
        for round in 0..4 {
            self.start(&probe, &g, ScanKind::Normal, &e)?;
            let img = self.read_image(&probe, &g, &mut |_| true)?;
            // inner region only (unless the user chose an explicit area)
            let (w, h) = (img.width as usize, img.height as usize);
            let (mx, my) = if p.area.is_some() {
                (0, 0)
            } else {
                (w / 10, h / 10)
            };
            let mut levels = [0.0f64; 3];
            let mut clipped = [0.0f64; 3];
            for c in 0..3u8 {
                let mut v: Vec<u16> = Vec::with_capacity(w * h);
                for y in my..h - my {
                    for x in mx..w - mx {
                        v.push(img.px(x as u32, y as u32, c));
                    }
                }
                v.sort_unstable();
                let n = v.len().max(1);
                levels[c as usize] = v[(n as f64 * 0.995) as usize % n] as f64 / 65535.0;
                clipped[c as usize] = v.iter().filter(|&&x| x >= 65000).count() as f64 / n as f64;
            }
            debug!("smart AE round {round}: exposure {e:?}, p99.5 {levels:?}, clipped {clipped:?}");
            let mut done = true;
            for c in 0..3 {
                let factor = if clipped[c] > 0.002 {
                    0.5 // clipped: we cannot measure, back off
                } else {
                    (TARGET / levels[c].max(1e-3)).clamp(0.05, 16.0)
                };
                if (factor - 1.0).abs() > 0.08 {
                    done = false;
                }
                match c {
                    0 => e.r *= factor,
                    1 => e.g *= factor,
                    _ => e.b *= factor,
                }
            }
            if done {
                break;
            }
        }
        // read back what the scanner actually accepts (it may clamp)
        self.last_exposure = Some(e);
        info!(
            "smart auto exposure: r={:.0} g={:.0} b={:.0}",
            e.r, e.g, e.b
        );
        Ok(e)
    }

    /// Perform a complete scan and return the image.
    pub fn scan(
        &mut self,
        p: &ScanParams,
        progress: &mut dyn FnMut(Progress) -> bool,
    ) -> Result<RawImage> {
        let g = self.geometry(p)?;
        debug!("geometry {g:?}");
        if !progress(Progress::Status("waiting for scanner")) {
            return Err(Error::Cancelled);
        }
        if self.wait_ready(true)? == Status::NoDocument {
            return Err(Error::NoDocument);
        }
        match p.focus {
            Focus::Keep => {}
            Focus::Manual(v) => self.focus_position = v,
            Focus::AutoCentre | Focus::AutoAt(..) => {
                progress(Progress::Status("focusing"));
                let (fx, fy) = match p.focus {
                    Focus::AutoAt(x, y) => (x, y + (p.frame - 1) * self.caps.frame_offset),
                    _ => (g.x + g.real_width / 2, g.y + g.real_height / 2),
                };
                self.autofocus_at(fx, fy)?;
            }
        }
        let mut exposure = p.exposure;
        if p.auto_exposure != AutoExposure::Off {
            if !progress(Progress::Status("measuring exposure")) {
                return Err(Error::Cancelled);
            }
            if p.auto_exposure == AutoExposure::Smart {
                exposure = Exposure {
                    gain: p.exposure.gain,
                    ..self.smart_exposure(p)?
                };
            } else {
                let e = self.auto_exposure(p, p.auto_exposure == AutoExposure::WhiteBalance)?;
                // coolscan3: exposure options become the AE result, multiplier reset to 1.
                exposure = Exposure {
                    multiplier: 1.0,
                    r: e.r,
                    g: e.g,
                    b: e.b,
                    gain: p.exposure.gain,
                };
            }
        }
        if !progress(Progress::Status("scanning")) {
            return Err(Error::Cancelled);
        }
        self.last_scan_exposure = Some(exposure);
        self.start(p, &g, ScanKind::Normal, &exposure)?;
        self.read_image(p, &g, progress)
    }

    fn read_image(
        &mut self,
        p: &ScanParams,
        g: &Geometry,
        progress: &mut dyn FnMut(Progress) -> bool,
    ) -> Result<RawImage> {
        let colors = self.colors(p).len();
        let bits = self.device_bits(p.bits);
        let bpp = if bits > 8 { 2 } else { 1 };
        let samples = if self.model.hw_multisample() {
            p.hw_samples.clamp(1, 16) as usize
        } else {
            1
        };
        let w = g.width as usize;
        let odd = if bpp == 1 && w % 2 == 1 && self.model.pads_odd_lines() {
            1
        } else {
            0
        };
        let line_bytes = (colors * w * bpp + colors * odd) * samples;
        let mut img = RawImage::new(g.width, g.height, colors as u8, g.res_x, g.res_y, bits);
        let lines_per_read = p.lines_per_read.clamp(1, 64) as usize;
        let mut y = 0usize;
        let h = g.height as usize;
        let scale = |v: u32| -> u16 {
            if bpp == 1 {
                (v * 257) as u16
            } else {
                // value has `bits` significant bits, right aligned
                let s = 16 - bits as u32;
                let v = v & ((1u32 << bits) - 1);
                ((v << s) | (v >> (bits as u32 - s).max(1).min(16))) as u16
            }
        };
        while y < h {
            let n = lines_per_read.min(h - y);
            self.wait_ready(false)?;
            let (c, len) = cmd::read((line_bytes * n) as u32);
            let r = self.t.command(&c, len)?;
            match r.sense.status() {
                Status::Ready | Status::Reissue => {}
                _ => return Err(Error::Sense(r.sense)),
            }
            if y == 0 {
                log::trace!(
                    "first READ ({} bytes): {:02x?}",
                    r.data.len(),
                    &r.data[..r.data.len().min(64)]
                );
                log::trace!(
                    "first READ, middle: {:02x?}",
                    &r.data[r.data.len() / 2..(r.data.len() / 2 + 64).min(r.data.len())]
                );
            }
            if r.data.len() < len {
                return Err(Error::Protocol(format!(
                    "short read: {} of {}",
                    r.data.len(),
                    len
                )));
            }
            for li in 0..n {
                let line = &r.data[li * line_bytes..(li + 1) * line_bytes];
                let row = img.row_mut((y + li) as u32);
                for x in 0..w {
                    for c in 0..colors {
                        let mut acc = 0u32;
                        for k in 0..samples {
                            let v = if bpp == 1 {
                                line[w * c + odd * (c + 1) + x + k * colors * w] as u32
                            } else {
                                let o = (w * c + x) * 2 + k * colors * w * 2;
                                u16::from_be_bytes([line[o], line[o + 1]]) as u32
                            };
                            acc += v;
                        }
                        let v = (acc + samples as u32 / 2) / samples as u32;
                        row[x * colors + c] = scale(v);
                    }
                }
            }
            y += n;
            if !progress(Progress::Lines {
                done: y as u32,
                total: h as u32,
            }) {
                // Abort: the scanner keeps the remaining data; a new SCAN resets it.
                warn!("scan cancelled at line {y}");
                return Err(Error::Cancelled);
            }
        }
        Ok(img)
    }

    /// Raw access for experiments (e.g. `ocs raw` command).
    pub fn raw_command(&mut self, packet: &[u8], data_in: usize) -> Result<(Vec<u8>, Sense)> {
        let r = self.t.command(packet, data_in)?;
        Ok((r.data, r.sense))
    }
}

impl Drop for Scanner {
    fn drop(&mut self) {
        if self.reserved {
            let _ = self.t.command(&cmd::release_unit(), 0);
        }
    }
}
