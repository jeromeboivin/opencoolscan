//! Nikon Coolscan SCSI-like command set.
//!
//! Based on the SANE `coolscan3` backend and on observation of the scanner's USB traffic,
//! and documented in `docs/PROTOCOL.md`.

use std::fmt;

/// Colour channel identifiers used in SET WINDOW / SEND LUT / SCAN.
pub const COLOR_RED: u8 = 1;
pub const COLOR_GREEN: u8 = 2;
pub const COLOR_BLUE: u8 = 3;
pub const COLOR_IR: u8 = 9;
pub const COLORS_RGBI: [u8; 4] = [COLOR_RED, COLOR_GREEN, COLOR_BLUE, COLOR_IR];

/// SCSI operation codes understood by the scanner.
pub mod op {
    pub const TEST_UNIT_READY: u8 = 0x00;
    pub const INQUIRY: u8 = 0x12;
    pub const MODE_SELECT: u8 = 0x15;
    pub const RESERVE_UNIT: u8 = 0x16;
    pub const RELEASE_UNIT: u8 = 0x17;
    pub const MODE_SENSE: u8 = 0x1a;
    pub const SCAN: u8 = 0x1b;
    pub const RECEIVE_DIAGNOSTIC: u8 = 0x1c;
    pub const SEND_DIAGNOSTIC: u8 = 0x1d;
    pub const SET_WINDOW: u8 = 0x24;
    pub const GET_WINDOW: u8 = 0x25;
    pub const READ: u8 = 0x28;
    pub const SEND: u8 = 0x2a;
    pub const VENDOR_C0: u8 = 0xc0;
    /// "Execute" the operation previously set up with E0.
    pub const EXECUTE: u8 = 0xc1;
    /// Vendor "set parameter/operation" (data out).
    pub const VENDOR_SET: u8 = 0xe0;
    /// Vendor "get parameter" (data in).
    pub const VENDOR_GET: u8 = 0xe1;
}

/// Sub-operations of the vendor E0/E1 commands .
pub mod vendor {
    /// Autofocus at a point (E0, 9 bytes: 0, x BE32, y BE32).
    pub const AUTOFOCUS: u8 = 0xa0;
    /// Focus position (E0 set / E1 read, 9 or 13 bytes).
    pub const FOCUS: u8 = 0xc1;
    /// Eject film holder / strip.
    pub const EJECT: u8 = 0xd0;
    /// Load film holder / feed strip.
    pub const LOAD: u8 = 0xd1;
}

/// CDB length for an opcode, as encoded in the coolscan3 backend.
pub fn cdb_len(opcode: u8) -> Option<usize> {
    match opcode {
        0x00 | 0x12 | 0x15 | 0x16 | 0x17 | 0x1a | 0x1b | 0x1c | 0x1d | 0xc0 | 0xc1 => Some(6),
        0x24 | 0x25 | 0x28 | 0x2a | 0xe0 | 0xe1 => Some(10),
        _ => None,
    }
}

/// Status condition derived from the 8 status bytes returned after each command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Sense {
    pub key: u8,
    pub asc: u8,
    pub ascq: u8,
    pub extra: u8,
}

impl fmt::Display for Sense {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:02x}-{:02x}-{:02x}-{:02x}",
            self.key, self.asc, self.ascq, self.extra
        )?;
        if let Some(d) = self.describe() {
            write!(f, " ({d})")?;
        }
        Ok(())
    }
}

/// Interpreted status, mirrors coolscan3's CS3_STATUS_* bit flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Ready,
    /// Scanner is busy (lens moving, lamp warming up, ...).
    Processing,
    /// No film holder / slide in the scanner.
    NoDocument,
    /// Command must be re-issued (seen after SCAN on some models).
    Reissue,
    Error,
}

impl Sense {
    pub fn from_status_bytes(b: &[u8; 8]) -> Self {
        Sense {
            key: b[1] & 0x0f,
            asc: b[2],
            ascq: b[3],
            extra: b[4],
        }
    }

    pub fn status(&self) -> Status {
        match self.key {
            0 => Status::Ready,
            2 => match self.asc {
                0x04 => Status::Processing,
                0x3a => Status::NoDocument,
                _ => Status::Error,
            },
            9 => {
                if self.asc == 0x80 && (self.ascq == 0x06 || self.ascq == 0x07) {
                    Status::Reissue
                } else {
                    // Vendor specific informational conditions; coolscan3 treats them as OK.
                    Status::Ready
                }
            }
            _ => Status::Error,
        }
    }

    pub fn describe(&self) -> Option<&'static str> {
        Some(match (self.key, self.asc) {
            (0, _) => return None,
            (2, 0x04) => "becoming ready / busy",
            (2, 0x3a) => "medium not present",
            (2, _) => "not ready",
            (3, _) => "medium error",
            (4, _) => "hardware error",
            (5, 0x20) => "invalid command",
            (5, 0x24) => "invalid field in CDB",
            (5, 0x26) => "invalid field in parameter list",
            (5, _) => "illegal request",
            (6, _) => "unit attention",
            (9, _) => "vendor specific",
            (0xb, _) => "aborted command",
            _ => "unknown",
        })
    }
}

/// Small helper to build CDB + data-out buffers, like coolscan3's `cs3_parse_cmd`/`cs3_pack_byte`.
#[derive(Debug, Clone, Default)]
pub struct Packet {
    pub bytes: Vec<u8>,
}

impl Packet {
    pub fn new() -> Self {
        Packet {
            bytes: Vec::with_capacity(64),
        }
    }
    pub fn hex(mut self, s: &str) -> Self {
        for tok in s.split_whitespace() {
            self.bytes
                .push(u8::from_str_radix(tok, 16).expect("bad hex literal"));
        }
        self
    }
    pub fn u8(mut self, v: u8) -> Self {
        self.bytes.push(v);
        self
    }
    pub fn be16(mut self, v: u16) -> Self {
        self.bytes.extend_from_slice(&v.to_be_bytes());
        self
    }
    pub fn be24(mut self, v: u32) -> Self {
        let b = v.to_be_bytes();
        self.bytes.extend_from_slice(&b[1..]);
        self
    }
    pub fn be32(mut self, v: u32) -> Self {
        self.bytes.extend_from_slice(&v.to_be_bytes());
        self
    }
    pub fn zeros(mut self, n: usize) -> Self {
        self.bytes.resize(self.bytes.len() + n, 0);
        self
    }
    pub fn build(self) -> Vec<u8> {
        self.bytes
    }
}

/// Known Nikon scanner models (coolscan3 type numbers).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Model {
    Ls30,
    Ls40,
    Ls50,
    Ls2000,
    Ls4000,
    Ls5000,
    Ls8000,
}

impl Model {
    pub fn from_product(product: &str) -> Option<Model> {
        let p = product.trim();
        Some(match p {
            "COOLSCANIII" => Model::Ls30,
            "LS-40 ED" => Model::Ls40,
            "LS-50 ED" => Model::Ls50,
            "LS-2000" => Model::Ls2000,
            "LS-4000 ED" => Model::Ls4000,
            "LS-5000 ED" => Model::Ls5000,
            "LS-8000 ED" => Model::Ls8000,
            _ => return None,
        })
    }

    pub fn name(&self) -> &'static str {
        match self {
            Model::Ls30 => "Coolscan III (LS-30)",
            Model::Ls40 => "Coolscan IV ED (LS-40)",
            Model::Ls50 => "Coolscan V ED (LS-50)",
            Model::Ls2000 => "Super Coolscan 2000 (LS-2000)",
            Model::Ls4000 => "Super Coolscan 4000 ED (LS-4000)",
            Model::Ls5000 => "Super Coolscan 5000 ED (LS-5000)",
            Model::Ls8000 => "Super Coolscan 8000 ED (LS-8000)",
        }
    }

    /// SET WINDOW control byte 0x80 is used by the newer USB models.
    pub fn set_window_control(&self) -> u8 {
        match self {
            Model::Ls40 | Model::Ls50 | Model::Ls4000 | Model::Ls5000 => 0x80,
            _ => 0x00,
        }
    }

    /// Whether the model pads odd-width 8-bit lines with one byte per colour plane.
    pub fn pads_odd_lines(&self) -> bool {
        !matches!(self, Model::Ls30 | Model::Ls2000)
    }

    /// Models that always report per-colour exposure for 3 colours.
    pub fn exposure_always_rgb(&self) -> bool {
        matches!(self, Model::Ls50 | Model::Ls5000)
    }

    /// Hardware multi-sampling support (window byte 0x2a). The LS-40 lacks it
    /// (Nikon Scan only exposes it for LS-50/5000/4000/8000), so OpenCoolScan
    /// falls back to host-side multi-pass averaging there.
    pub fn hw_multisample(&self) -> bool {
        matches!(
            self,
            Model::Ls50 | Model::Ls5000 | Model::Ls4000 | Model::Ls8000
        )
    }
}

/// Standard INQUIRY data.
#[derive(Debug, Clone)]
pub struct Inquiry {
    pub vendor: String,
    pub product: String,
    pub revision: String,
}

impl Inquiry {
    pub fn parse(d: &[u8]) -> Option<Self> {
        if d.len() < 36 {
            return None;
        }
        let s = |r: std::ops::Range<usize>| String::from_utf8_lossy(&d[r]).trim_end().to_string();
        Some(Inquiry {
            vendor: s(8..16),
            product: s(16..32),
            revision: s(32..36),
        })
    }
}

/// Scanner capabilities, from vital product data page 0xC1.
#[derive(Debug, Clone, PartialEq)]
pub struct Capabilities {
    pub max_bits: u8,
    pub lut_size: u32,
    pub res_x_default: u32,
    pub res_x_max: u32,
    pub res_x_min: u32,
    pub res_y_default: u32,
    pub res_y_max: u32,
    pub res_y_min: u32,
    /// Scan area width in max-resolution pixels.
    pub boundary_x: u32,
    /// Scan area height (whole holder travel) in max-resolution pixels.
    pub boundary_y: u32,
    /// Number of frames the current holder offers (1 = slide/single, 6 = strip adapter).
    pub frames: u32,
    pub focus_min: u32,
    pub focus_max: u32,
    /// Pitch between frames in max-resolution pixels (1.5 inch).
    pub frame_offset: u32,
    /// Size of one max-resolution pixel in millimetres.
    pub unit_mm: f64,
}

impl Capabilities {
    pub fn parse(d: &[u8]) -> Option<Self> {
        if d.len() < 0x53 {
            return None;
        }
        let be16 = |o: usize| u16::from_be_bytes([d[o], d[o + 1]]) as u32;
        let be32 = |o: usize| u32::from_be_bytes([d[o], d[o + 1], d[o + 2], d[o + 3]]);
        let max_bits = d[0x52];
        let res_x_max = be16(0x14);
        let res_y_max = be16(0x2a);
        Some(Capabilities {
            max_bits,
            lut_size: 1u32 << max_bits.min(16),
            res_x_default: be16(0x12),
            res_x_max,
            res_x_min: be16(0x16),
            res_y_default: be16(0x28),
            res_y_max,
            res_y_min: be16(0x2c),
            boundary_x: be32(0x24),
            boundary_y: be32(0x3a),
            frames: d[0x4b] as u32,
            focus_min: be16(0x4c),
            focus_max: be16(0x4e),
            frame_offset: (res_y_max as f64 * 1.5 + 1.0) as u32,
            unit_mm: 25.4 / res_x_max.max(1) as f64,
        })
    }

    /// Resolutions the scanner accepts: integer fractions of the max resolution.
    pub fn resolutions(&self) -> Vec<u32> {
        let n = (self.res_x_max / self.res_x_min.max(1)).max(1);
        (1..=n).map(|d| self.res_x_max / d).collect()
    }
}

/// Scan types for the window descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanKind {
    Normal,
    AutoExposure,
    AutoExposureWb,
}

impl ScanKind {
    fn code(self) -> u8 {
        match self {
            ScanKind::Normal => 0x01,
            ScanKind::AutoExposure => 0x20,
            ScanKind::AutoExposureWb => 0x40,
        }
    }
}

/// One SET WINDOW descriptor (one per colour channel).
#[derive(Debug, Clone, PartialEq)]
pub struct Window {
    pub color: u8,
    pub res_x: u16,
    pub res_y: u16,
    /// Offsets and size in max-resolution pixels.
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub bits: u8,
    pub samples: u8,
    pub negative: bool,
    pub kind: ScanKind,
    /// Exposure in units of 10 ns (ignored for IR).
    pub exposure: u32,
}

pub const WINDOW_DESC_LEN: usize = 0x32;
pub const WINDOW_DATA_LEN: usize = 8 + WINDOW_DESC_LEN;

impl Window {
    /// The 58-byte data-out block for SET WINDOW.
    pub fn encode(&self) -> Vec<u8> {
        let mut p = Packet::new()
            .hex("00 00 00 00 00 00 00 32")
            .u8(self.color)
            .u8(0)
            .be16(self.res_x)
            .be16(self.res_y)
            .be32(self.x)
            .be32(self.y)
            .be32(self.width)
            .be32(self.height)
            .zeros(3) // brightness, threshold, contrast
            .u8(5) // image composition: multi-level RGB
            .u8(self.bits)
            .zeros(13)
            .u8(((self.samples.max(1) - 1) & 0x0f) << 4)
            .u8(0x80 | if self.negative { 0 } else { 1 })
            .u8(self.kind.code())
            .u8(if self.samples <= 1 { 0x02 } else { 0x10 })
            .u8(0x02)
            .u8(0xff);
        p = if self.color == COLOR_IR {
            p.zeros(4)
        } else {
            p.be32(self.exposure)
        };
        let v = p.build();
        debug_assert_eq!(v.len(), WINDOW_DATA_LEN);
        v
    }

    pub fn decode(d: &[u8]) -> Option<Window> {
        if d.len() < WINDOW_DATA_LEN {
            return None;
        }
        let w = &d[8..];
        let be16 = |o: usize| u16::from_be_bytes([w[o], w[o + 1]]);
        let be32 = |o: usize| u32::from_be_bytes([w[o], w[o + 1], w[o + 2], w[o + 3]]);
        Some(Window {
            color: w[0],
            res_x: be16(2),
            res_y: be16(4),
            x: be32(6),
            y: be32(10),
            width: be32(14),
            height: be32(18),
            bits: w[0x1a],
            samples: (w[0x28] >> 4) + 1,
            negative: w[0x29] & 1 == 0,
            kind: match w[0x2a] {
                0x20 => ScanKind::AutoExposure,
                0x40 => ScanKind::AutoExposureWb,
                _ => ScanKind::Normal,
            },
            exposure: be32(0x2e),
        })
    }
}

/// Command builders. Each returns (cdb + data-out bytes, expected data-in length).
pub mod cmd {
    use super::*;

    pub fn test_unit_ready() -> Vec<u8> {
        Packet::new().hex("00 00 00 00 00 00").build()
    }

    pub fn inquiry_std() -> (Vec<u8>, usize) {
        (Packet::new().hex("12 00 00 00 24 00").build(), 36)
    }

    /// Inquiry of a vital product data page. Use `alloc = 4` first to learn the size.
    pub fn inquiry_page(page: u8, alloc: u8) -> (Vec<u8>, usize) {
        (
            Packet::new()
                .hex("12 01")
                .u8(page)
                .hex("00")
                .u8(alloc)
                .hex("00")
                .build(),
            alloc as usize,
        )
    }

    pub fn mode_select(res_x_max: u16) -> Vec<u8> {
        Packet::new()
            .hex("15 10 00 00 14 00")
            // 20 parameter bytes (0x14), byte-exact copy of coolscan3
            .hex("00 00 00 08 00 00 00 00 00 00 00 01 03 06 00 00")
            .be16(res_x_max)
            .hex("00 00")
            .build()
    }

    pub fn reserve_unit() -> Vec<u8> {
        Packet::new().hex("16 00 00 00 00 00").build()
    }

    pub fn release_unit() -> Vec<u8> {
        Packet::new().hex("17 00 00 00 00 00").build()
    }

    pub fn execute() -> Vec<u8> {
        Packet::new().hex("c1 00 00 00 00 00").build()
    }

    /// Vendor operation with 13 zero parameter bytes (load, eject).
    pub fn vendor_simple(sub: u8) -> Vec<u8> {
        Packet::new()
            .hex("e0 00")
            .u8(sub)
            .hex("00 00 00 00 00 0d 00")
            .zeros(13)
            .build()
    }

    pub fn set_focus(pos: u32) -> Vec<u8> {
        Packet::new()
            .hex("e0 00 c1 00 00 00 00 00 09 00")
            .u8(0)
            .be32(pos)
            .zeros(4)
            .build()
    }

    pub fn autofocus(x: u32, y: u32) -> Vec<u8> {
        Packet::new()
            .hex("e0 00 a0 00 00 00 00 00 09 00")
            .u8(0)
            .be32(x)
            .be32(y)
            .build()
    }

    pub fn read_focus() -> (Vec<u8>, usize) {
        (
            Packet::new().hex("e1 00 c1 00 00 00 00 00 0d 00").build(),
            13,
        )
    }

    pub fn set_window(model: Model, w: &Window) -> Vec<u8> {
        let mut v = Packet::new()
            .hex("24 00 00 00 00 00 00 00 3a")
            .u8(model.set_window_control())
            .build();
        v.extend(w.encode());
        v
    }

    pub fn get_window(color: u8) -> (Vec<u8>, usize) {
        (
            Packet::new()
                .hex("25 01 00 00 00")
                .u8(color)
                .hex("00 00 3a 00")
                .build(),
            WINDOW_DATA_LEN,
        )
    }

    /// SEND LUT for one colour: 16-bit big endian entries.
    pub fn send_lut(color: u8, lut: &[u16]) -> Vec<u8> {
        let mut p = Packet::new()
            .hex("2a 00 03 00")
            .u8(color)
            .u8(1)
            .be24((lut.len() * 2) as u32)
            .u8(0);
        for &e in lut {
            p = p.be16(e);
        }
        p.build()
    }

    /// SEND the frame table (data type 0x88): start/end y of each frame of a strip.
    pub fn send_frame_table(frames: &[(u32, u32, u32)]) -> Vec<u8> {
        // Byte-exact copy of coolscan3's (slightly odd) length encoding.
        let n = frames.len() as u32;
        let mut p = Packet::new()
            .hex("2a 00 88 00 00 03")
            .u8(((n * 16) >> 16) as u8)
            .u8(((n * 16) >> 8) as u8)
            .u8((n * 16 + 4) as u8)
            .u8(0)
            .u8(((n * 16) >> 8) as u8)
            .u8((n * 16 + 4) as u8)
            .u8(n as u8)
            .u8(n as u8);
        for &(y0, y1, width) in frames {
            p = p.be32(y0).be32(0).be32(y1).be32(width);
        }
        p.build()
    }

    /// SCAN with the list of colours to acquire (sent as data-out).
    pub fn scan(colors: &[u8]) -> Vec<u8> {
        let mut v = Packet::new()
            .hex("1b 00 00 00")
            .u8(colors.len() as u8)
            .u8(0)
            .build();
        v.extend_from_slice(colors);
        v
    }

    pub fn read(len: u32) -> (Vec<u8>, usize) {
        (
            Packet::new()
                .hex("28 00 00 00 00 00")
                .be24(len)
                .u8(0)
                .build(),
            len as usize,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_roundtrip() {
        let w = Window {
            color: COLOR_GREEN,
            res_x: 2900,
            res_y: 2900,
            x: 10,
            y: 20,
            width: 3946,
            height: 5782,
            bits: 14,
            samples: 1,
            negative: true,
            kind: ScanKind::Normal,
            exposure: 120000,
        };
        let enc = w.encode();
        assert_eq!(enc.len(), 58);
        assert_eq!(Window::decode(&enc).unwrap(), w);
    }

    #[test]
    fn frame_table_matches_coolscan3() {
        // coolscan3 encodes: 2a 00 88 00 00 03 | len(24) | 00 | hdr(4) | n*16
        let v = cmd::send_frame_table(&[(100, 200, 3999)]);
        assert_eq!(&v[..10], &[0x2a, 0, 0x88, 0, 0, 3, 0, 0, 20, 0]);
        assert_eq!(v.len(), 10 + 4 + 16);
    }

    #[test]
    fn mode_select_length() {
        let v = cmd::mode_select(2900);
        assert_eq!(v.len(), 6 + 0x14);
        assert_eq!(&v[22..24], &2900u16.to_be_bytes());
    }

    #[test]
    fn opcode_lengths() {
        assert_eq!(cdb_len(0x1b), Some(6));
        assert_eq!(cdb_len(0xe0), Some(10));
        assert_eq!(cdb_len(0x99), None);
    }
}
