//! Raw scans as DNG files (see `docs/RAW_FORMAT.md`).
//!
//! One DNG per exposure: a LinearRaw RGB 16-bit main image compressed with JPEG XL
//! (lossless), the infrared channel as a DNG 1.6 semantic mask named
//! `OpenCoolScan.Infrared`, a thumbnail in IFD0, a JPEG preview, and an XMP packet with
//! the scan metadata. The writer and reader are self-contained (classic little-endian
//! TIFF); the reader also accepts uncompressed strips or tiles.

use std::path::Path;

use crate::error::{Error, Result};
use crate::image::RawImage;

/// Name of the semantic mask holding the infrared channel.
pub const IR_SEMANTIC_NAME: &str = "OpenCoolScan.Infrared";

/// What goes into the DNG besides the pixels.
#[derive(Debug, Clone, Default)]
pub struct DngMeta {
    /// Scanner product name, e.g. `LS-40 ED`.
    pub model: String,
    pub serial: Option<String>,
    pub software: String,
    /// TIFF date `YYYY:MM:DD HH:MM:SS`.
    pub datetime: String,
    pub raw_data_unique_id: [u8; 16],
    pub original_file_name: String,
    /// The embedded XMP packet (scan metadata).
    pub xmp: String,
}

/// A DNG read back.
#[derive(Debug, Clone)]
pub struct DngContents {
    /// RGB, or RGB + infrared (4 channels) when the file has the infrared mask.
    pub image: RawImage,
    pub raw_data_unique_id: Option<[u8; 16]>,
    pub xmp: Option<String>,
    pub model: Option<String>,
}

/// Summary of one IFD, for checks.
#[derive(Debug, Clone, PartialEq)]
pub struct IfdSummary {
    pub new_sub_file_type: u32,
    pub photometric: u16,
    pub compression: u16,
    pub width: u32,
    pub height: u32,
    pub samples: u16,
    pub semantic_name: Option<String>,
}

// TIFF field types
const BYTE: u16 = 1;
const ASCII: u16 = 2;
const SHORT: u16 = 3;
const LONG: u16 = 4;
const RATIONAL: u16 = 5;
const SRATIONAL: u16 = 10;

// Tags
const NEW_SUBFILE_TYPE: u16 = 254;
const IMAGE_WIDTH: u16 = 256;
const IMAGE_LENGTH: u16 = 257;
const BITS_PER_SAMPLE: u16 = 258;
const COMPRESSION: u16 = 259;
const PHOTOMETRIC: u16 = 262;
const MAKE: u16 = 271;
const MODEL: u16 = 272;
const STRIP_OFFSETS: u16 = 273;
const ORIENTATION: u16 = 274;
const SAMPLES_PER_PIXEL: u16 = 277;
const ROWS_PER_STRIP: u16 = 278;
const STRIP_BYTE_COUNTS: u16 = 279;
const X_RESOLUTION: u16 = 282;
const Y_RESOLUTION: u16 = 283;
const PLANAR_CONFIGURATION: u16 = 284;
const RESOLUTION_UNIT: u16 = 296;
const SOFTWARE: u16 = 305;
const DATE_TIME: u16 = 306;
const TILE_WIDTH: u16 = 322;
const TILE_LENGTH: u16 = 323;
const TILE_OFFSETS: u16 = 324;
const TILE_BYTE_COUNTS: u16 = 325;
const SUB_IFDS: u16 = 330;
const XMP: u16 = 700;
const DNG_VERSION: u16 = 50706;
const DNG_BACKWARD_VERSION: u16 = 50707;
const UNIQUE_CAMERA_MODEL: u16 = 50708;
const BLACK_LEVEL: u16 = 50714;
const WHITE_LEVEL: u16 = 50717;
const DEFAULT_SCALE: u16 = 50718;
const DEFAULT_CROP_ORIGIN: u16 = 50719;
const DEFAULT_CROP_SIZE: u16 = 50720;
const COLOR_MATRIX_1: u16 = 50721;
const AS_SHOT_NEUTRAL: u16 = 50728;
const BASELINE_EXPOSURE: u16 = 50730;
const CAMERA_SERIAL_NUMBER: u16 = 50735;
const CALIBRATION_ILLUMINANT_1: u16 = 50778;
const RAW_DATA_UNIQUE_ID: u16 = 50781;
const ORIGINAL_RAW_FILE_NAME: u16 = 50827;
const PROFILE_NAME: u16 = 50936;
const PROFILE_EMBED_POLICY: u16 = 50941;
const PREVIEW_COLOR_SPACE: u16 = 50970;
const SEMANTIC_NAME: u16 = 52526;

const COMPRESSION_NONE: u16 = 1;
const COMPRESSION_JPEG: u16 = 7;
const COMPRESSION_JXL: u16 = 52546;
const PHOTOMETRIC_RGB: u16 = 2;
const PHOTOMETRIC_YCBCR: u16 = 6;
const PHOTOMETRIC_LINEAR_RAW: u16 = 34892;
const PHOTOMETRIC_SEMANTIC_MASK: u16 = 52527;
const SUBFILE_MAIN: u32 = 0;
const SUBFILE_PREVIEW: u32 = 1;
const SUBFILE_SEMANTIC_MASK: u32 = 0x10004;

const TILE: u32 = 512;
const THUMB_SIZE: u32 = 256;
const PREVIEW_SIZE: u32 = 1024;

/// XYZ (D65) → linear sRGB: the data is declared as linear sRGB primaries.
const XYZ_TO_SRGB: [f64; 9] = [
    3.2404542, -1.5371385, -0.4985314, -0.9692660, 1.8760108, 0.0415560, 0.0556434, -0.2040259,
    1.0572252,
];

fn err(m: impl Into<String>) -> Error {
    Error::Image(m.into())
}

// ---------------------------------------------------------------------------------------
// Writing

struct Entry {
    tag: u16,
    ty: u16,
    count: u32,
    data: Vec<u8>,
}

#[derive(Default)]
struct Ifd {
    entries: Vec<Entry>,
}

impl Ifd {
    fn raw(&mut self, tag: u16, ty: u16, count: u32, data: Vec<u8>) {
        self.entries.push(Entry {
            tag,
            ty,
            count,
            data,
        });
    }
    fn short(&mut self, tag: u16, v: &[u16]) {
        self.raw(
            tag,
            SHORT,
            v.len() as u32,
            v.iter().flat_map(|x| x.to_le_bytes()).collect(),
        );
    }
    fn long(&mut self, tag: u16, v: &[u32]) {
        self.raw(
            tag,
            LONG,
            v.len() as u32,
            v.iter().flat_map(|x| x.to_le_bytes()).collect(),
        );
    }
    fn bytes(&mut self, tag: u16, ty: u16, v: &[u8]) {
        self.raw(tag, ty, v.len() as u32, v.to_vec());
    }
    fn ascii(&mut self, tag: u16, s: &str) {
        let mut d = s.as_bytes().to_vec();
        d.push(0);
        self.raw(tag, ASCII, d.len() as u32, d);
    }
    fn rational(&mut self, tag: u16, v: &[(u32, u32)]) {
        let d = v
            .iter()
            .flat_map(|&(n, q)| n.to_le_bytes().into_iter().chain(q.to_le_bytes()))
            .collect();
        self.raw(tag, RATIONAL, v.len() as u32, d);
    }
    fn srational(&mut self, tag: u16, v: &[f64]) {
        let d = v
            .iter()
            .flat_map(|&x| {
                let n = (x * 10000.0).round() as i32;
                n.to_le_bytes().into_iter().chain(10000i32.to_le_bytes())
            })
            .collect();
        self.raw(tag, SRATIONAL, v.len() as u32, d);
    }
}

struct TiffWriter {
    buf: Vec<u8>,
}

impl TiffWriter {
    fn new() -> Self {
        // little endian, classic TIFF; IFD0 offset patched by `finish`
        TiffWriter {
            buf: vec![b'I', b'I', 42, 0, 0, 0, 0, 0],
        }
    }
    fn align(&mut self) {
        if self.buf.len() % 2 == 1 {
            self.buf.push(0);
        }
    }
    fn blob(&mut self, data: &[u8]) -> u32 {
        self.align();
        let off = self.buf.len() as u32;
        self.buf.extend_from_slice(data);
        off
    }
    fn ifd(&mut self, mut ifd: Ifd) -> u32 {
        ifd.entries.sort_by_key(|e| e.tag);
        let mut offsets = vec![];
        for e in &ifd.entries {
            offsets.push(if e.data.len() > 4 {
                Some(self.blob(&e.data))
            } else {
                None
            });
        }
        self.align();
        let off = self.buf.len() as u32;
        self.buf
            .extend_from_slice(&(ifd.entries.len() as u16).to_le_bytes());
        for (e, o) in ifd.entries.iter().zip(offsets) {
            self.buf.extend_from_slice(&e.tag.to_le_bytes());
            self.buf.extend_from_slice(&e.ty.to_le_bytes());
            self.buf.extend_from_slice(&e.count.to_le_bytes());
            match o {
                Some(o) => self.buf.extend_from_slice(&o.to_le_bytes()),
                None => {
                    let mut v = e.data.clone();
                    v.resize(4, 0);
                    self.buf.extend_from_slice(&v);
                }
            }
        }
        self.buf.extend_from_slice(&0u32.to_le_bytes());
        off
    }
    fn finish(mut self, ifd0: u32) -> Vec<u8> {
        self.buf[4..8].copy_from_slice(&ifd0.to_le_bytes());
        self.buf
    }
}

/// One channel group of `img` (`first..first+n`) as 512×512 tiles, each a lossless
/// JPEG XL codestream of the full tile (edge tiles padded by repeating the last pixel).
fn jxl_tiles(img: &RawImage, first: usize, n: usize) -> Result<Vec<Vec<u8>>> {
    use rayon::prelude::*;
    use zune_core::bit_depth::BitDepth;
    use zune_core::colorspace::ColorSpace;
    use zune_core::options::EncoderOptions;
    let (w, h) = (img.width, img.height);
    let (tx, ty) = (w.div_ceil(TILE), h.div_ceil(TILE));
    let ch = img.channels as usize;
    (0..tx * ty)
        .into_par_iter()
        .map(|t| {
            let (x0, y0) = ((t % tx) * TILE, (t / tx) * TILE);
            let mut bytes = Vec::with_capacity((TILE * TILE) as usize * n * 2);
            for y in 0..TILE {
                let sy = (y0 + y).min(h - 1);
                let row = img.row(sy);
                for x in 0..TILE {
                    let sx = (x0 + x).min(w - 1) as usize;
                    for c in 0..n {
                        bytes.extend_from_slice(&row[sx * ch + first + c].to_ne_bytes());
                    }
                }
            }
            let cs = if n == 1 {
                ColorSpace::Luma
            } else {
                ColorSpace::RGB
            };
            let opts = EncoderOptions::new(TILE as usize, TILE as usize, cs, BitDepth::Sixteen);
            let mut out = vec![];
            zune_jpegxl::JxlSimpleEncoder::new(&bytes, opts)
                .encode(&mut out)
                .map_err(|e| err(format!("JPEG XL encoding: {e:?}")))?;
            Ok(out)
        })
        .collect()
}

fn tiled_ifd(
    w: &mut TiffWriter,
    img: &RawImage,
    first: usize,
    n: usize,
    ifd: &mut Ifd,
) -> Result<()> {
    let tiles = jxl_tiles(img, first, n)?;
    let mut offs = vec![];
    let mut counts = vec![];
    for t in &tiles {
        offs.push(w.blob(t));
        counts.push(t.len() as u32);
    }
    ifd.long(IMAGE_WIDTH, &[img.width]);
    ifd.long(IMAGE_LENGTH, &[img.height]);
    ifd.short(BITS_PER_SAMPLE, &vec![16; n]);
    ifd.short(COMPRESSION, &[COMPRESSION_JXL]);
    ifd.short(SAMPLES_PER_PIXEL, &[n as u16]);
    ifd.short(PLANAR_CONFIGURATION, &[1]);
    ifd.long(TILE_WIDTH, &[TILE]);
    ifd.long(TILE_LENGTH, &[TILE]);
    ifd.long(TILE_OFFSETS, &offs);
    ifd.long(TILE_BYTE_COUNTS, &counts);
    Ok(())
}

/// Box-filter `img` (RGB part) to fit in `size`×`size`, as 8-bit RGB.
fn small_rgb8(img: &RawImage, size: u32) -> (u32, u32, Vec<u8>) {
    let f = img.width.max(img.height).div_ceil(size).max(1);
    let (w, h) = ((img.width / f).max(1), (img.height / f).max(1));
    let ch = img.channels as usize;
    let mut out = Vec::with_capacity((w * h * 3) as usize);
    for y in 0..h {
        for x in 0..w {
            for c in 0..3 {
                let cc = if ch >= 3 { c } else { 0 };
                let mut s = 0u64;
                let mut k = 0u64;
                for yy in y * f..((y + 1) * f).min(img.height) {
                    for xx in x * f..((x + 1) * f).min(img.width) {
                        s += img.px(xx, yy, cc as u8) as u64;
                        k += 1;
                    }
                }
                out.push(((s / k.max(1)) >> 8) as u8);
            }
        }
    }
    (w, h, out)
}

/// Write a raw scan as a DNG. `img` is RGB or RGB + infrared (linear, 16-bit); `preview`
/// is the picture as rendered at scan time (display encoded), for the thumbnail and the
/// preview other programs show.
pub fn write(
    path: &Path,
    img: &RawImage,
    meta: &DngMeta,
    preview: Option<&RawImage>,
) -> Result<()> {
    if img.channels != 3 && img.channels != 4 {
        return Err(err(format!(
            "DNG: {} channels, expected RGB or RGB + IR",
            img.channels
        )));
    }
    let mut w = TiffWriter::new();
    let mut subs = vec![];

    // main image
    let mut main = Ifd::default();
    main.long(NEW_SUBFILE_TYPE, &[SUBFILE_MAIN]);
    tiled_ifd(&mut w, img, 0, 3, &mut main)?;
    main.short(PHOTOMETRIC, &[PHOTOMETRIC_LINEAR_RAW]);
    main.long(BLACK_LEVEL, &[0, 0, 0]);
    main.long(WHITE_LEVEL, &[65535, 65535, 65535]);
    main.rational(DEFAULT_SCALE, &[(1, 1), (1, 1)]);
    main.long(DEFAULT_CROP_ORIGIN, &[0, 0]);
    main.long(DEFAULT_CROP_SIZE, &[img.width, img.height]);
    main.rational(X_RESOLUTION, &[(img.res_x.max(1), 1)]);
    main.rational(Y_RESOLUTION, &[(img.res_y.max(1), 1)]);
    main.short(RESOLUTION_UNIT, &[2]);
    subs.push(w.ifd(main));

    // infrared
    if img.channels == 4 {
        let mut ir = Ifd::default();
        ir.long(NEW_SUBFILE_TYPE, &[SUBFILE_SEMANTIC_MASK]);
        tiled_ifd(&mut w, img, 3, 1, &mut ir)?;
        ir.short(PHOTOMETRIC, &[PHOTOMETRIC_SEMANTIC_MASK]);
        ir.ascii(SEMANTIC_NAME, IR_SEMANTIC_NAME);
        subs.push(w.ifd(ir));
    }

    // preview (baseline JPEG, sRGB)
    let shown = preview.unwrap_or(img);
    {
        let (pw, ph, rgb) = small_rgb8(shown, PREVIEW_SIZE);
        let mut jpeg = vec![];
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 90)
            .encode(&rgb, pw, ph, image::ExtendedColorType::Rgb8)
            .map_err(|e| err(e.to_string()))?;
        let off = w.blob(&jpeg);
        let mut pv = Ifd::default();
        pv.long(NEW_SUBFILE_TYPE, &[SUBFILE_PREVIEW]);
        pv.long(IMAGE_WIDTH, &[pw]);
        pv.long(IMAGE_LENGTH, &[ph]);
        pv.short(BITS_PER_SAMPLE, &[8, 8, 8]);
        pv.short(COMPRESSION, &[COMPRESSION_JPEG]);
        pv.short(PHOTOMETRIC, &[PHOTOMETRIC_YCBCR]);
        pv.short(SAMPLES_PER_PIXEL, &[3]);
        pv.long(ROWS_PER_STRIP, &[ph]);
        pv.long(STRIP_OFFSETS, &[off]);
        pv.long(STRIP_BYTE_COUNTS, &[jpeg.len() as u32]);
        pv.short(PLANAR_CONFIGURATION, &[1]);
        pv.long(PREVIEW_COLOR_SPACE, &[2]); // sRGB
        subs.push(w.ifd(pv));
    }

    // IFD0: thumbnail + DNG-wide tags
    let (tw, th, thumb) = small_rgb8(shown, THUMB_SIZE);
    let toff = w.blob(&thumb);
    let mut i0 = Ifd::default();
    i0.long(NEW_SUBFILE_TYPE, &[SUBFILE_PREVIEW]);
    i0.long(IMAGE_WIDTH, &[tw]);
    i0.long(IMAGE_LENGTH, &[th]);
    i0.short(BITS_PER_SAMPLE, &[8, 8, 8]);
    i0.short(COMPRESSION, &[COMPRESSION_NONE]);
    i0.short(PHOTOMETRIC, &[PHOTOMETRIC_RGB]);
    i0.short(SAMPLES_PER_PIXEL, &[3]);
    i0.long(ROWS_PER_STRIP, &[th]);
    i0.long(STRIP_OFFSETS, &[toff]);
    i0.long(STRIP_BYTE_COUNTS, &[thumb.len() as u32]);
    i0.short(PLANAR_CONFIGURATION, &[1]);
    i0.short(ORIENTATION, &[1]);
    i0.ascii(MAKE, "Nikon");
    i0.ascii(MODEL, &meta.model);
    i0.ascii(SOFTWARE, &meta.software);
    i0.ascii(DATE_TIME, &meta.datetime);
    i0.bytes(DNG_VERSION, BYTE, &[1, 7, 0, 0]);
    i0.bytes(DNG_BACKWARD_VERSION, BYTE, &[1, 7, 0, 0]);
    i0.ascii(UNIQUE_CAMERA_MODEL, &format!("Nikon {}", meta.model));
    if let Some(s) = &meta.serial {
        i0.ascii(CAMERA_SERIAL_NUMBER, s);
    }
    i0.srational(COLOR_MATRIX_1, &XYZ_TO_SRGB);
    i0.short(CALIBRATION_ILLUMINANT_1, &[21]); // D65
    i0.rational(AS_SHOT_NEUTRAL, &[(1, 1), (1, 1), (1, 1)]);
    i0.srational(BASELINE_EXPOSURE, &[0.0]);
    i0.ascii(PROFILE_NAME, "OpenCoolScan linear sRGB");
    i0.long(PROFILE_EMBED_POLICY, &[3]);
    i0.bytes(RAW_DATA_UNIQUE_ID, BYTE, &meta.raw_data_unique_id);
    i0.ascii(ORIGINAL_RAW_FILE_NAME, &meta.original_file_name);
    i0.bytes(XMP, BYTE, meta.xmp.as_bytes());
    i0.long(SUB_IFDS, &subs);
    let off0 = w.ifd(i0);
    crate::output::write_atomic(path, &w.finish(off0))
}

// ---------------------------------------------------------------------------------------
// Reading

struct Reader<'a> {
    d: &'a [u8],
    le: bool,
}

#[derive(Clone)]
struct Field {
    ty: u16,
    count: u32,
    /// Offset of the value bytes in the file.
    at: usize,
}

impl Reader<'_> {
    fn u16(&self, o: usize) -> Result<u16> {
        let b = self
            .d
            .get(o..o + 2)
            .ok_or_else(|| err("DNG: truncated file"))?;
        Ok(if self.le {
            u16::from_le_bytes([b[0], b[1]])
        } else {
            u16::from_be_bytes([b[0], b[1]])
        })
    }
    fn u32(&self, o: usize) -> Result<u32> {
        let b = self
            .d
            .get(o..o + 4)
            .ok_or_else(|| err("DNG: truncated file"))?;
        let a = [b[0], b[1], b[2], b[3]];
        Ok(if self.le {
            u32::from_le_bytes(a)
        } else {
            u32::from_be_bytes(a)
        })
    }
    fn ifd(&self, off: usize) -> Result<std::collections::BTreeMap<u16, Field>> {
        let n = self.u16(off)? as usize;
        let mut m = std::collections::BTreeMap::new();
        for i in 0..n {
            let e = off + 2 + i * 12;
            let ty = self.u16(e + 2)?;
            let count = self.u32(e + 4)?;
            let size = match ty {
                1 | 2 | 6 | 7 => 1,
                3 | 8 => 2,
                4 | 9 | 11 | 13 => 4,
                _ => 8,
            } * count as usize;
            let at = if size <= 4 {
                e + 8
            } else {
                self.u32(e + 8)? as usize
            };
            if at + size > self.d.len() {
                return Err(err("DNG: tag value outside the file"));
            }
            m.insert(self.u16(e)?, Field { ty, count, at });
        }
        Ok(m)
    }
    fn uints(&self, f: &Field) -> Result<Vec<u32>> {
        (0..f.count as usize)
            .map(|i| match f.ty {
                1 | 7 => Ok(self.d[f.at + i] as u32),
                3 => self.u16(f.at + i * 2).map(|v| v as u32),
                _ => self.u32(f.at + i * 4),
            })
            .collect()
    }
    fn bytes(&self, f: &Field) -> &[u8] {
        &self.d[f.at..f.at + f.count as usize]
    }
    fn text(&self, f: &Field) -> String {
        let b = self.bytes(f);
        let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
        String::from_utf8_lossy(&b[..end]).into_owned()
    }
}

type Tags = std::collections::BTreeMap<u16, Field>;

struct Parsed<'a> {
    r: Reader<'a>,
    /// IFD0 first, then its SubIFDs.
    ifds: Vec<Tags>,
}

fn parse(d: &[u8]) -> Result<Parsed<'_>> {
    let le = match d.get(0..2) {
        Some(b"II") => true,
        Some(b"MM") => false,
        _ => return Err(err("not a TIFF/DNG file")),
    };
    let r = Reader { d, le };
    if r.u16(2)? != 42 {
        return Err(err("not a classic TIFF/DNG file"));
    }
    let i0 = r.ifd(r.u32(4)? as usize)?;
    let mut ifds = vec![];
    if let Some(f) = i0.get(&SUB_IFDS) {
        for o in r.uints(f)? {
            ifds.push(r.ifd(o as usize)?);
        }
    }
    ifds.insert(0, i0);
    Ok(Parsed { r, ifds })
}

fn one(r: &Reader, t: &Tags, tag: u16) -> Option<u32> {
    t.get(&tag)
        .and_then(|f| r.uints(f).ok())
        .and_then(|v| v.first().copied())
}

fn summary(r: &Reader, t: &Tags) -> IfdSummary {
    IfdSummary {
        new_sub_file_type: one(r, t, NEW_SUBFILE_TYPE).unwrap_or(0),
        photometric: one(r, t, PHOTOMETRIC).unwrap_or(0) as u16,
        compression: one(r, t, COMPRESSION).unwrap_or(1) as u16,
        width: one(r, t, IMAGE_WIDTH).unwrap_or(0),
        height: one(r, t, IMAGE_LENGTH).unwrap_or(0),
        samples: one(r, t, SAMPLES_PER_PIXEL).unwrap_or(1) as u16,
        semantic_name: t.get(&SEMANTIC_NAME).map(|f| r.text(f)),
    }
}

/// Decode a 16-bit image IFD (JPEG XL or uncompressed, tiles or strips) into `n`
/// interleaved channels.
fn decode(r: &Reader, t: &Tags) -> Result<(u32, u32, usize, Vec<u16>)> {
    let s = summary(r, t);
    let (w, h, n) = (s.width, s.height, s.samples as usize);
    if w == 0 || h == 0 {
        return Err(err("DNG: image without size"));
    }
    if one(r, t, BITS_PER_SAMPLE) != Some(16) {
        return Err(err("DNG: only 16-bit raw data is supported"));
    }
    let (tw, tl, offs, counts) = if let (Some(tw), Some(tl), Some(o), Some(c)) = (
        one(r, t, TILE_WIDTH),
        one(r, t, TILE_LENGTH),
        t.get(&TILE_OFFSETS),
        t.get(&TILE_BYTE_COUNTS),
    ) {
        (tw, tl, r.uints(o)?, r.uints(c)?)
    } else {
        let rps = one(r, t, ROWS_PER_STRIP).unwrap_or(h).min(h);
        let o = t
            .get(&STRIP_OFFSETS)
            .ok_or_else(|| err("DNG: no image data"))?;
        let c = t
            .get(&STRIP_BYTE_COUNTS)
            .ok_or_else(|| err("DNG: no image data"))?;
        (w, rps, r.uints(o)?, r.uints(c)?)
    };
    let across = w.div_ceil(tw);
    let mut out = vec![0u16; w as usize * h as usize * n];
    let tiles: Vec<(usize, &[u8])> = offs
        .iter()
        .zip(&counts)
        .enumerate()
        .map(|(i, (&o, &c))| {
            r.d.get(o as usize..o as usize + c as usize)
                .map(|b| (i, b))
                .ok_or_else(|| err("DNG: image data outside the file"))
        })
        .collect::<Result<_>>()?;
    use rayon::prelude::*;
    let decoded: Vec<(usize, u32, u32, Vec<u16>)> = tiles
        .into_par_iter()
        .map(|(i, b)| -> Result<(usize, u32, u32, Vec<u16>)> {
            match s.compression {
                COMPRESSION_JXL => {
                    let im = jxl_oxide::JxlImage::builder()
                        .read(b)
                        .map_err(|e| err(format!("JPEG XL decoding: {e}")))?;
                    let (iw, ih) = (im.width(), im.height());
                    let render = im
                        .render_frame(0)
                        .map_err(|e| err(format!("JPEG XL decoding: {e}")))?;
                    let mut st = render.stream();
                    if st.channels() as usize != n {
                        return Err(err("DNG: JPEG XL tile has the wrong channel count"));
                    }
                    let mut buf = vec![0u16; iw as usize * ih as usize * n];
                    st.write_to_buffer(&mut buf);
                    Ok((i, iw, ih, buf))
                }
                COMPRESSION_NONE => {
                    let rows = (b.len() / 2 / n) as u32 / tw.max(1);
                    let v = b
                        .chunks_exact(2)
                        .map(|c| {
                            if r.le {
                                u16::from_le_bytes([c[0], c[1]])
                            } else {
                                u16::from_be_bytes([c[0], c[1]])
                            }
                        })
                        .collect();
                    Ok((i, tw, rows, v))
                }
                c => Err(err(format!("DNG: unsupported compression {c}"))),
            }
        })
        .collect::<Result<_>>()?;
    for (i, iw, ih, buf) in decoded {
        let (x0, y0) = ((i as u32 % across) * tw, (i as u32 / across) * tl);
        for y in 0..ih.min(tl) {
            let oy = y0 + y;
            if oy >= h {
                break;
            }
            let cols = iw.min(tw).min(w.saturating_sub(x0)) as usize;
            let src = &buf[y as usize * iw as usize * n..][..cols * n];
            let d = (oy as usize * w as usize + x0 as usize) * n;
            out[d..d + cols * n].copy_from_slice(src);
        }
    }
    Ok((w, h, n, out))
}

/// Read a DNG written by [`write`] (or any 16-bit LinearRaw RGB DNG).
pub fn read(path: &Path) -> Result<DngContents> {
    let d = std::fs::read(path)?;
    let p = parse(&d)?;
    let r = &p.r;
    let main = p
        .ifds
        .iter()
        .find(|t| {
            one(r, t, NEW_SUBFILE_TYPE).unwrap_or(0) == SUBFILE_MAIN
                && one(r, t, PHOTOMETRIC) == Some(PHOTOMETRIC_LINEAR_RAW as u32)
        })
        .ok_or_else(|| err(format!("{}: no LinearRaw image", path.display())))?;
    let (w, h, n, rgb) = decode(r, main)?;
    if n != 3 {
        return Err(err(format!("DNG: {n} colour planes, expected 3")));
    }
    let ir = p.ifds.iter().find(|t| {
        one(r, t, NEW_SUBFILE_TYPE) == Some(SUBFILE_SEMANTIC_MASK)
            && t.get(&SEMANTIC_NAME).map(|f| r.text(f)).as_deref() == Some(IR_SEMANTIC_NAME)
    });
    let res = |tag| {
        main.get(&tag)
            .and_then(|f| {
                let v = r
                    .uints(&Field {
                        ty: LONG,
                        count: 2,
                        at: f.at,
                    })
                    .ok()?;
                (v[1] > 0).then(|| v[0] / v[1])
            })
            .unwrap_or(2900)
    };
    let mut image = RawImage::new(w, h, 3, res(X_RESOLUTION), res(Y_RESOLUTION), 16);
    image.data = rgb;
    if let Some(t) = ir {
        let (iw, ih, ich, irv) = decode(r, t)?;
        if (iw, ih, ich) != (w, h, 1) {
            return Err(err("DNG: infrared mask size differs from the image"));
        }
        let mut four = RawImage::new(w, h, 4, image.res_x, image.res_y, 16);
        for (i, px) in four.data.chunks_exact_mut(4).enumerate() {
            px[..3].copy_from_slice(&image.data[i * 3..i * 3 + 3]);
            px[3] = irv[i];
        }
        image = four;
    }
    let i0 = &p.ifds[0];
    Ok(DngContents {
        image,
        raw_data_unique_id: i0
            .get(&RAW_DATA_UNIQUE_ID)
            .filter(|f| f.count == 16)
            .map(|f| r.bytes(f).try_into().unwrap()),
        xmp: i0
            .get(&XMP)
            .map(|f| String::from_utf8_lossy(r.bytes(f)).into_owned()),
        model: i0.get(&MODEL).map(|f| r.text(f)),
    })
}

/// Only the embedded XMP and unique ID (cheap: the pixels are not decoded).
pub fn read_meta(path: &Path) -> Result<(Option<[u8; 16]>, Option<String>)> {
    let d = std::fs::read(path)?;
    let p = parse(&d)?;
    let (r, i0) = (&p.r, &p.ifds[0]);
    Ok((
        i0.get(&RAW_DATA_UNIQUE_ID)
            .filter(|f| f.count == 16)
            .map(|f| r.bytes(f).try_into().unwrap()),
        i0.get(&XMP)
            .map(|f| String::from_utf8_lossy(r.bytes(f)).into_owned()),
    ))
}

/// IFD0 and its SubIFDs, summarised.
pub fn inspect(path: &Path) -> Result<Vec<IfdSummary>> {
    let d = std::fs::read(path)?;
    let p = parse(&d)?;
    Ok(p.ifds.iter().map(|t| summary(&p.r, t)).collect())
}

/// The DNGVersion tag.
pub fn dng_version(path: &Path) -> Result<[u8; 4]> {
    let d = std::fs::read(path)?;
    let p = parse(&d)?;
    let f = p.ifds[0]
        .get(&DNG_VERSION)
        .filter(|f| f.count == 4)
        .ok_or_else(|| err("no DNGVersion"))?;
    Ok(p.r.bytes(f).try_into().unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noisy(w: u32, h: u32, ch: u8, seed: u32) -> RawImage {
        let mut img = RawImage::new(w, h, ch, 2900, 2900, 14);
        let mut x = seed;
        for (i, v) in img.data.iter_mut().enumerate() {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            // smooth ramp + noise, like a scan
            *v = ((i as u32 / 7 % 40000) + (x >> 20)) as u16;
        }
        img
    }

    fn meta() -> DngMeta {
        DngMeta {
            model: "LS-40 ED".into(),
            serial: None,
            software: "OpenCoolScan test".into(),
            datetime: "2026:12:04 10:00:00".into(),
            raw_data_unique_id: [7; 16],
            original_file_name: "t.dng".into(),
            xmp: "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"/>".into(),
        }
    }

    fn tmp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("ocs-dng-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d.join(name)
    }

    #[test]
    fn rgb_round_trips_exactly_across_tile_edges() {
        let img = noisy(600, 530, 3, 1);
        let p = tmp("rgb.dng");
        write(&p, &img, &meta(), None).unwrap();
        let back = read(&p).unwrap();
        assert_eq!(back.image.channels, 3);
        assert_eq!((back.image.width, back.image.height), (600, 530));
        assert!(back.image.data == img.data);
        assert_eq!(back.image.res_x, 2900);
    }

    #[test]
    fn infrared_comes_back_as_a_fourth_channel() {
        let img = noisy(300, 200, 4, 2);
        let p = tmp("rgbi.dng");
        write(&p, &img, &meta(), None).unwrap();
        let back = read(&p).unwrap();
        assert_eq!(back.image.channels, 4);
        assert!(back.image.data == img.data);
    }

    #[test]
    fn metadata_round_trips() {
        let img = noisy(64, 48, 3, 3);
        let p = tmp("meta.dng");
        write(&p, &img, &meta(), Some(&noisy(64, 48, 3, 4))).unwrap();
        let back = read(&p).unwrap();
        assert_eq!(back.raw_data_unique_id, Some([7; 16]));
        assert_eq!(back.model.as_deref(), Some("LS-40 ED"));
        assert_eq!(back.xmp.as_deref(), Some(meta().xmp.as_str()));
    }

    #[test]
    fn file_has_the_dng_structure_of_the_spec() {
        let img = noisy(100, 80, 4, 5);
        let p = tmp("structure.dng");
        write(&p, &img, &meta(), Some(&noisy(100, 80, 3, 6))).unwrap();
        let ifds = inspect(&p).unwrap();
        // IFD0: thumbnail
        assert_eq!(ifds[0].new_sub_file_type, 1);
        assert_eq!(ifds[0].photometric, 2);
        let main = ifds.iter().find(|i| i.new_sub_file_type == 0).unwrap();
        assert_eq!(
            (main.photometric, main.compression, main.samples),
            (34892, 52546, 3)
        );
        let ir = ifds
            .iter()
            .find(|i| i.new_sub_file_type == 0x10004)
            .unwrap();
        assert_eq!(
            (ir.photometric, ir.compression, ir.samples),
            (52527, 52546, 1)
        );
        assert_eq!(ir.semantic_name.as_deref(), Some(IR_SEMANTIC_NAME));
        let preview = ifds[1..].iter().find(|i| i.new_sub_file_type == 1).unwrap();
        assert_eq!((preview.photometric, preview.compression), (6, 7));
        assert_eq!(dng_version(&p).unwrap(), [1, 7, 0, 0]);
    }
}
