//! Writing images: TIFF (8/16-bit, gray/RGB/RGB+IR, with DPI), PNG, JPEG.

use std::fs::File;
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

/// Write `data` to `path` safely: to a temporary file in the same folder, flushed, then
/// renamed over the target, so a crash never leaves a half-written file.
pub fn write_atomic(path: &Path, data: &[u8]) -> Result<()> {
    use std::io::Write;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = path.with_file_name(format!(".{name}.tmp-{}", std::process::id()));
    let res = (|| {
        let mut f = File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    Ok(res?)
}

fn to8(d: &[u16]) -> Vec<u8> {
    d.iter()
        .map(|&v| ((v as u32 * 255 + 32767) / 65535) as u8)
        .collect()
}

pub fn save(img: &RawImage, path: &Path, fmt: Format, jpeg_quality: u8) -> Result<()> {
    save_with_xmp(img, path, fmt, jpeg_quality, None)
}

/// [`save`], with an XMP packet embedded (TIFF tag 700, JPEG APP1, PNG `iTXt`).
pub fn save_with_xmp(
    img: &RawImage,
    path: &Path,
    fmt: Format,
    jpeg_quality: u8,
    xmp: Option<&str>,
) -> Result<()> {
    match fmt {
        Format::Tiff16 | Format::Tiff8 => save_tiff(img, path, fmt == Format::Tiff16, xmp),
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
            let mut buf = vec![];
            if fmt == Format::Jpeg {
                let enc =
                    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, jpeg_quality);
                dynimg
                    .write_with_encoder(enc)
                    .map_err(|e| Error::Image(e.to_string()))?;
                if let Some(x) = xmp {
                    buf = jpeg_with_xmp(&buf, x);
                }
            } else {
                dynimg
                    .write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
                    .map_err(|e| Error::Image(e.to_string()))?;
                if let Some(x) = xmp {
                    buf = png_with_xmp(&buf, x);
                }
            }
            write_atomic(path, &buf)
        }
    }
}

/// JPEG with an XMP APP1 segment after SOI and the JFIF APP0 segment (left out, with a
/// warning, when it does not fit in 64 KB).
fn jpeg_with_xmp(jpeg: &[u8], xmp: &str) -> Vec<u8> {
    const NS: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";
    let len = 2 + NS.len() + xmp.len();
    if len > 0xFFFF || jpeg.len() < 4 {
        log::warn!(
            "XMP packet too large for a JPEG ({} bytes): not embedded",
            xmp.len()
        );
        return jpeg.to_vec();
    }
    // after SOI, and after APP0 (JFIF) when the file starts with it
    let mut at = 2;
    if jpeg[2..4] == [0xFF, 0xE0] && jpeg.len() >= 6 {
        at = (4 + u16::from_be_bytes([jpeg[4], jpeg[5]]) as usize).min(jpeg.len());
    }
    let mut out = Vec::with_capacity(jpeg.len() + len + 2);
    out.extend_from_slice(&jpeg[..at]);
    out.extend_from_slice(&[0xFF, 0xE1]);
    out.extend_from_slice(&(len as u16).to_be_bytes());
    out.extend_from_slice(NS);
    out.extend_from_slice(xmp.as_bytes());
    out.extend_from_slice(&jpeg[at..]);
    out
}

/// File extension of a format.
pub fn ext_of(f: Format) -> &'static str {
    match f {
        Format::Tiff16 | Format::Tiff8 => "tif",
        Format::Png16 | Format::Png8 => "png",
        Format::Jpeg => "jpg",
    }
}

/// PNG with an `iTXt` chunk `XML:com.adobe.xmp` before the image data.
fn png_with_xmp(png: &[u8], xmp: &str) -> Vec<u8> {
    let mut data = b"XML:com.adobe.xmp\0\0\0\0\0".to_vec();
    data.extend_from_slice(xmp.as_bytes());
    let mut chunk = (data.len() as u32).to_be_bytes().to_vec();
    let mut body = b"iTXt".to_vec();
    body.extend_from_slice(&data);
    chunk.extend_from_slice(&body);
    chunk.extend_from_slice(&crc32fast::hash(&body).to_be_bytes());
    // after the signature and IHDR (8 + 4 + 4 + 13 + 4 bytes)
    let at = 8 + 25;
    if png.len() < at {
        return png.to_vec();
    }
    let mut out = png[..at].to_vec();
    out.extend_from_slice(&chunk);
    out.extend_from_slice(&png[at..]);
    out
}

fn save_tiff(img: &RawImage, path: &Path, sixteen: bool, xmp: Option<&str>) -> Result<()> {
    let mut buf = std::io::Cursor::new(Vec::new());
    write_tiff(img, &mut buf, sixteen, xmp)?;
    write_atomic(path, buf.get_ref())
}

fn write_tiff(
    img: &RawImage,
    f: &mut std::io::Cursor<Vec<u8>>,
    sixteen: bool,
    xmp: Option<&str>,
) -> Result<()> {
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
            if let Some(x) = xmp {
                im.encoder()
                    .write_tag(tiff::tags::Tag::Unknown(700), x.as_bytes())
                    .map_err(|e| Error::Image(e.to_string()))?;
            }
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
