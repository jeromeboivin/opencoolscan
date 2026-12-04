//! Writing images: TIFF (8/16-bit, gray/RGB/RGB+IR, with DPI), PNG, JPEG.

use std::fs::File;
use std::io::BufWriter;
use std::path::Path;

use tiff::encoder::{colortype, Rational, TiffEncoder};
use tiff::tags::ResolutionUnit;

use crate::error::{Error, Result};
use crate::image::RawImage;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Format {
    Tiff16,
    Tiff8,
    Png16,
    Png8,
    Jpeg,
}

impl Format {
    pub fn from_path(p: &Path, sixteen: bool) -> Format {
        match p
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .as_deref()
        {
            Some("png") => {
                if sixteen {
                    Format::Png16
                } else {
                    Format::Png8
                }
            }
            Some("jpg") | Some("jpeg") => Format::Jpeg,
            _ => {
                if sixteen {
                    Format::Tiff16
                } else {
                    Format::Tiff8
                }
            }
        }
    }
}

fn to8(d: &[u16]) -> Vec<u8> {
    d.iter()
        .map(|&v| ((v as u32 * 255 + 32767) / 65535) as u8)
        .collect()
}

pub fn save(img: &RawImage, path: &Path, fmt: Format, jpeg_quality: u8) -> Result<()> {
    match fmt {
        Format::Tiff16 | Format::Tiff8 => save_tiff(img, path, fmt == Format::Tiff16),
        Format::Png16 | Format::Png8 | Format::Jpeg => {
            // PNG/JPEG: no IR channel (would be read as alpha)
            let img = if img.channels == 4 {
                img.rgb()
            } else {
                img.clone()
            };
            let (w, h) = (img.width, img.height);
            let dynimg = match (img.channels, fmt) {
                (1, Format::Png16) => image::DynamicImage::ImageLuma16(
                    image::ImageBuffer::from_raw(w, h, img.data.clone()).unwrap(),
                ),
                (1, _) => image::DynamicImage::ImageLuma8(
                    image::ImageBuffer::from_raw(w, h, to8(&img.data)).unwrap(),
                ),
                (_, Format::Png16) => image::DynamicImage::ImageRgb16(
                    image::ImageBuffer::from_raw(w, h, img.data.clone()).unwrap(),
                ),
                _ => image::DynamicImage::ImageRgb8(
                    image::ImageBuffer::from_raw(w, h, to8(&img.data)).unwrap(),
                ),
            };
            if fmt == Format::Jpeg {
                let f = BufWriter::new(File::create(path)?);
                let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(f, jpeg_quality);
                dynimg
                    .write_with_encoder(enc)
                    .map_err(|e| Error::Image(e.to_string()))
            } else {
                dynimg.save(path).map_err(|e| Error::Image(e.to_string()))
            }
        }
    }
}

fn save_tiff(img: &RawImage, path: &Path, sixteen: bool) -> Result<()> {
    let f = BufWriter::new(File::create(path)?);
    let mut enc = TiffEncoder::new(f).map_err(|e| Error::Image(e.to_string()))?;
    let (w, h) = (img.width, img.height);
    let rx = Rational {
        n: img.res_x.max(1),
        d: 1,
    };
    let ry = Rational {
        n: img.res_y.max(1),
        d: 1,
    };
    macro_rules! write_img {
        ($ct:ty, $data:expr) => {{
            let mut im = enc
                .new_image::<$ct>(w, h)
                .map_err(|e| Error::Image(e.to_string()))?;
            im.resolution_unit(ResolutionUnit::Inch);
            im.x_resolution(rx);
            im.y_resolution(ry);
            im.encoder()
                .write_tag(tiff::tags::Tag::Software, "OpenCoolScan")
                .map_err(|e| Error::Image(e.to_string()))?;
            im.write_data($data)
                .map_err(|e| Error::Image(e.to_string()))?;
        }};
    }
    match (img.channels, sixteen) {
        (1, true) => write_img!(colortype::Gray16, &img.data),
        (1, false) => write_img!(colortype::Gray8, &to8(&img.data)),
        (3, true) => write_img!(colortype::RGB16, &img.data),
        (3, false) => write_img!(colortype::RGB8, &to8(&img.data)),
        // RGB + infrared: stored as RGBA (the 4th sample is IR, as VueScan/SilverFast "RGBI" files do).
        (4, true) => write_img!(colortype::RGBA16, &img.data),
        (4, false) => write_img!(colortype::RGBA8, &to8(&img.data)),
        (c, _) => return Err(Error::Image(format!("unsupported channel count {c}"))),
    }
    Ok(())
}

/// Load a previously saved raw (RGB or RGBI 16-bit TIFF) for reprocessing.
pub fn load(path: &Path) -> Result<RawImage> {
    let f = std::io::BufReader::new(File::open(path)?);
    let mut dec = tiff::decoder::Decoder::new(f).map_err(|e| Error::Image(e.to_string()))?;
    let (w, h) = dec.dimensions().map_err(|e| Error::Image(e.to_string()))?;
    let ct = dec.colortype().map_err(|e| Error::Image(e.to_string()))?;
    let res = dec
        .get_tag_u32_vec(tiff::tags::Tag::XResolution)
        .ok()
        .and_then(|v| {
            if v.len() >= 2 && v[1] > 0 {
                Some(v[0] / v[1])
            } else {
                None
            }
        })
        .unwrap_or(2900);
    let channels = match ct {
        tiff::ColorType::Gray(_) => 1,
        tiff::ColorType::RGB(_) => 3,
        tiff::ColorType::RGBA(_) => 4,
        other => {
            return Err(Error::Image(format!(
                "unsupported TIFF colour type {other:?}"
            )))
        }
    };
    let (data, bits): (Vec<u16>, u8) =
        match dec.read_image().map_err(|e| Error::Image(e.to_string()))? {
            tiff::decoder::DecodingResult::U16(v) => (v, 16),
            tiff::decoder::DecodingResult::U8(v) => {
                (v.into_iter().map(|x| x as u16 * 257).collect(), 8)
            }
            _ => return Err(Error::Image("unsupported TIFF sample format".into())),
        };
    Ok(RawImage {
        width: w,
        height: h,
        channels,
        res_x: res,
        res_y: res,
        bits,
        data,
    })
}

/// File of one exposure of an HDR scan, next to the metered exposure's raw file:
/// `scan-raw.tif` → `scan-raw-ev-2.0.tif`, `scan-raw-ev+2.0.tif`.
pub fn bracket_path(base: &Path, ev: f32) -> std::path::PathBuf {
    if ev == 0.0 {
        return base.to_path_buf();
    }
    let stem = base.file_stem().and_then(|s| s.to_str()).unwrap_or("scan");
    let ext = base.extension().and_then(|s| s.to_str()).unwrap_or("tif");
    base.with_file_name(format!("{stem}-ev{ev:+.1}.{ext}"))
}

/// Save a raw scan (16-bit TIFF): the metered exposure at `base`, the other exposures of
/// an HDR bracket beside it (see [`bracket_path`]). Returns every file written.
pub fn save_scan(scan: &crate::process::RawScan, base: &Path) -> Result<Vec<std::path::PathBuf>> {
    let mut written = vec![];
    for (img, &ev) in scan.exposures.iter().zip(&scan.ev) {
        let p = bracket_path(base, ev);
        save(img, &p, Format::Tiff16, 95)?;
        written.push(p);
    }
    Ok(written)
}

/// EV of a bracket file name made by [`bracket_path`], and the metered exposure's path.
fn parse_bracket(path: &Path) -> Option<(std::path::PathBuf, f32)> {
    let stem = path.file_stem()?.to_str()?;
    let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("tif");
    let k = stem.rfind("-ev")?;
    let ev: f32 = stem[k + 3..].parse().ok()?;
    if !stem[k + 3..].starts_with(['+', '-']) {
        return None;
    }
    Some((path.with_file_name(format!("{}.{ext}", &stem[..k])), ev))
}

/// Load a raw scan for reprocessing, with the other exposures of its HDR bracket when
/// they are beside it (any file of the bracket can be given).
pub fn load_scan(path: &Path) -> Result<crate::process::RawScan> {
    let base = match parse_bracket(path) {
        Some((b, _)) if b.exists() => b,
        _ => path.to_path_buf(),
    };
    let mut v = vec![(0.0f32, load(&base)?)];
    let stem = base
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_string();
    if let Some(dir) = base
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .or(Some(Path::new(".")))
    {
        if let Ok(rd) = std::fs::read_dir(dir) {
            let mut others: Vec<(f32, std::path::PathBuf)> = rd
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter_map(|p| {
                    let (b, ev) = parse_bracket(&p)?;
                    (b.file_stem()?.to_str()? == stem && ev != 0.0).then_some((ev, p))
                })
                .collect();
            others.sort_by(|a, b| a.0.total_cmp(&b.0));
            for (ev, p) in others {
                let img = load(&p)?;
                if img.width == v[0].1.width && img.height == v[0].1.height {
                    v.push((ev, img));
                } else {
                    log::warn!(
                        "{}: size differs from the metered exposure, ignored",
                        p.display()
                    );
                }
            }
        }
    }
    Ok(crate::process::RawScan::bracket(v))
}
