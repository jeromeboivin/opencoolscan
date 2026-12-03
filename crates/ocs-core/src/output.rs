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
