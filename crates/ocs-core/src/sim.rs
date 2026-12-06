//! A simulated Coolscan IV ED (LS-40), speaking the exact USB byte protocol.
//!
//! It lets the whole stack (framing, command encoding, geometry, AE, multi-frame
//! strips, IR dust removal...) be exercised without hardware. The "film" is a
//! procedurally generated colour-negative strip with an orange mask, frame gaps,
//! dust specks and a hair, which are opaque in infrared like real dust.

use std::collections::VecDeque;

use crate::error::{Error, Result};
use crate::protocol::{cdb_len, op, Window, COLOR_IR, WINDOW_DATA_LEN};
use crate::transport::{BulkPipe, NikonUsb, PHASE_IN, PHASE_OUT, PHASE_QUERY, PHASE_STATUS};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilmKind {
    ColorNegative,
    Slide,
    BlackAndWhite,
}

#[derive(Debug, Clone)]
pub struct SimConfig {
    pub film: FilmKind,
    /// Number of frames in the holder (1 = slide mount, 6 = SA-21 strip).
    pub frames: u32,
    pub loaded: bool,
    pub max_bits: u8,
    pub noise: f64,
    /// Frames actually exposed on the strip (the rest is unexposed film).
    pub exposed_frames: u32,
    /// Emulate the slot travel limit observed on real hardware.
    pub slot_travel_limit: bool,
    /// How far (max-res px) the film may travel past the slot end before stalling
    /// (≈60 px observed for slot 1 on a real LS-40).
    pub slot_overshoot: u32,
    /// Sideways landing error of the holder per slot, in max-res px (slot k is offset
    /// by k * this; ≈4 px seen between slots 2 and 3 on a real LS-40).
    pub slot_x_jitter: i32,
    /// Shift of the exposed pictures along the strip, in max-res pixels (real strips are
    /// rarely aligned with the holder slots).
    pub picture_shift: u32,
    /// Report the film adapter's VPD pages in page C1 (as the real scanner does).
    pub adapter_pages: bool,
    /// Longest exposure the lamp/CCD accepts (device units); longer requests are clamped,
    /// like a scanner that cannot expose a dense negative any longer.
    pub max_exposure: Option<u32>,
    /// Real pictures (positive luminance) shown instead of the synthetic scene, frame k
    /// using `pictures[k % len]`. Empty = synthetic scene.
    pub pictures: Vec<std::sync::Arc<SimPicture>>,
}

/// A grey picture (0..255) standing for the scene exposed on one frame.
#[derive(Debug)]
pub struct SimPicture {
    pub w: usize,
    pub h: usize,
    pub data: Vec<u8>,
}

impl SimPicture {
    /// Load a picture file, reduced to at most 1400 px on its long side, contrast-stretched.
    pub fn load(path: &std::path::Path) -> Option<SimPicture> {
        let g = image::open(path).ok()?.to_luma16();
        let (w, h) = (g.width() as usize, g.height() as usize);
        let f = (w.max(h) / 1400).max(1);
        let (nw, nh) = (w / f, h / f);
        let mut v = vec![0f32; nw * nh];
        for y in 0..nh {
            for x in 0..nw {
                let mut a = 0f32;
                for dy in 0..f {
                    for dx in 0..f {
                        a += g.get_pixel((x * f + dx) as u32, (y * f + dy) as u32).0[0] as f32;
                    }
                }
                v[y * nw + x] = a / (f * f) as f32;
            }
        }
        let mut sorted = v.clone();
        sorted.sort_by(|a, b| a.total_cmp(b));
        let lo = sorted[sorted.len() / 200];
        let hi = sorted[sorted.len() - 1 - sorted.len() / 200];
        let data = v
            .iter()
            .map(|&x| (((x - lo) / (hi - lo).max(1.0)).clamp(0.0, 1.0) * 255.0) as u8)
            .collect();
        Some(SimPicture { w: nw, h: nh, data })
    }

    /// Luminance 0..1 at `(u, v)`: `u` along the strip, `v` across it (both 0..1). A portrait
    /// picture lies sideways on the strip, like on real film.
    fn sample(&self, u: f64, v: f64) -> f64 {
        let (px, py) = if self.w >= self.h { (u, v) } else { (v, 1.0 - u) };
        let x = ((px * self.w as f64) as usize).min(self.w - 1);
        let y = ((py * self.h as f64) as usize).min(self.h - 1);
        self.data[y * self.w + x] as f64 / 255.0
    }
}

impl Default for SimConfig {
    fn default() -> Self {
        SimConfig {
            film: FilmKind::ColorNegative,
            frames: 6,
            loaded: true,
            max_bits: 14,
            noise: 0.002,
            exposed_frames: 6,
            slot_travel_limit: true,
            picture_shift: 0,
            slot_overshoot: 0,
            slot_x_jitter: 0,
            adapter_pages: true,
            max_exposure: None,
            pictures: Vec::new(),
        }
    }
}

const RES_MAX: u32 = 2900;
const RES_MIN: u32 = 290;
/// Across the film (~25.4 mm).
const BOUNDARY_X: u32 = 2900;
/// One frame window along the film (~37.6 mm).
const BOUNDARY_Y: u32 = 4300;
const FRAME_OFFSET: u32 = 4351;
const EXPOSURE_REF: f64 = 120000.0;

pub struct SimDevice {
    cfg: SimConfig,
    cdb: Option<Vec<u8>>,
    phase_pending: Option<u8>,
    out_queue: VecDeque<u8>,
    sense: [u8; 4],
    windows: [Option<Window>; 10],
    exposure: [f64; 10],
    focus: u32,
    pending_vendor: Option<(u8, Vec<u8>)>,
    busy_ticks: u32,
    scan_colors: Vec<u8>,
    scan_line: u32,
    rng: u64,
    pub log: Vec<String>,
}

impl SimDevice {
    /// Bytes queued on the IN pipe.
    pub fn pending(&self) -> usize {
        self.out_queue.len()
    }

    pub fn new(cfg: SimConfig) -> Self {
        SimDevice {
            cfg,
            cdb: None,
            phase_pending: None,
            out_queue: VecDeque::new(),
            sense: [0; 4],
            windows: Default::default(),
            exposure: [EXPOSURE_REF; 10],
            focus: 0,
            pending_vendor: None,
            busy_ticks: 0,
            scan_colors: vec![],
            scan_line: 0,
            rng: 0x1234_5678_9abc_def0,
            log: vec![],
        }
    }

    fn noise(&mut self) -> f64 {
        // xorshift64*
        self.rng ^= self.rng >> 12;
        self.rng ^= self.rng << 25;
        self.rng ^= self.rng >> 27;
        let v = self.rng.wrapping_mul(0x2545_f491_4f6c_dd1d);
        (v >> 11) as f64 / (1u64 << 53) as f64 - 0.5
    }

    fn set_sense(&mut self, key: u8, asc: u8, ascq: u8) {
        self.sense = [key, asc, ascq, 0];
    }

    fn data_out_len(cdb: &[u8]) -> usize {
        match cdb[0] {
            op::MODE_SELECT | op::SCAN => cdb[4] as usize,
            op::SET_WINDOW | op::SEND | op::VENDOR_SET => {
                ((cdb[6] as usize) << 16) | ((cdb[7] as usize) << 8) | cdb[8] as usize
            }
            _ => 0,
        }
    }

    fn data_in_len(cdb: &[u8]) -> usize {
        match cdb[0] {
            op::INQUIRY => cdb[4] as usize,
            op::GET_WINDOW | op::READ | op::VENDOR_GET => {
                ((cdb[6] as usize) << 16) | ((cdb[7] as usize) << 8) | cdb[8] as usize
            }
            _ => 0,
        }
    }

    /// Film transmittance (0..1) for channel `c` (0=R,1=G,2=B,3=IR) at absolute device coordinates.
    pub fn transmittance(&self, c: usize, x: f64, y: f64) -> f64 {
        let y = y - self.cfg.picture_shift as f64;
        let frame = (y / FRAME_OFFSET as f64).floor();
        let fy = y - frame * FRAME_OFFSET as f64; // within frame pitch
        let nframes = self.cfg.frames.max(1) as f64;
        // Outside the strip: holder is opaque.
        if frame < 0.0 || frame >= nframes || x < 40.0 || x > BOUNDARY_X as f64 - 40.0 {
            return 0.01;
        }
        // Image area of each frame: 36 x 24 mm => leaves a ~2mm unexposed gap.
        let in_image = fy > 120.0
            && fy < 120.0 + 4100.0
            && x > 140.0
            && x < BOUNDARY_X as f64 - 140.0
            && (frame as u32) < self.cfg.exposed_frames;
        // Scene luminance 0..1 (simple synthetic picture differing per frame).
        let scene = |c: usize| -> f64 {
            if !in_image {
                return 0.0;
            }
            let u = (x - 140.0) / (BOUNDARY_X as f64 - 280.0);
            let v = (fy - 120.0) / 4100.0;
            if !self.cfg.pictures.is_empty() {
                let pic = &self.cfg.pictures[frame as usize % self.cfg.pictures.len()];
                // film width runs along x, the strip along y
                return pic.sample(v, 1.0 - u);
            }
            let f = frame + 1.0;
            let sky = (1.0 - v) * 0.8;
            let sun = (-(((u - 0.3 * f / 3.0).powi(2) + (v - 0.3).powi(2)) / 0.01)).exp();
            let ground = if v > 0.6 {
                0.35 + 0.15 * ((u * 40.0 * f).sin() * 0.5 + 0.5)
            } else {
                0.0
            };
            let tint = match c {
                0 => 0.9 + 0.1 * (f * 0.7).sin(),
                1 => 0.8,
                _ => 0.6 + 0.4 * v,
            };
            ((sky + ground) * tint + sun).clamp(0.0, 1.0)
        };
        // real pictures come without the synthetic dust and hair
        let dust = if self.cfg.pictures.is_empty() { self.dust(x, y) } else { 1.0 };
        if c == 3 {
            // Dyes are transparent in IR; dust and the hair are not.
            return (0.92 * dust).max(0.005);
        }
        let t = match self.cfg.film {
            FilmKind::ColorNegative => {
                let mask = [0.85, 0.55, 0.30][c];
                // negative: density grows with scene luminance
                let density = 1.6 * scene(c);
                mask * 10f64.powf(-density)
            }
            FilmKind::Slide => {
                let s = scene(c);
                if in_image {
                    0.02 + 0.93 * s
                } else {
                    0.003
                }
            }
            FilmKind::BlackAndWhite => {
                let l = (scene(0) + scene(1) + scene(2)) / 3.0;
                0.9 * 10f64.powf(-1.8 * l)
            }
        };
        let ir_block = if self.cfg.film == FilmKind::BlackAndWhite {
            1.0
        } else {
            1.0
        };
        t * dust * ir_block
    }

    /// Dust specks and a hair: multiplicative transmittance 0..1.
    fn dust(&self, x: f64, y: f64) -> f64 {
        let specks: [(f64, f64, f64); 6] = [
            (700.0, 900.0, 9.0),
            (1800.0, 2500.0, 14.0),
            (1200.0, 5600.0, 7.0),
            (2300.0, 3500.0, 5.0),
            (900.0, 9000.0, 11.0),
            (1500.0, 14000.0, 8.0),
        ];
        let mut t: f64 = 1.0;
        for (sx, sy, r) in specks {
            let d = ((x - sx).powi(2) + (y - sy).powi(2)).sqrt();
            if d < r {
                t = t.min(0.05);
            } else if d < r + 2.0 {
                t = t.min(0.05 + 0.95 * (d - r) / 2.0);
            }
        }
        // A hair: curved line across the first frame.
        let hx = 400.0 + 0.5 * y + 120.0 * (y / 300.0).sin();
        if y > 300.0 && y < 3000.0 && (x - hx).abs() < 2.5 {
            t = t.min(0.15);
        }
        t
    }

    fn execute(&mut self, cdb: &[u8], data: &[u8]) {
        self.set_sense(0, 0, 0);
        let opc = cdb[0];
        let loading = opc == op::EXECUTE && matches!(self.pending_vendor, Some((0xd1, _)));
        let needs_doc = matches!(opc, op::SCAN | op::READ | op::EXECUTE) && !loading;
        if needs_doc && !self.cfg.loaded {
            self.set_sense(2, 0x3a, 0);
            return;
        }
        match opc {
            op::TEST_UNIT_READY => {
                if self.busy_ticks > 0 {
                    self.busy_ticks -= 1;
                    self.set_sense(2, 0x04, 0x01);
                } else if !self.cfg.loaded {
                    self.set_sense(2, 0x3a, 0);
                }
            }
            op::INQUIRY => {
                let alloc = cdb[4] as usize;
                let resp = if cdb[1] & 1 == 0 {
                    self.std_inquiry()
                } else {
                    self.vpd_page(cdb[2])
                };
                let mut r = resp;
                r.resize(alloc, 0);
                self.out_queue.extend(r);
            }
            op::MODE_SELECT | op::RESERVE_UNIT | op::RELEASE_UNIT => {}
            op::SEND => {
                // LUT (03) or frame table (88): accept.
                if cdb[2] != 0x03 && cdb[2] != 0x88 {
                    self.set_sense(5, 0x24, 0);
                }
            }
            op::SET_WINDOW => {
                if let Some(w) = Window::decode(data) {
                    let c = w.color as usize;
                    if c < 10 {
                        if c != COLOR_IR as usize {
                            let e = match self.cfg.max_exposure {
                                Some(m) => w.exposure.min(m),
                                None => w.exposure,
                            };
                            self.exposure[c] = e as f64;
                        }
                        self.windows[c] = Some(w);
                    }
                } else {
                    self.set_sense(5, 0x26, 0);
                }
            }
            op::GET_WINDOW => {
                let c = cdb[5] as usize;
                let len = Self::data_in_len(cdb);
                let mut r = match self.windows.get(c).cloned().flatten() {
                    Some(mut w) => {
                        if c != COLOR_IR as usize {
                            w.exposure = self.exposure[c] as u32;
                        }
                        w.encode()
                    }
                    None => vec![0; WINDOW_DATA_LEN],
                };
                r.resize(len, 0);
                self.out_queue.extend(r);
            }
            op::SCAN => {
                self.scan_colors = data.to_vec();
                self.scan_line = 0;
                let w = self
                    .scan_colors
                    .first()
                    .and_then(|&c| self.windows.get(c as usize).cloned().flatten());
                if let Some(w) = w {
                    match w.kind {
                        crate::protocol::ScanKind::AutoExposure
                        | crate::protocol::ScanKind::AutoExposureWb => {
                            self.auto_expose(
                                &w,
                                w.kind == crate::protocol::ScanKind::AutoExposureWb,
                            );
                        }
                        _ => {}
                    }
                }
                self.busy_ticks = 1;
            }
            op::READ if cdb[2] == 0x8f => {
                // Frame table (read by Nikon Scan): header + 8 bytes per holder slot.
                let len = Self::data_in_len(cdb);
                let n = self.cfg.frames as usize;
                let mut r = vec![0u8; 4 + 8 * n];
                r[0..2].copy_from_slice(&((8 * n + 2) as u16).to_be_bytes());
                r[2] = n as u8;
                for k in 0..n {
                    let pos = k as u32 * FRAME_OFFSET;
                    r[4 + 8 * k..8 + 8 * k].copy_from_slice(&pos.to_be_bytes());
                }
                r.resize(len, 0);
                self.out_queue.extend(r);
            }
            op::READ if cdb[2] != 0 => {
                // other data type codes (e.g. 0x8e, read by Nikon Scan): not modelled
                let len = Self::data_in_len(cdb);
                self.out_queue.extend(vec![0u8; len]);
            }
            op::READ => {
                let len = Self::data_in_len(cdb);
                let data = self.read_lines(len);
                self.out_queue.extend(data);
            }
            op::VENDOR_SET => {
                self.pending_vendor = Some((cdb[2], data.to_vec()));
            }
            op::VENDOR_GET => {
                let len = Self::data_in_len(cdb);
                let mut r = vec![0u8; len];
                if cdb[2] == 0xc1 && len >= 5 {
                    r[1..5].copy_from_slice(&self.focus.to_be_bytes());
                }
                self.out_queue.extend(r);
            }
            op::EXECUTE => match self.pending_vendor.take() {
                Some((0xa0, _)) => {
                    self.focus = 287;
                    self.busy_ticks = 2;
                }
                Some((0xc1, d)) if d.len() >= 5 => {
                    self.focus = u32::from_be_bytes([d[1], d[2], d[3], d[4]]);
                }
                Some((0xd0, _)) => {
                    self.cfg.loaded = false;
                }
                Some((0xd1, _)) => {
                    self.cfg.loaded = true;
                    self.busy_ticks = 1;
                }
                Some(_) => {}
                None => self.set_sense(5, 0x2c, 0),
            },
            _ => self.set_sense(5, 0x20, 0),
        }
    }

    fn std_inquiry(&self) -> Vec<u8> {
        let mut r = vec![0u8; 36];
        r[0] = 0x06; // scanner device
        r[4] = 31;
        r[8..16].copy_from_slice(b"Nikon   ");
        r[16..32].copy_from_slice(b"LS-40 ED        ");
        r[32..36].copy_from_slice(b"1.02");
        r
    }

    /// Vital product data page `page` (`12 01 page …`). Page 00 lists the pages, like the
    /// real LS-40 (minus the undocumented D1/E1/F0/F8/E2/FB/FC); pages 01–61 hold the ASCII
    /// name of an object (01 = film adapter).
    fn vpd_page(&self, page: u8) -> Vec<u8> {
        let name: &[u8] = match page {
            0xc1 => return self.page_c1(),
            0x00 => {
                let list = [0x00, 0x01, 0x40, 0x41, 0x46, 0x50, 0x51, 0x60, 0x61, 0xc1];
                let mut r = vec![0x06, 0x00, 0x00, list.len() as u8];
                r.extend(list);
                return r;
            }
            0x01 => match self.cfg.frames {
                0 => b"",
                1 => b"Mount",
                _ => b"6Strip",
            },
            0x40 => b"SCAN Motor",
            0x41 => b"AF Motor",
            0x46 => b"6SA_OBJECT",
            0x50 => b"DA_COARSE",
            0x51 => b"DA_FINE",
            0x60 => b"EXP_TIME",
            0x61 => b"GAIN",
            _ => b"",
        };
        let mut r = vec![0x06, page, 0x00, 0x00, 0x00];
        r.extend(name);
        r.push(0);
        r[3] = (r.len() - 4) as u8;
        r
    }

    fn page_c1(&self) -> Vec<u8> {
        let mut r = vec![0u8; 0x60];
        r[1] = 0xc1;
        r[3] = (0x60 - 4) as u8;
        let put16 = |r: &mut Vec<u8>, o: usize, v: u32| {
            r[o..o + 2].copy_from_slice(&(v as u16).to_be_bytes())
        };
        let put32 =
            |r: &mut Vec<u8>, o: usize, v: u32| r[o..o + 4].copy_from_slice(&v.to_be_bytes());
        // VPD pages holding the film adapter name and the adapter object
        if self.cfg.adapter_pages {
            r[0x0e] = 0x01;
            r[0x0f] = 0x46;
        }
        put16(&mut r, 0x12, RES_MAX);
        put16(&mut r, 0x14, RES_MAX);
        put16(&mut r, 0x16, RES_MIN);
        put32(&mut r, 0x24, BOUNDARY_X);
        put16(&mut r, 0x28, RES_MAX);
        put16(&mut r, 0x2a, RES_MAX);
        put16(&mut r, 0x2c, RES_MIN);
        put32(&mut r, 0x3a, BOUNDARY_Y);
        r[0x4b] = self.cfg.frames as u8;
        put16(&mut r, 0x4c, 0);
        put16(&mut r, 0x4e, 500);
        r[0x52] = self.cfg.max_bits;
        r
    }

    fn auto_expose(&mut self, w: &Window, wb: bool) {
        // Find the brightest transmittance in the window (sampled), then expose so it reaches 92%.
        let mut maxt = [0.0f64; 3];
        let steps = 40;
        for j in 0..steps {
            for i in 0..steps {
                let x = w.x as f64 + w.width as f64 * (i as f64 + 0.5) / steps as f64;
                let y = w.y as f64 + w.height as f64 * (j as f64 + 0.5) / steps as f64;
                for (c, m) in maxt.iter_mut().enumerate() {
                    *m = m.max(self.transmittance(c, x, y));
                }
            }
        }
        let target = 0.92;
        if wb {
            for c in 0..3 {
                self.exposure[c + 1] =
                    (EXPOSURE_REF * target / maxt[c].max(1e-3)).min(EXPOSURE_REF * 40.0);
            }
        } else {
            let m = maxt.iter().cloned().fold(0.0, f64::max).max(1e-3);
            for c in 0..3 {
                self.exposure[c + 1] = EXPOSURE_REF * target / m;
            }
        }
    }

    fn read_lines(&mut self, len: usize) -> Vec<u8> {
        let Some(w) = self
            .scan_colors
            .first()
            .and_then(|&c| self.windows.get(c as usize).cloned().flatten())
        else {
            return vec![0; len];
        };
        let pitch_x = (RES_MAX / w.res_x as u32).max(1);
        let pitch_y = (RES_MAX / w.res_y as u32).max(1);
        let lw = (w.width / pitch_x) as usize;
        let colors = self.scan_colors.len();
        let bpp = if w.bits > 8 { 2 } else { 1 };
        let samples = w.samples.max(1) as usize;
        let odd = if bpp == 1 && lw % 2 == 1 { 1 } else { 0 };
        let line_bytes = (colors * lw * bpp + colors * odd) * samples;
        let maxv = ((1u32 << w.bits) - 1) as f64;
        let mut out = Vec::with_capacity(len);
        while out.len() + line_bytes <= len {
            let mut y = w.y as f64 + (self.scan_line * pitch_y) as f64 + pitch_y as f64 / 2.0;
            // Like the real LS-40 + SA-21: the film never travels past the end of the
            // holder slot in which the window starts; the sensor keeps reading that line.
            if self.cfg.slot_travel_limit {
                let slot_end = ((w.y / FRAME_OFFSET) + 1) * FRAME_OFFSET + self.cfg.slot_overshoot;
                y = y.min(slot_end as f64 - 0.5);
            }
            let mut line = vec![0u8; line_bytes];
            for k in 0..samples {
                for (ci, &color) in self.scan_colors.clone().iter().enumerate() {
                    let ch = match color {
                        1 => 0,
                        2 => 1,
                        3 => 2,
                        _ => 3,
                    };
                    let exp = if ch == 3 {
                        EXPOSURE_REF
                    } else {
                        self.exposure[color as usize]
                    };
                    let slot = (w.y / FRAME_OFFSET) as i32;
                    let jitter = (slot * self.cfg.slot_x_jitter) as f64;
                    for x in 0..lw {
                        let xx = w.x as f64
                            + (x as u32 * pitch_x) as f64
                            + pitch_x as f64 / 2.0
                            + jitter;
                        let t = self.transmittance(ch, xx, y);
                        let mut v = (t * exp / EXPOSURE_REF + self.noise() * self.cfg.noise)
                            .clamp(0.0, 1.0);
                        if w.negative && ch != 3 {
                            v = 1.0 - v;
                        }
                        let q = (v * maxv).round() as u32;
                        if bpp == 1 {
                            line[lw * ci + odd * (ci + 1) + x + k * colors * lw] = q as u8;
                        } else {
                            let o = (lw * ci + x) * 2 + k * colors * lw * 2;
                            line[o..o + 2].copy_from_slice(&(q as u16).to_be_bytes());
                        }
                    }
                }
            }
            out.extend(line);
            self.scan_line += 1;
        }
        out.resize(len, 0);
        out
    }
}

impl BulkPipe for SimDevice {
    fn write(&mut self, data: &[u8]) -> Result<()> {
        if let Some(phase) = self.phase_pending.take() {
            // data-out phase
            if phase != PHASE_OUT {
                return Err(Error::Protocol("sim: unexpected data write".into()));
            }
            let cdb = self.cdb.take().unwrap();
            if data.len() != Self::data_out_len(&cdb) {
                return Err(Error::Protocol(format!(
                    "sim: command {:#04x} declared {} data bytes but {} were sent",
                    cdb[0],
                    Self::data_out_len(&cdb),
                    data.len()
                )));
            }
            self.execute(&cdb, data);
            self.out_queue.extend(self.status_bytes());
            return Ok(());
        }
        if data == [crate::transport::STATUS_REQUEST] && self.cdb.is_none() {
            // Nikon-style status request: status is already queued.
            return Ok(());
        }
        if data == [PHASE_QUERY] && self.cdb.is_some() {
            let cdb = self.cdb.clone().unwrap();
            let phase = if Self::data_out_len(&cdb) > 0 {
                PHASE_OUT
            } else if Self::data_in_len(&cdb) > 0 {
                PHASE_IN
            } else {
                PHASE_STATUS
            };
            self.out_queue.push_back(phase);
            if phase == PHASE_OUT {
                self.phase_pending = Some(PHASE_OUT);
            } else {
                let cdb = self.cdb.take().unwrap();
                self.execute(&cdb, &[]);
                self.out_queue.extend(self.status_bytes());
            }
            return Ok(());
        }
        let n = cdb_len(data[0])
            .ok_or_else(|| Error::Protocol(format!("sim: unknown opcode {:#x}", data[0])))?;
        if data.len() != n {
            return Err(Error::Protocol("sim: CDB length mismatch".into()));
        }
        self.log.push(format!("{:02x?}", data));
        self.cdb = Some(data.to_vec());
        Ok(())
    }

    fn read(&mut self, len: usize) -> Result<Vec<u8>> {
        if self.out_queue.len() < len {
            return Err(Error::Timeout);
        }
        Ok(self.out_queue.drain(..len).collect())
    }

    fn describe(&self) -> String {
        format!(
            "simulated LS-40 ({:?}, {} frames)",
            self.cfg.film, self.cfg.frames
        )
    }
}

impl SimDevice {
    fn status_bytes(&self) -> [u8; 8] {
        [
            0,
            self.sense[0],
            self.sense[1],
            self.sense[2],
            self.sense[3],
            0,
            0,
            0,
        ]
    }
}

pub fn open_sim(cfg: SimConfig) -> NikonUsb<SimDevice> {
    NikonUsb::new(SimDevice::new(cfg))
}
