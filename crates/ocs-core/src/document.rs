//! The document of a scan: its raw exposures (DNG files) and everything edited on top of
//! them, stored in an XMP sidecar (see `docs/RAW_FORMAT.md`).

#[cfg(test)]
use crate::develop::ToolEnables;
use crate::develop::{Develop, FilmKind};
use crate::error::{Error, Result};
use crate::output::Format;
use crate::process::enhance::{Curve, Levels};
use crate::process::{scratch, DustMode, Stroke};
use crate::xmp::{self, Element};

/// Version of the sidecar layout (`ocs:FormatVersion`).
pub const FORMAT_VERSION: u32 = 1;
/// Version of the image pipeline (`ocs:ProcessVersion`).
pub const PROCESS_VERSION: u32 = 1;

/// One raw exposure (DNG file) of a document.
#[derive(Debug, Clone, PartialEq)]
pub struct ExposureRef {
    /// File name, relative to the sidecar.
    pub file: String,
    pub raw_data_unique_id: [u8; 16],
    /// Exposure relative to the metered one.
    pub ev: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    pub name: String,
    pub date: String,
    pub develop: Develop,
}

/// Another version of the same raw.
#[derive(Debug, Clone, PartialEq)]
pub struct VirtualCopy {
    pub name: String,
    pub develop: Develop,
    pub snapshots: Vec<Snapshot>,
}

/// Descriptive metadata.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Descriptive {
    pub title: String,
    pub caption: String,
    pub keywords: Vec<String>,
    pub film_stock: String,
    pub roll: String,
    pub frame_number: String,
}

/// A file exported from the document.
#[derive(Debug, Clone, PartialEq)]
pub struct ExportRecord {
    /// Virtual copy name, empty = main version.
    pub copy: String,
    /// Path relative to the sidecar.
    pub path: String,
    pub format: Format,
    pub jpeg_quality: u8,
    pub keep_ir: bool,
    pub date: String,
    /// [`develop_digest`] of the settings it was rendered with.
    pub digest: String,
}

/// The XMP sidecar of a scan.
#[derive(Debug, Clone, PartialEq)]
pub struct Document {
    pub process_version: u32,
    pub document_id: String,
    pub create_date: String,
    pub modify_date: String,
    /// The DNGs, darkest first.
    pub exposures: Vec<ExposureRef>,
    pub develop: Develop,
    pub snapshots: Vec<Snapshot>,
    pub copies: Vec<VirtualCopy>,
    pub meta: Descriptive,
    pub exports: Vec<ExportRecord>,
    /// The packet as read, to keep what other programs wrote in it.
    packet: Option<Element>,
}

// ---------------------------------------------------------------------------------------
// Small helpers

/// A new random ID (`xmp.did:` + UUID).
pub fn new_document_id() -> String {
    format!("xmp.did:{}", uuid::Uuid::new_v4().simple())
}

/// 16 random bytes for a DNG's RawDataUniqueID.
pub fn new_raw_id() -> [u8; 16] {
    *uuid::Uuid::new_v4().as_bytes()
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex16(s: &str) -> Option<[u8; 16]> {
    let s = s.trim();
    if s.len() != 32 {
        return None;
    }
    let mut out = [0u8; 16];
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

fn civil(secs: u64) -> (i64, u32, u32, u32, u32, u32) {
    let days = (secs / 86400) as i64;
    let rem = secs % 86400;
    // Howard Hinnant's civil_from_days
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (
        y,
        m,
        d,
        (rem / 3600) as u32,
        (rem / 60 % 60) as u32,
        (rem % 60) as u32,
    )
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Current time as an XMP date (UTC).
pub fn xmp_now() -> String {
    let (y, mo, d, h, mi, s) = civil(now_secs());
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}Z")
}

/// Current time as a TIFF date (UTC).
pub fn tiff_now() -> String {
    let (y, mo, d, h, mi, s) = civil(now_secs());
    format!("{y:04}:{mo:02}:{d:02} {h:02}:{mi:02}:{s:02}")
}

fn num(v: f32) -> String {
    format!("{v}")
}

fn nums(v: &[f32]) -> String {
    v.iter().map(|&x| num(x)).collect::<Vec<_>>().join(" ")
}

fn parse_nums(s: &str) -> Vec<f32> {
    s.split(|c: char| c.is_whitespace() || c == ',')
        .filter(|t| !t.is_empty())
        .filter_map(|t| t.parse().ok())
        .collect()
}

fn boolean(b: bool) -> String {
    if b { "True" } else { "False" }.into()
}

fn parse_bool(s: &str) -> Option<bool> {
    match s.trim().to_ascii_lowercase().as_str() {
        "true" | "1" => Some(true),
        "false" | "0" => Some(false),
        _ => None,
    }
}

fn err(m: impl Into<String>) -> Error {
    Error::Image(format!("XMP: {}", m.into()))
}

/// Reading the fields of a struct, keeping the default when a field is missing or bad.
struct Fields<'a>(&'a Element);

impl Fields<'_> {
    fn s(&self, name: &str) -> Option<String> {
        self.0.field(&format!("ocs:{name}"))
    }
    fn f(&self, name: &str, v: &mut f32) {
        if let Some(x) = self.s(name).and_then(|t| t.trim().parse().ok()) {
            *v = x;
        }
    }
    fn b(&self, name: &str, v: &mut bool) {
        if let Some(x) = self.s(name).as_deref().and_then(parse_bool) {
            *v = x;
        }
    }
    fn el(&self, name: &str) -> Option<&Element> {
        self.0.as_struct().child(&format!("ocs:{name}"))
    }
}

// ---------------------------------------------------------------------------------------
// Develop settings

fn curve_el(name: &str, c: &Curve) -> Element {
    let mut e = xmp::structure(name);
    let pts = c
        .points
        .iter()
        .map(|&(x, y)| format!("{},{}", num(x), num(y)))
        .collect::<Vec<_>>()
        .join(" ");
    e.push(Element::text_el("ocs:Points", pts));
    let l = &c.levels;
    e.push(Element::text_el(
        "ocs:Levels",
        nums(&[l.in_black, l.in_white, l.gamma, l.out_black, l.out_white]),
    ));
    e
}

fn read_curve(e: &Element) -> Curve {
    let f = Fields(e);
    let mut c = Curve::default();
    if let Some(p) = f.s("Points") {
        let v = parse_nums(&p);
        if v.len() >= 4 && v.len().is_multiple_of(2) {
            c.points = v.chunks(2).map(|p| (p[0], p[1])).collect();
        }
    }
    if let Some(l) = f.s("Levels") {
        if let [a, b, g, c2, d] = parse_nums(&l)[..] {
            c.levels = Levels {
                in_black: a,
                in_white: b,
                gamma: g,
                out_black: c2,
                out_white: d,
            };
        }
    }
    c
}

fn film_kind_name(k: FilmKind) -> &'static str {
    match k {
        FilmKind::Positive => "Positive",
        FilmKind::NegColor => "ColorNegative",
        FilmKind::NegMono => "BwNegative",
    }
}

fn polarity_name(p: scratch::Polarity) -> &'static str {
    match p {
        scratch::Polarity::Bright => "Bright",
        scratch::Polarity::Dark => "Dark",
        scratch::Polarity::Both => "Both",
    }
}

/// `ocs:Develop` (or another name) for a develop setting. Every property is written.
pub fn develop_el(name: &str, d: &Develop) -> Element {
    let p = &d.proc;
    let en = &d.enables;
    let mut e = xmp::structure(name);
    let mut t = |k: &str, v: String| e.push(Element::text_el(&format!("ocs:{k}"), v));
    t("FilmKind", film_kind_name(d.film_kind).into());
    t("Grayscale", boolean(d.grayscale));
    if let Some(b) = p.film_base {
        t("FilmBase", nums(&b));
    }
    t("AutoLevels", num(p.auto_levels));
    t("NegativeClip", num(p.negative_clip));
    t("NegativeWhiteClip", num(p.negative_white_clip));
    t("EnableIce", boolean(en.ice));
    t("Dust", p.dust.label().into());
    t("DustOnBw", boolean(p.dust_on_bw));
    t("Unscratch", num(p.unscratch));
    t("ScratchPolarity", polarity_name(p.scratch_polarity).into());
    t("Despot", boolean(p.despot));
    t("EnablePostProcessing", boolean(en.post_processing));
    t("RestoreColors", num(p.restore_colors));
    t("Grain", num(p.grain));
    let sh = &p.shadows_highlights;
    t("EnableShadowsHighlights", boolean(en.shadows_highlights));
    for (k, r) in [("Shadows", &sh.shadows), ("Highlights", &sh.highlights)] {
        t(&format!("{k}Amount"), num(r.amount));
        t(&format!("{k}Tone"), num(r.tone));
        t(&format!("{k}Radius"), num(r.radius));
    }
    t("ShadowsHighlightsColor", num(sh.color));
    t("MidtoneContrast", num(sh.midtone_contrast));
    t("HighlightClarity", num(sh.highlight_clarity));
    t("EnableColorBalance", boolean(en.color_balance));
    t("Brightness", num(p.brightness));
    t("Contrast", num(p.contrast));
    t("ColorBalance", nums(&p.color_balance));
    t("Gamma", num(p.gamma));
    t("Saturation", num(p.saturation));
    t("EnableCurves", boolean(en.curves));
    t("EnableLch", boolean(en.lch));
    t("EnableUnsharpMask", boolean(en.usm));
    t("Sharpen", num(p.sharpen));
    t("SharpenRadius", num(p.sharpen_radius));
    t("SharpenThreshold", num(p.sharpen_threshold));
    t("EnableLocal", boolean(en.local));
    t("HdrFusion", num(p.hdr_fusion));
    t("Straighten", num(p.straighten));
    if let Some(c) = p.crop {
        t("Crop", nums(&c));
    }
    t("Rotate", (p.rotate % 4).to_string());
    t("Flip", boolean(p.flip));
    e.push(curve_el("ocs:Curve", &p.curve));
    for (n, c) in ["ocs:CurveRed", "ocs:CurveGreen", "ocs:CurveBlue"]
        .iter()
        .zip(&p.channel_curves)
    {
        e.push(curve_el(n, c));
    }
    e.push(curve_el("ocs:LchLightness", &p.lch.lightness));
    e.push(curve_el("ocs:LchChroma", &p.lch.chroma));
    e.push(curve_el("ocs:LchHue", &p.lch.hue));
    let strokes = p
        .local
        .iter()
        .map(|s| {
            let mut li = Element::new("rdf:li").with_attr("rdf:parseType", "Resource");
            li.push(Element::text_el("ocs:EV", num(s.ev)));
            li.push(Element::text_el("ocs:Radius", num(s.radius)));
            li.push(Element::text_el("ocs:Feather", num(s.feather)));
            let pts: Vec<f32> = s.points.iter().flat_map(|p| [p[0], p[1]]).collect();
            li.push(Element::text_el("ocs:Points", nums(&pts)));
            li
        })
        .collect();
    e.push(xmp::array("ocs:Strokes", "rdf:Seq", strokes));
    e
}

/// Read a develop setting; missing properties keep their default.
pub fn read_develop(e: &Element) -> Develop {
    let f = Fields(e);
    let mut d = Develop::default();
    if let Some(k) = f.s("FilmKind") {
        d.film_kind = match k.trim() {
            "ColorNegative" => FilmKind::NegColor,
            "BwNegative" => FilmKind::NegMono,
            _ => FilmKind::Positive,
        };
    }
    f.b("Grayscale", &mut d.grayscale);
    let en = &mut d.enables;
    f.b("EnableIce", &mut en.ice);
    f.b("EnablePostProcessing", &mut en.post_processing);
    f.b("EnableShadowsHighlights", &mut en.shadows_highlights);
    f.b("EnableColorBalance", &mut en.color_balance);
    f.b("EnableCurves", &mut en.curves);
    f.b("EnableLch", &mut en.lch);
    f.b("EnableUnsharpMask", &mut en.usm);
    f.b("EnableLocal", &mut en.local);
    let p = &mut d.proc;
    if let Some(v) = f.s("FilmBase").map(|s| parse_nums(&s)) {
        if let [r, g, b] = v[..] {
            p.film_base = Some([r, g, b]);
        }
    }
    f.f("AutoLevels", &mut p.auto_levels);
    f.f("NegativeClip", &mut p.negative_clip);
    f.f("NegativeWhiteClip", &mut p.negative_white_clip);
    if let Some(m) = f.s("Dust") {
        if let Some(m) = DustMode::ALL.iter().find(|x| x.label() == m.trim()) {
            p.dust = *m;
        }
    }
    f.b("DustOnBw", &mut p.dust_on_bw);
    f.f("Unscratch", &mut p.unscratch);
    if let Some(v) = f.s("ScratchPolarity") {
        p.scratch_polarity = match v.trim() {
            "Bright" => scratch::Polarity::Bright,
            "Dark" => scratch::Polarity::Dark,
            _ => scratch::Polarity::Both,
        };
    }
    f.b("Despot", &mut p.despot);
    f.f("RestoreColors", &mut p.restore_colors);
    f.f("Grain", &mut p.grain);
    let sh = &mut p.shadows_highlights;
    for (k, r) in [
        ("Shadows", &mut sh.shadows),
        ("Highlights", &mut sh.highlights),
    ] {
        f.f(&format!("{k}Amount"), &mut r.amount);
        f.f(&format!("{k}Tone"), &mut r.tone);
        f.f(&format!("{k}Radius"), &mut r.radius);
    }
    f.f("ShadowsHighlightsColor", &mut sh.color);
    f.f("MidtoneContrast", &mut sh.midtone_contrast);
    f.f("HighlightClarity", &mut sh.highlight_clarity);
    f.f("Brightness", &mut p.brightness);
    f.f("Contrast", &mut p.contrast);
    if let Some(v) = f.s("ColorBalance").map(|s| parse_nums(&s)) {
        if let [r, g, b] = v[..] {
            p.color_balance = [r, g, b];
        }
    }
    f.f("Gamma", &mut p.gamma);
    f.f("Saturation", &mut p.saturation);
    f.f("Sharpen", &mut p.sharpen);
    f.f("SharpenRadius", &mut p.sharpen_radius);
    f.f("SharpenThreshold", &mut p.sharpen_threshold);
    f.f("HdrFusion", &mut p.hdr_fusion);
    f.f("Straighten", &mut p.straighten);
    if let Some(v) = f.s("Crop").map(|s| parse_nums(&s)) {
        if let [l, t, r, b] = v[..] {
            p.crop = Some([l, t, r, b]);
        }
    }
    if let Some(r) = f.s("Rotate").and_then(|s| s.trim().parse::<u8>().ok()) {
        p.rotate = r % 4;
    }
    f.b("Flip", &mut p.flip);
    if let Some(c) = f.el("Curve") {
        p.curve = read_curve(c);
    }
    for (n, c) in ["CurveRed", "CurveGreen", "CurveBlue"]
        .iter()
        .zip(p.channel_curves.iter_mut())
    {
        if let Some(e) = f.el(n) {
            *c = read_curve(e);
        }
    }
    if let Some(c) = f.el("LchLightness") {
        p.lch.lightness = read_curve(c);
    }
    if let Some(c) = f.el("LchChroma") {
        p.lch.chroma = read_curve(c);
    }
    if let Some(c) = f.el("LchHue") {
        p.lch.hue = read_curve(c);
    }
    if let Some(a) = f.el("Strokes") {
        p.local = a
            .items()
            .into_iter()
            .map(|li| {
                let g = Fields(li);
                let mut s = Stroke::default();
                g.f("EV", &mut s.ev);
                g.f("Radius", &mut s.radius);
                g.f("Feather", &mut s.feather);
                s.points = g
                    .s("Points")
                    .map(|t| {
                        parse_nums(&t)
                            .chunks_exact(2)
                            .map(|c| [c[0], c[1]])
                            .collect()
                    })
                    .unwrap_or_default();
                s
            })
            .collect();
    }
    d
}

/// Digest of a develop setting (64-bit FNV-1a of its XMP form, in hex): tells whether
/// an export was made with the current settings.
pub fn develop_digest(d: &Develop) -> String {
    let mut root = Element::new("x");
    root.push(develop_el("ocs:Develop", d));
    let text = xmp::write(&root);
    let mut h: u64 = 0xcbf29ce484222325;
    for b in text.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

// ---------------------------------------------------------------------------------------
// The document

fn snapshot_el(s: &Snapshot) -> Element {
    let mut li = Element::new("rdf:li").with_attr("rdf:parseType", "Resource");
    li.push(Element::text_el("ocs:Name", s.name.clone()));
    li.push(Element::text_el("ocs:Date", s.date.clone()));
    li.push(develop_el("ocs:Develop", &s.develop));
    li
}

fn read_snapshots(e: Option<&Element>) -> Vec<Snapshot> {
    e.map(|a| {
        a.items()
            .into_iter()
            .map(|li| {
                let f = Fields(li);
                Snapshot {
                    name: f.s("Name").unwrap_or_default(),
                    date: f.s("Date").unwrap_or_default(),
                    develop: f.el("Develop").map(read_develop).unwrap_or_default(),
                }
            })
            .collect()
    })
    .unwrap_or_default()
}

fn format_name(f: Format) -> &'static str {
    match f {
        Format::Tiff16 => "Tiff16",
        Format::Tiff8 => "Tiff8",
        Format::Png16 => "Png16",
        Format::Png8 => "Png8",
        Format::Jpeg => "Jpeg",
    }
}

fn parse_format(s: &str) -> Option<Format> {
    Some(match s.trim() {
        "Tiff16" => Format::Tiff16,
        "Tiff8" => Format::Tiff8,
        "Png16" => Format::Png16,
        "Png8" => Format::Png8,
        "Jpeg" => Format::Jpeg,
        _ => return None,
    })
}

fn lang_alt(name: &str, text: &str) -> Element {
    let li = Element::text_el("rdf:li", text).with_attr("xml:lang", "x-default");
    xmp::array(name, "rdf:Alt", vec![li])
}

fn read_lang_alt(e: &Element) -> String {
    let items = e.items();
    items
        .iter()
        .find(|li| li.attr("xml:lang") == Some("x-default"))
        .or(items.first())
        .map(|li| li.text())
        .unwrap_or_else(|| e.text())
}

/// Properties of the sidecar that OpenCoolScan owns (replaced on every write). Other
/// `ocs:` properties (written by a newer version) are kept.
fn owned(name: &str) -> bool {
    matches!(
        name,
        "ocs:FormatVersion"
            | "ocs:ProcessVersion"
            | "ocs:FilmStock"
            | "ocs:Roll"
            | "ocs:FrameNumber"
            | "ocs:Exposures"
            | "ocs:Develop"
            | "ocs:Snapshots"
            | "ocs:VirtualCopies"
            | "ocs:Exports"
            | "dc:title"
            | "dc:description"
            | "dc:subject"
            | "xmp:CreatorTool"
            | "xmp:CreateDate"
            | "xmp:ModifyDate"
            | "xmpMM:DocumentID"
    )
}

impl Document {
    /// A new document for these exposures, with default settings.
    pub fn new(exposures: Vec<ExposureRef>) -> Document {
        let now = xmp_now();
        Document {
            process_version: PROCESS_VERSION,
            document_id: new_document_id(),
            create_date: now.clone(),
            modify_date: now,
            exposures,
            develop: Develop::default(),
            snapshots: vec![],
            copies: vec![],
            meta: Descriptive::default(),
            exports: vec![],
            packet: None,
        }
    }

    pub fn from_xmp(text: &str) -> Result<Document> {
        let root = xmp::parse(text)?;
        let prop = |n: &str| root.property(n);
        let text_of = |n: &str| prop(n).map(|e| e.text());
        let mut d = Document::new(vec![]);
        if let Some(v) = text_of("ocs:FormatVersion").and_then(|v| v.parse::<u32>().ok()) {
            if v > FORMAT_VERSION {
                return Err(err(format!(
                    "this sidecar was written in format {v}; this version of OpenCoolScan reads format {FORMAT_VERSION} and older"
                )));
            }
        }
        d.process_version = text_of("ocs:ProcessVersion")
            .and_then(|v| v.parse().ok())
            .unwrap_or(PROCESS_VERSION);
        if let Some(id) = text_of("xmpMM:DocumentID").filter(|s| !s.is_empty()) {
            d.document_id = id;
        }
        if let Some(v) = text_of("xmp:CreateDate") {
            d.create_date = v;
        }
        if let Some(v) = text_of("xmp:ModifyDate") {
            d.modify_date = v;
        }
        if let Some(a) = prop("ocs:Exposures") {
            d.exposures = a
                .items()
                .into_iter()
                .filter_map(|li| {
                    let f = Fields(li);
                    Some(ExposureRef {
                        file: f.s("File")?,
                        raw_data_unique_id: f
                            .s("RawDataUniqueID")
                            .and_then(|s| unhex16(&s))
                            .unwrap_or([0; 16]),
                        ev: f.s("EV").and_then(|s| s.trim().parse().ok()).unwrap_or(0.0),
                    })
                })
                .collect();
        }
        if let Some(e) = prop("ocs:Develop") {
            d.develop = read_develop(&e);
        }
        d.snapshots = read_snapshots(prop("ocs:Snapshots").as_ref());
        if let Some(a) = prop("ocs:VirtualCopies") {
            d.copies = a
                .items()
                .into_iter()
                .map(|li| {
                    let f = Fields(li);
                    VirtualCopy {
                        name: f.s("Name").unwrap_or_default(),
                        develop: f.el("Develop").map(read_develop).unwrap_or_default(),
                        snapshots: read_snapshots(f.el("Snapshots")),
                    }
                })
                .collect();
        }
        if let Some(e) = prop("dc:title") {
            d.meta.title = read_lang_alt(&e);
        }
        if let Some(e) = prop("dc:description") {
            d.meta.caption = read_lang_alt(&e);
        }
        if let Some(e) = prop("dc:subject") {
            d.meta.keywords = e.items().into_iter().map(|li| li.text()).collect();
        }
        d.meta.film_stock = text_of("ocs:FilmStock").unwrap_or_default();
        d.meta.roll = text_of("ocs:Roll").unwrap_or_default();
        d.meta.frame_number = text_of("ocs:FrameNumber").unwrap_or_default();
        if let Some(a) = prop("ocs:Exports") {
            d.exports = a
                .items()
                .into_iter()
                .filter_map(|li| {
                    let f = Fields(li);
                    Some(ExportRecord {
                        copy: f.s("Copy").unwrap_or_default(),
                        path: f.s("Path")?,
                        format: f.s("Format").and_then(|s| parse_format(&s))?,
                        jpeg_quality: f
                            .s("JpegQuality")
                            .and_then(|s| s.trim().parse().ok())
                            .unwrap_or(95),
                        keep_ir: f
                            .s("KeepIr")
                            .as_deref()
                            .and_then(parse_bool)
                            .unwrap_or(false),
                        date: f.s("Date").unwrap_or_default(),
                        digest: f.s("DevelopDigest").unwrap_or_default(),
                    })
                })
                .collect();
        }
        d.packet = Some(root);
        Ok(d)
    }

    /// The sidecar's XMP packet: OpenCoolScan's properties written fresh, everything else
    /// read from the file kept as it was.
    pub fn to_xmp(&self) -> String {
        let mut root = self.packet.clone().unwrap_or_else(xmp::empty_packet);
        root.remove_properties(&owned);
        let desc = root.description_mut();
        desc.set_attr("ocs:FormatVersion", FORMAT_VERSION.to_string());
        desc.set_attr("ocs:ProcessVersion", self.process_version.to_string());
        desc.set_attr("xmpMM:DocumentID", self.document_id.clone());
        desc.set_attr(
            "xmp:CreatorTool",
            format!("OpenCoolScan {}", env!("CARGO_PKG_VERSION")),
        );
        desc.set_attr("xmp:CreateDate", self.create_date.clone());
        desc.set_attr("xmp:ModifyDate", self.modify_date.clone());
        let m = &self.meta;
        if !m.film_stock.is_empty() {
            desc.set_attr("ocs:FilmStock", m.film_stock.clone());
        }
        if !m.roll.is_empty() {
            desc.set_attr("ocs:Roll", m.roll.clone());
        }
        if !m.frame_number.is_empty() {
            desc.set_attr("ocs:FrameNumber", m.frame_number.clone());
        }
        if !m.title.is_empty() {
            desc.push(lang_alt("dc:title", &m.title));
        }
        if !m.caption.is_empty() {
            desc.push(lang_alt("dc:description", &m.caption));
        }
        if !m.keywords.is_empty() {
            let items = m
                .keywords
                .iter()
                .map(|k| Element::text_el("rdf:li", k.clone()))
                .collect();
            desc.push(xmp::array("dc:subject", "rdf:Bag", items));
        }
        let exps = self
            .exposures
            .iter()
            .map(|x| {
                let mut li = Element::new("rdf:li").with_attr("rdf:parseType", "Resource");
                li.push(Element::text_el("ocs:File", x.file.clone()));
                li.push(Element::text_el(
                    "ocs:RawDataUniqueID",
                    hex(&x.raw_data_unique_id),
                ));
                li.push(Element::text_el("ocs:EV", num(x.ev)));
                li
            })
            .collect();
        desc.push(xmp::array("ocs:Exposures", "rdf:Seq", exps));
        desc.push(develop_el("ocs:Develop", &self.develop));
        if !self.snapshots.is_empty() {
            let items = self.snapshots.iter().map(snapshot_el).collect();
            desc.push(xmp::array("ocs:Snapshots", "rdf:Seq", items));
        }
        if !self.copies.is_empty() {
            let items = self
                .copies
                .iter()
                .map(|c| {
                    let mut li = Element::new("rdf:li").with_attr("rdf:parseType", "Resource");
                    li.push(Element::text_el("ocs:Name", c.name.clone()));
                    li.push(develop_el("ocs:Develop", &c.develop));
                    if !c.snapshots.is_empty() {
                        let s = c.snapshots.iter().map(snapshot_el).collect();
                        li.push(xmp::array("ocs:Snapshots", "rdf:Seq", s));
                    }
                    li
                })
                .collect();
            desc.push(xmp::array("ocs:VirtualCopies", "rdf:Seq", items));
        }
        if !self.exports.is_empty() {
            let items = self
                .exports
                .iter()
                .map(|x| {
                    let mut li = Element::new("rdf:li").with_attr("rdf:parseType", "Resource");
                    li.push(Element::text_el("ocs:Copy", x.copy.clone()));
                    li.push(Element::text_el("ocs:Path", x.path.clone()));
                    li.push(Element::text_el("ocs:Format", format_name(x.format)));
                    li.push(Element::text_el(
                        "ocs:JpegQuality",
                        x.jpeg_quality.to_string(),
                    ));
                    li.push(Element::text_el("ocs:KeepIr", boolean(x.keep_ir)));
                    li.push(Element::text_el("ocs:Date", x.date.clone()));
                    li.push(Element::text_el("ocs:DevelopDigest", x.digest.clone()));
                    li
                })
                .collect();
            desc.push(xmp::array("ocs:Exports", "rdf:Seq", items));
        }
        xmp::write(&root)
    }

    pub fn load(path: &std::path::Path) -> Result<Document> {
        let text = std::fs::read_to_string(path)?;
        Document::from_xmp(&text).map_err(|e| err(format!("{}: {e}", path.display())))
    }

    /// Write the sidecar (atomically), updating its modification date.
    pub fn save(&mut self, path: &std::path::Path) -> Result<()> {
        self.modify_date = xmp_now();
        let text = self.to_xmp();
        crate::output::write_atomic(path, text.as_bytes())?;
        self.packet = Some(xmp::parse(&text)?);
        Ok(())
    }

    /// The develop setting of a version: `""` = main version, else a virtual copy.
    pub fn develop_of(&self, copy: &str) -> Option<&Develop> {
        if copy.is_empty() {
            Some(&self.develop)
        } else {
            self.copies
                .iter()
                .find(|c| c.name == copy)
                .map(|c| &c.develop)
        }
    }

    pub fn develop_of_mut(&mut self, copy: &str) -> Option<&mut Develop> {
        if copy.is_empty() {
            Some(&mut self.develop)
        } else {
            self.copies
                .iter_mut()
                .find(|c| c.name == copy)
                .map(|c| &mut c.develop)
        }
    }

    pub fn snapshots_of_mut(&mut self, copy: &str) -> Option<&mut Vec<Snapshot>> {
        if copy.is_empty() {
            Some(&mut self.snapshots)
        } else {
            self.copies
                .iter_mut()
                .find(|c| c.name == copy)
                .map(|c| &mut c.snapshots)
        }
    }

    /// The last export of a version.
    pub fn last_export(&self, copy: &str) -> Option<&ExportRecord> {
        self.exports.iter().rev().find(|x| x.copy == copy)
    }

    /// Whether the last export of a version was made with other settings than its
    /// current ones (`None`: never exported).
    pub fn export_outdated(&self, copy: &str) -> Option<bool> {
        let d = self.develop_of(copy)?;
        self.last_export(copy)
            .map(|x| x.digest != develop_digest(d))
    }

    /// Record an export (replacing an earlier export of the same version to the same
    /// path).
    pub fn record_export(&mut self, rec: ExportRecord) {
        self.exports
            .retain(|x| !(x.copy == rec.copy && x.path == rec.path));
        self.exports.push(rec);
    }
}

impl Document {
    /// The XMP packet embedded in an export of version `copy`: a link back to this
    /// document (`source` = path of the sidecar relative to the export), its descriptive
    /// metadata and, with `with_develop`, a copy of the settings.
    pub fn export_xmp(&self, copy: &str, source: &str, with_develop: bool) -> String {
        let mut root = xmp::empty_packet();
        let d = root.description_mut();
        d.set_attr("ocs:Source", source);
        d.set_attr("ocs:Copy", copy);
        d.set_attr(
            "xmp:CreatorTool",
            format!("OpenCoolScan {}", env!("CARGO_PKG_VERSION")),
        );
        let mut from = xmp::structure("xmpMM:DerivedFrom");
        from.push(Element::text_el(
            "stRef:documentID",
            self.document_id.clone(),
        ));
        d.push(from);
        let m = &self.meta;
        if !m.title.is_empty() {
            d.push(lang_alt("dc:title", &m.title));
        }
        if !m.caption.is_empty() {
            d.push(lang_alt("dc:description", &m.caption));
        }
        if !m.keywords.is_empty() {
            let items = m
                .keywords
                .iter()
                .map(|k| Element::text_el("rdf:li", k.clone()))
                .collect();
            d.push(xmp::array("dc:subject", "rdf:Bag", items));
        }
        if with_develop {
            if let Some(dev) = self.develop_of(copy) {
                d.push(develop_el("ocs:Develop", dev));
            }
        }
        xmp::write(&root)
    }
}

/// The link an export's XMP packet holds: (document ID, sidecar path relative to the
/// export, version).
pub fn read_export_link(text: &str) -> Option<(String, String, String)> {
    let root = xmp::parse(text).ok()?;
    let id = root
        .property("xmpMM:DerivedFrom")?
        .field("stRef:documentID")?;
    let source = root.property("ocs:Source")?.text();
    let copy = root
        .property("ocs:Copy")
        .map(|e| e.text())
        .unwrap_or_default();
    Some((id, source, copy))
}

// ---------------------------------------------------------------------------------------
// Scan metadata embedded in each DNG

/// How an exposure was scanned (fixed; embedded in its DNG).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ScanInfo {
    /// The document the exposure was scanned for.
    pub document_id: String,
    /// Same in every DNG of one bracket.
    pub bracket_id: String,
    pub ev: f32,
    pub scanner: String,
    pub firmware: String,
    pub adapter: String,
    pub frame: u32,
    pub frame_offset_mm: f32,
    /// Left, top, width, height in mm; `None` = whole frame.
    pub area_mm: Option<[f32; 4]>,
    pub dpi: u32,
    pub bits: u8,
    pub hardware_samples: u8,
    pub passes: u32,
    pub infrared: bool,
    pub auto_exposure: String,
    /// Multiplier, r, g, b as actually used.
    pub exposure: [f32; 4],
    pub analog_gain: [f32; 3],
    pub focus: String,
    pub focus_position: u32,
    pub date: String,
}

impl ScanInfo {
    pub fn to_xmp(&self) -> String {
        let mut root = xmp::empty_packet();
        let d = root.description_mut();
        d.set_attr("xmpMM:DocumentID", self.document_id.clone());
        d.set_attr("ocs:FormatVersion", FORMAT_VERSION.to_string());
        d.set_attr("ocs:BracketID", self.bracket_id.clone());
        d.set_attr("ocs:EV", num(self.ev));
        d.set_attr("xmp:CreateDate", self.date.clone());
        d.set_attr(
            "xmp:CreatorTool",
            format!("OpenCoolScan {}", env!("CARGO_PKG_VERSION")),
        );
        let mut s = xmp::structure("ocs:Scan");
        let mut t = |k: &str, v: String| s.push(Element::text_el(&format!("ocs:{k}"), v));
        t("Scanner", self.scanner.clone());
        t("Firmware", self.firmware.clone());
        t("Adapter", self.adapter.clone());
        t("Frame", self.frame.to_string());
        t("FrameOffsetMm", num(self.frame_offset_mm));
        if let Some(a) = self.area_mm {
            t("AreaMm", nums(&a));
        }
        t("Dpi", self.dpi.to_string());
        t("Bits", self.bits.to_string());
        t("HardwareSamples", self.hardware_samples.to_string());
        t("Passes", self.passes.to_string());
        t("Infrared", boolean(self.infrared));
        t("AutoExposure", self.auto_exposure.clone());
        t("Exposure", nums(&self.exposure));
        t("AnalogGain", nums(&self.analog_gain));
        t("Focus", self.focus.clone());
        t("FocusPosition", self.focus_position.to_string());
        d.push(s);
        xmp::write(&root)
    }

    pub fn from_xmp(text: &str) -> Result<ScanInfo> {
        let root = xmp::parse(text)?;
        let p = |n: &str| root.property(n).map(|e| e.text()).unwrap_or_default();
        let mut i = ScanInfo {
            document_id: p("xmpMM:DocumentID"),
            bracket_id: p("ocs:BracketID"),
            ev: p("ocs:EV").trim().parse().unwrap_or(0.0),
            date: p("xmp:CreateDate"),
            ..Default::default()
        };
        if let Some(s) = root.property("ocs:Scan") {
            let f = Fields(&s);
            let g = |k: &str| f.s(k).unwrap_or_default();
            let n = |k: &str| g(k).trim().parse::<u32>().unwrap_or(0);
            i.scanner = g("Scanner");
            i.firmware = g("Firmware");
            i.adapter = g("Adapter");
            i.frame = n("Frame");
            f.f("FrameOffsetMm", &mut i.frame_offset_mm);
            if let [a, b, c, d] = parse_nums(&g("AreaMm"))[..] {
                i.area_mm = Some([a, b, c, d]);
            }
            i.dpi = n("Dpi");
            i.bits = n("Bits") as u8;
            i.hardware_samples = n("HardwareSamples") as u8;
            i.passes = n("Passes");
            f.b("Infrared", &mut i.infrared);
            i.auto_exposure = g("AutoExposure");
            if let [a, b, c, d] = parse_nums(&g("Exposure"))[..] {
                i.exposure = [a, b, c, d];
            }
            if let [a, b, c] = parse_nums(&g("AnalogGain"))[..] {
                i.analog_gain = [a, b, c];
            }
            i.focus = g("Focus");
            i.focus_position = n("FocusPosition");
        }
        Ok(i)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::shadows::{ShadowsHighlights, ToneRange};

    fn changed_develop() -> Develop {
        let mut d = Develop::default();
        let p = &mut d.proc;
        p.film_base = Some([0.8, 0.5, 0.3]);
        p.auto_levels = 0.001;
        p.negative_clip = 0.01;
        p.negative_white_clip = 0.02;
        p.dust = DustMode::Strong;
        p.dust_on_bw = true;
        p.unscratch = 0.4;
        p.scratch_polarity = scratch::Polarity::Dark;
        p.despot = true;
        p.restore_colors = 0.3;
        p.grain = 0.2;
        p.shadows_highlights = ShadowsHighlights {
            shadows: ToneRange {
                amount: 0.35,
                tone: 0.4,
                radius: 120.0,
            },
            highlights: ToneRange {
                amount: 0.15,
                tone: 0.6,
                radius: 80.0,
            },
            color: -0.1,
            midtone_contrast: 0.25,
            highlight_clarity: 0.4,
        };
        p.brightness = -0.1;
        p.contrast = 0.2;
        p.color_balance = [0.1, -0.2, 0.05];
        p.gamma = 1.2;
        p.saturation = 1.1;
        p.curve = Curve {
            points: vec![(0.0, 0.0), (0.25, 0.21), (0.75, 0.8), (1.0, 1.0)],
            levels: Levels {
                in_black: 0.02,
                in_white: 0.97,
                gamma: 1.1,
                out_black: 0.01,
                out_white: 0.99,
            },
        };
        p.channel_curves[2].points = vec![(0.0, 0.05), (1.0, 0.9)];
        p.lch.hue.points = vec![(0.0, 0.1), (1.0, 1.0)];
        p.sharpen = 0.5;
        p.sharpen_radius = 1.5;
        p.sharpen_threshold = 0.02;
        p.hdr_fusion = 0.7;
        p.local = vec![
            Stroke {
                ev: -0.5,
                radius: 0.04,
                feather: 0.3,
                points: vec![[0.41203, 0.33018], [0.41377, 0.33102]],
            },
            Stroke::default(),
        ];
        p.straighten = -1.25;
        p.crop = Some([0.1, 0.05, 0.9, 0.95]);
        p.rotate = 3;
        p.flip = true;
        d.film_kind = FilmKind::NegColor;
        d.grayscale = true;
        d.enables = ToolEnables {
            curves: false,
            color_balance: false,
            usm: false,
            lch: false,
            ice: true,
            post_processing: true,
            shadows_highlights: false,
            local: false,
        };
        d
    }

    fn doc() -> Document {
        let mut d = Document::new(vec![
            ExposureRef {
                file: "photo07_ev-1.5.dng".into(),
                raw_data_unique_id: [1; 16],
                ev: -1.5,
            },
            ExposureRef {
                file: "photo07.dng".into(),
                raw_data_unique_id: [2; 16],
                ev: 0.0,
            },
        ]);
        d.develop = changed_develop();
        d
    }

    #[test]
    fn develop_round_trips_with_every_setting_changed() {
        let d = doc();
        let back = Document::from_xmp(&d.to_xmp()).unwrap();
        assert_eq!(back.develop, d.develop);
        assert_eq!(back.exposures, d.exposures);
        assert_eq!(back.document_id, d.document_id);
        assert_eq!(back.process_version, PROCESS_VERSION);
    }

    #[test]
    fn missing_properties_take_defaults_and_unknown_ones_are_ignored() {
        let x = format!(
            r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="{}">
            <rdf:Description rdf:about="" xmlns:ocs="{}" ocs:FormatVersion="1">
              <ocs:Develop rdf:parseType="Resource">
                <ocs:Gamma>1.5</ocs:Gamma>
                <ocs:SomethingFromTheFuture>42</ocs:SomethingFromTheFuture>
              </ocs:Develop>
              <ocs:NewTopLevel>kept</ocs:NewTopLevel>
            </rdf:Description></rdf:RDF></x:xmpmeta>"#,
            xmp::NS_RDF,
            xmp::NS_OCS
        );
        let d = Document::from_xmp(&x).unwrap();
        let mut want = Develop::default();
        want.proc.gamma = 1.5;
        assert_eq!(d.develop, want);
        // a property of a newer version survives a rewrite
        assert!(d
            .to_xmp()
            .contains("<ocs:NewTopLevel>kept</ocs:NewTopLevel>"));
    }

    #[test]
    fn an_old_sidecar_with_digital_dee_or_highlight_recovery_opens_without_them() {
        let x = format!(
            r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="{}">
            <rdf:Description rdf:about="" xmlns:ocs="{}" ocs:FormatVersion="1">
              <ocs:Develop rdf:parseType="Resource">
                <ocs:EnableDee>True</ocs:EnableDee>
                <ocs:Shadows>0.6</ocs:Shadows>
                <ocs:Highlights>0.4</ocs:Highlights>
                <ocs:HighlightRecovery>0.7</ocs:HighlightRecovery>
                <ocs:HighlightClarity>0.3</ocs:HighlightClarity>
                <ocs:Gamma>1.5</ocs:Gamma>
              </ocs:Develop>
            </rdf:Description></rdf:RDF></x:xmpmeta>"#,
            xmp::NS_RDF,
            xmp::NS_OCS
        );
        let d = Document::from_xmp(&x).unwrap();
        let sh = d.develop.proc.shadows_highlights;
        assert_eq!((sh.shadows.amount, sh.highlights.amount), (0.0, 0.0));
        // Highlight Clarity is now part of Shadows/Highlights, under the same name
        assert_eq!(sh.highlight_clarity, 0.3);
        assert_eq!(d.develop.proc.gamma, 1.5);
        // and they are not written back
        let out = d.to_xmp();
        assert!(!out.contains("Dee"), "{out}");
        assert!(!out.contains("HighlightRecovery"), "{out}");
    }

    #[test]
    fn other_programs_properties_survive_a_rewrite() {
        let x = format!(
            r#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
            <x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="{}">
            <rdf:Description rdf:about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/"
               xmlns:digiKam="http://www.digikam.org/ns/1.0/" xmp:Rating="4">
              <digiKam:TagsList><rdf:Seq><rdf:li>Family/Holidays</rdf:li></rdf:Seq></digiKam:TagsList>
            </rdf:Description></rdf:RDF></x:xmpmeta>
            <?xpacket end="w"?>"#,
            xmp::NS_RDF
        );
        let mut d = Document::from_xmp(&x).unwrap();
        d.develop.proc.gamma = 2.0;
        d.meta.title = "Beach".into();
        let out = d.to_xmp();
        assert!(out.contains("Family/Holidays"), "{out}");
        assert!(out.contains("xmp:Rating=\"4\""), "{out}");
        let back = Document::from_xmp(&out).unwrap();
        assert_eq!(back.develop.proc.gamma, 2.0);
        assert_eq!(back.meta.title, "Beach");
        // written twice: our properties are replaced, not repeated
        let again = back.to_xmp();
        assert_eq!(again.matches("<ocs:Develop").count(), 1, "{again}");
    }

    #[test]
    fn reads_properties_as_attributes_or_in_separate_descriptions() {
        // the way exiftool may rewrite the file: one description per namespace,
        // simple values as attributes, structs as nested descriptions
        let x = format!(
            r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="{}">
            <rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/">
              <dc:title><rdf:Alt><rdf:li xml:lang="x-default">Roll 12</rdf:li></rdf:Alt></dc:title>
            </rdf:Description>
            <rdf:Description rdf:about="" xmlns:o="{}" o:FilmStock="Portra 400">
              <o:Develop><rdf:Description o:Gamma="0.9" o:FilmKind="BwNegative"/></o:Develop>
            </rdf:Description></rdf:RDF></x:xmpmeta>"#,
            xmp::NS_RDF,
            xmp::NS_OCS
        );
        let d = Document::from_xmp(&x).unwrap();
        assert_eq!(d.meta.title, "Roll 12");
        assert_eq!(d.meta.film_stock, "Portra 400");
        assert_eq!(d.develop.proc.gamma, 0.9);
        assert_eq!(d.develop.film_kind, FilmKind::NegMono);
    }

    #[test]
    fn snapshots_copies_metadata_and_exports_round_trip() {
        let mut d = doc();
        d.snapshots.push(Snapshot {
            name: "Before curves".into(),
            date: "2026-12-04T10:12:00Z".into(),
            develop: Develop::default(),
        });
        d.copies.push(VirtualCopy {
            name: "BW".into(),
            develop: changed_develop(),
            snapshots: vec![Snapshot {
                name: "Flat & <grey>".into(),
                date: "2026-12-04T10:13:00Z".into(),
                develop: Develop::default(),
            }],
        });
        d.meta = Descriptive {
            title: "Beach".into(),
            caption: "Mum & dad, \"1987\"".into(),
            keywords: vec!["sea".into(), "summer".into()],
            film_stock: "Kodak Portra 400".into(),
            roll: "12".into(),
            frame_number: "7".into(),
        };
        d.exports.push(ExportRecord {
            copy: String::new(),
            path: "../photo07.tif".into(),
            format: Format::Tiff16,
            jpeg_quality: 95,
            keep_ir: false,
            date: "2026-12-04T10:15:00Z".into(),
            digest: develop_digest(&d.develop),
        });
        d.exports.push(ExportRecord {
            copy: "BW".into(),
            path: "../photo07-BW.jpg".into(),
            format: Format::Jpeg,
            jpeg_quality: 88,
            keep_ir: true,
            date: "2026-12-04T10:16:00Z".into(),
            digest: "0123456789abcdef".into(),
        });
        let back = Document::from_xmp(&d.to_xmp()).unwrap();
        assert_eq!(back.snapshots, d.snapshots);
        assert_eq!(back.copies, d.copies);
        assert_eq!(back.meta, d.meta);
        assert_eq!(back.exports, d.exports);
    }

    #[test]
    fn digest_follows_the_develop_settings() {
        let a = changed_develop();
        let mut b = a.clone();
        assert_eq!(develop_digest(&a), develop_digest(&b));
        b.proc.gamma += 0.01;
        assert_ne!(develop_digest(&a), develop_digest(&b));
    }

    #[test]
    fn scan_info_round_trips() {
        let s = ScanInfo {
            document_id: "xmp.did:abc".into(),
            bracket_id: "9b2e".into(),
            ev: -1.5,
            scanner: "LS-40 ED".into(),
            firmware: "1.20".into(),
            adapter: "SA-21".into(),
            frame: 7,
            frame_offset_mm: 0.25,
            area_mm: Some([0.0, 0.5, 24.0, 36.0]),
            dpi: 2900,
            bits: 14,
            hardware_samples: 1,
            passes: 2,
            infrared: true,
            auto_exposure: "Smart".into(),
            exposure: [1.0, 1.1, 0.9, 1.2],
            analog_gain: [1.0, 1.0, 1.05],
            focus: "AutoCentre".into(),
            focus_position: 161,
            date: "2026-12-04T10:00:00Z".into(),
        };
        assert_eq!(ScanInfo::from_xmp(&s.to_xmp()).unwrap(), s);
    }
}
