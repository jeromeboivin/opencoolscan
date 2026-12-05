//! `ocs` — OpenCoolScan command line.

use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use clap::{Args, Parser, Subcommand, ValueEnum};

use ocs_core::develop::{Develop, FilmKind as EditFilm, ToolEnables};
use ocs_core::document::Descriptive;
use ocs_core::library;
use ocs_core::output::{self, Format};
use ocs_core::process::shadows::ToneRange;
use ocs_core::process::{self, Curve, DustMode, FilmType, ProcessSettings, ShadowsHighlights};
use ocs_core::scanner::{AreaMm, AutoExposure, Exposure, Focus, Progress, ScanParams, Scanner};
use ocs_core::sim::{FilmKind, SimConfig};
use ocs_core::{transport, workflow, RawImage};

#[derive(Parser)]
#[command(
    name = "ocs",
    version,
    about = "OpenCoolScan — open-source Nikon Scan replacement for the Coolscan IV ED (LS-40)"
)]
struct Cli {
    /// Use the built-in simulated LS-40 instead of real hardware.
    #[arg(long, global = true)]
    sim: bool,
    /// Film loaded in the simulator.
    #[arg(long, global = true, value_enum, default_value_t = SimFilm::Negative)]
    sim_film: SimFilm,
    /// Verbose logging (-v, -vv, -vvv).
    #[arg(short, long, global = true, action = clap::ArgAction::Count)]
    verbose: u8,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Copy, Clone, ValueEnum)]
enum SimFilm {
    Negative,
    Slide,
    Bw,
}

#[derive(Subcommand)]
enum Cmd {
    /// List connected Nikon scanners.
    List,
    /// Identify the scanner and print its capabilities.
    Info,
    /// Eject the film holder.
    Eject,
    /// Load / feed the film holder.
    Load,
    /// Autofocus (at the frame centre or at a point) and print the focus position.
    Focus {
        #[arg(long, default_value_t = 1)]
        frame: u32,
        /// Manual focus position to set instead of autofocus.
        #[arg(long)]
        set: Option<u32>,
    },
    /// Scan one or several frames and save them.
    Scan(ScanArgs),
    /// Detect the pictures actually present on the strip (one fast overview pass).
    Detect {
        /// Film is negative (clear base between frames). Use --positive for slides.
        #[arg(long)]
        positive: bool,
        /// Save the overview with the detected frames outlined.
        #[arg(short, long, default_value = "strip.png")]
        output: PathBuf,
        /// Re-run detection on a saved raw overview (…-raw.tif) instead of scanning.
        #[arg(long)]
        input: Option<PathBuf>,
    },
    /// Low-resolution preview of a frame.
    Preview {
        #[arg(short, long, default_value = "preview.png")]
        output: PathBuf,
        #[arg(long, default_value_t = 1)]
        frame: u32,
        #[command(flatten)]
        proc: ProcArgs,
    },
    /// Thumbnails of all frames in the holder, plus a contact sheet ("multi-view").
    Thumbs {
        #[arg(short, long, default_value = "thumbs")]
        output: PathBuf,
        #[arg(long, default_value_t = 200)]
        dpi: u32,
        #[command(flatten)]
        proc: ProcArgs,
    },
    /// Render documents (raw DNG + XMP edits, see docs/RAW_FORMAT.md) to TIFF, PNG or
    /// JPEG again, with the settings stored in their sidecars.
    Develop {
        /// Sidecars (.xmp), DNGs, or folders (their scans and those of their raw folder).
        #[arg(required = true)]
        inputs: Vec<PathBuf>,
        /// Output format (default: the format of the last export, else 16-bit TIFF).
        #[arg(long, value_enum)]
        format: Option<FormatArg>,
        /// Folder of the exports (default: where the last export was written, else the
        /// folder above the raw folder).
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// Also render every virtual copy.
        #[arg(long)]
        all_copies: bool,
        /// Render this virtual copy only.
        #[arg(long, conflicts_with = "all_copies")]
        copy: Option<String>,
        /// Name of the raw folder looked into when a folder is given.
        #[arg(long, default_value = "raw")]
        raw_folder: String,
        #[arg(long, default_value_t = 95)]
        jpeg_quality: u8,
    },
    /// Process a raw scan (DNG or its XMP sidecar, or a 16-bit TIFF) offline with the
    /// settings given on the command line.
    Process {
        input: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
        #[command(flatten)]
        proc: ProcArgs,
        /// Write 8-bit output.
        #[arg(long)]
        eight_bit: bool,
    },
    /// Split a raw strip / multi-frame image into separate frames.
    Split {
        input: PathBuf,
        #[arg(short, long, default_value = "frames")]
        output: PathBuf,
        /// Nominal frame length along the film in mm (36 for 135 film).
        #[arg(long, default_value_t = 36.0)]
        frame_mm: f64,
        #[command(flatten)]
        proc: ProcArgs,
    },
    /// Remove scratches (and optionally dust spots) from any scan, without infrared.
    Unscratch {
        input: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
        /// Strength 0..1 (higher detects fainter scratches).
        #[arg(long, default_value_t = 0.5)]
        strength: f32,
        /// Scratch polarity.
        #[arg(long, value_enum, default_value_t = PolarityArg::Both)]
        polarity: PolarityArg,
        /// Scratches run horizontally instead of vertically.
        #[arg(long)]
        horizontal: bool,
        /// Also remove small spots (dust) — useful for B&W film where IR cleaning is impossible.
        #[arg(long)]
        spots: bool,
        /// Write the detected defect mask to this file.
        #[arg(long)]
        mask: Option<PathBuf>,
        /// Override: seed threshold in robust σ (default from strength).
        #[arg(long)]
        sensitivity: Option<f32>,
        /// Override: minimum scratch length in pixels.
        #[arg(long)]
        min_length: Option<usize>,
        /// Force 16-bit output (default: same depth as input).
        #[arg(long)]
        sixteen: bool,
    },
    /// USB-reset the scanner (recovers it if it stops answering).
    Reset,
    /// Print a udev rule granting access to the scanner without root.
    Udev,
    /// Send a raw command (hex CDB + data) — for protocol debugging.
    Raw {
        /// Hex bytes, e.g. "12 00 00 00 24 00".
        hex: String,
        /// Number of bytes to read back.
        #[arg(long, default_value_t = 0)]
        read: usize,
    },
}

#[derive(Args, Clone)]
struct ScanArgs {
    /// Output file (.tif, .png, .jpg). With several frames, `{n}` is replaced by the frame number.
    #[arg(short, long, default_value = "scan-{n}.tif")]
    output: PathBuf,
    /// Resolution in dpi (max 2900 on the LS-40).
    #[arg(long, default_value_t = 2900)]
    dpi: u32,
    /// Frames to scan: "1", "1,3,5", "2-6" or "all".
    #[arg(long, default_value = "1")]
    frames: String,
    /// Scan area within the frame in mm: x0,y0,x1,y1.
    #[arg(long)]
    area: Option<String>,
    /// Bits per channel requested from the scanner.
    #[arg(long, default_value_t = 14)]
    bits: u8,
    /// Auto exposure: smart (OpenCoolScan, measures inside the picture; default), on/wb (scanner firmware), off.
    #[arg(long, value_enum, default_value_t = AeArg::Smart)]
    ae: AeArg,
    /// Manual exposure (r,g,b), used when --ae off.
    #[arg(long)]
    exposure: Option<String>,
    /// Exposure multiplier (brighter/darker analog gain).
    #[arg(long, default_value_t = 1.0)]
    gain: f64,
    /// Skip autofocus (keep current focus).
    #[arg(long)]
    no_focus: bool,
    /// Manual focus position.
    #[arg(long)]
    focus: Option<u32>,
    /// Host multi-pass averaging (LS-40 has no hardware multi-sampling).
    #[arg(long, default_value_t = 1)]
    passes: u32,
    /// Hardware multi-sampling (LS-50/LS-5000 only).
    #[arg(long, default_value_t = 1)]
    samples: u8,
    /// Lines per READ command (16 verified on a real LS-40).
    #[arg(long, default_value_t = 16)]
    lines_per_read: u32,
    /// Detect the real frames on the strip first (fast overview pass); --frames then
    /// selects among the *detected* pictures ("all" by default).
    #[arg(long)]
    auto_frames: bool,
    /// Shift the frame position along the film, in mm (+ towards the strip end).
    #[arg(long, default_value_t = 0.0, allow_hyphen_values = true)]
    offset_mm: f64,
    /// Folder of the raw scans (DNG, never modified) and their edits (XMP sidecar),
    /// inside the folder of the output.
    #[arg(long, default_value = "raw")]
    raw_folder: String,
    /// Film stock, stored in the scans' sidecars.
    #[arg(long)]
    film_stock: Option<String>,
    /// Roll name or number, stored in the scans' sidecars.
    #[arg(long)]
    roll: Option<String>,
    /// Files of these scans already exist: move them to the Trash first.
    #[arg(long, conflicts_with = "keep_both")]
    replace: bool,
    /// Files of these scans already exist: give the new scans the next free names.
    #[arg(long)]
    keep_both: bool,
    /// HDR scan: three exposures (-EV, metered, +EV) fused to keep detail in both the
    /// shadows and the highlights, e.g. `--hdr 1.5`.
    #[arg(long)]
    hdr: Option<f32>,
    /// Write 8-bit output.
    #[arg(long)]
    eight_bit: bool,
    #[command(flatten)]
    proc: ProcArgs,
}

#[derive(Copy, Clone, ValueEnum, PartialEq)]
enum AeArg {
    Off,
    On,
    Wb,
    Smart,
}

#[derive(Copy, Clone, ValueEnum, PartialEq)]
enum PolarityArg {
    Bright,
    Dark,
    Both,
}

#[derive(Copy, Clone, ValueEnum, PartialEq)]
enum FilmArg {
    Positive,
    Negative,
    BwNegative,
    BwPositive,
}

#[derive(Copy, Clone, ValueEnum, PartialEq)]
enum FormatArg {
    Tiff16,
    Tiff8,
    Png16,
    Png8,
    Jpeg,
}

impl FormatArg {
    fn format(self) -> Format {
        match self {
            FormatArg::Tiff16 => Format::Tiff16,
            FormatArg::Tiff8 => Format::Tiff8,
            FormatArg::Png16 => Format::Png16,
            FormatArg::Png8 => Format::Png8,
            FormatArg::Jpeg => Format::Jpeg,
        }
    }
}

use ocs_core::output::ext_of;

#[derive(Copy, Clone, ValueEnum, PartialEq)]
enum DustArg {
    Off,
    Fine,
    Normal,
    Strong,
}

#[derive(Args, Clone)]
struct ProcArgs {
    /// Film type.
    #[arg(long, value_enum, default_value_t = FilmArg::Negative)]
    film: FilmArg,
    /// Infrared dust & scratch removal (needs the IR channel, colour film).
    #[arg(long, value_enum, default_value_t = DustArg::Off)]
    dust: DustArg,
    /// Allow dust removal on B&W film (chromogenic C-41 B&W only, e.g. Ilford XP2).
    #[arg(long)]
    dust_on_bw: bool,
    /// Software scratch removal strength (0..1, 0 = off). No infrared needed: works on B&W.
    #[arg(long, default_value_t = 0.0)]
    unscratch: f32,
    /// Also remove small dust spots without infrared.
    #[arg(long)]
    despot: bool,
    /// Colour restoration for faded film (0..1).
    #[arg(long, default_value_t = 0.0)]
    restore: f32,
    /// Grain reduction (0..1).
    #[arg(long, default_value_t = 0.0)]
    grain: f32,
    /// Shadows/Highlights: lift of the dark areas (Amount 0..1, 0 = off).
    #[arg(long, default_value_t = 0.0)]
    shadows: f32,
    /// Shadows tonal width (0..1): how far into the midtones the lift reaches.
    #[arg(long, default_value_t = 0.5)]
    shadows_tone: f32,
    /// Shadows radius in pixels of a full-resolution (2900 dpi) scan.
    #[arg(long, default_value_t = 150.0)]
    shadows_radius: f32,
    /// Shadows/Highlights: darkening of the bright areas (Amount 0..1, 0 = off).
    #[arg(long, default_value_t = 0.0)]
    highlights: f32,
    /// Highlights tonal width (0..1).
    #[arg(long, default_value_t = 0.5)]
    highlights_tone: f32,
    /// Highlights radius in pixels of a full-resolution (2900 dpi) scan.
    #[arg(long, default_value_t = 150.0)]
    highlights_radius: f32,
    /// Shadows/Highlights colour: saturation of the adjusted areas (-1..1).
    #[arg(long, default_value_t = 0.2, allow_hyphen_values = true)]
    sh_color: f32,
    /// Shadows/Highlights midtone contrast (-1..1).
    #[arg(long, default_value_t = 0.0, allow_hyphen_values = true)]
    midtone_contrast: f32,
    #[arg(long, default_value_t = 0.0, allow_hyphen_values = true)]
    brightness: f32,
    #[arg(long, default_value_t = 0.0, allow_hyphen_values = true)]
    contrast: f32,
    #[arg(long, default_value_t = 1.0)]
    gamma: f32,
    #[arg(long, default_value_t = 1.0)]
    saturation: f32,
    /// Unsharp mask amount (0 = off).
    #[arg(long, default_value_t = 0.0)]
    sharpen: f32,
    /// Rotation in degrees (0, 90, 180, 270).
    #[arg(long, default_value_t = 0)]
    rotate: u32,
    /// Mirror horizontally.
    #[arg(long)]
    flip: bool,
    /// Keep the infrared channel as a 4th TIFF channel.
    #[arg(long)]
    keep_ir: bool,
    /// HDR scans: exposure fusion strength (0 = merged exposures rendered plainly, 1 = full).
    #[arg(long, default_value_t = 1.0)]
    hdr_fusion: f32,
    /// Highlight recovery (0..1): bring back what the rendering clips to white.
    #[arg(long, default_value_t = 0.0)]
    highlight_recovery: f32,
    /// Highlight clarity (0..1): cloud-sized local contrast in the bright tones, grain calmed.
    #[arg(long, default_value_t = 0.0)]
    highlight_clarity: f32,
    /// The input was inverted by the scanner (only for `process`/`split` of hw-negative scans).
    #[arg(long)]
    hw_inverted: bool,
}

impl ProcArgs {
    /// The edit stored in the sidecars of new scans.
    fn develop(&self) -> Develop {
        let proc = self.settings(false);
        Develop {
            enables: ToolEnables {
                ice: proc.dust != DustMode::Off,
                post_processing: proc.restore_colors > 0.0 || proc.grain > 0.0,
                ..Default::default()
            },
            film_kind: match self.film {
                FilmArg::Positive | FilmArg::BwPositive => EditFilm::Positive,
                FilmArg::Negative => EditFilm::NegColor,
                FilmArg::BwNegative => EditFilm::NegMono,
            },
            grayscale: self.film == FilmArg::BwPositive,
            proc,
        }
    }

    fn settings(&self, hw_inverted: bool) -> ProcessSettings {
        ProcessSettings {
            film: match self.film {
                FilmArg::Positive => FilmType::Positive,
                FilmArg::Negative => FilmType::ColorNegative,
                FilmArg::BwNegative => FilmType::BwNegative,
                FilmArg::BwPositive => FilmType::BwPositive,
            },
            hw_inverted: hw_inverted || self.hw_inverted,
            dust: match self.dust {
                DustArg::Off => DustMode::Off,
                DustArg::Fine => DustMode::Fine,
                DustArg::Normal => DustMode::Normal,
                DustArg::Strong => DustMode::Strong,
            },
            dust_on_bw: self.dust_on_bw,
            restore_colors: self.restore,
            unscratch: self.unscratch,
            despot: self.despot,
            grain: self.grain,
            shadows_highlights: ShadowsHighlights {
                shadows: ToneRange {
                    amount: self.shadows,
                    tone: self.shadows_tone,
                    radius: self.shadows_radius,
                },
                highlights: ToneRange {
                    amount: self.highlights,
                    tone: self.highlights_tone,
                    radius: self.highlights_radius,
                },
                color: self.sh_color,
                midtone_contrast: self.midtone_contrast,
            },
            brightness: self.brightness,
            contrast: self.contrast,
            gamma: self.gamma,
            saturation: self.saturation,
            sharpen: self.sharpen,
            rotate: ((self.rotate / 90) % 4) as u8,
            flip: self.flip,
            keep_ir: self.keep_ir,
            hdr_fusion: self.hdr_fusion,
            highlight_recovery: self.highlight_recovery,
            highlight_clarity: self.highlight_clarity,
            curve: Curve::default(),
            ..Default::default()
        }
    }
}

fn open(cli: &Cli) -> Result<Scanner> {
    let sc = if cli.sim {
        let film = match cli.sim_film {
            SimFilm::Negative => FilmKind::ColorNegative,
            SimFilm::Slide => FilmKind::Slide,
            SimFilm::Bw => FilmKind::BlackAndWhite,
        };
        let env_u32 = |k: &str, d: u32| {
            std::env::var(k)
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(d)
        };
        Scanner::open(Box::new(ocs_core::sim::open_sim(SimConfig {
            film,
            exposed_frames: env_u32("OCS_SIM_EXPOSED", 6),
            picture_shift: env_u32("OCS_SIM_SHIFT", 0),
            ..Default::default()
        })))?
    } else {
        let found = transport::usb::list()?;
        let f = found.first().context(
            "no Nikon Coolscan found on USB (is it powered on? try `ocs list`, or `ocs --sim ...` to test without hardware)",
        )?;
        Scanner::open(Box::new(transport::NikonUsb::new(
            transport::usb::UsbPipe::open(f)?,
        )))?
    };
    eprintln!(
        "Connected: {} — {} {} rev {}",
        sc.describe(),
        sc.inquiry.vendor,
        sc.inquiry.product,
        sc.inquiry.revision
    );
    Ok(sc)
}

fn progress_printer(label: String) -> impl FnMut(Progress) -> bool {
    let mut last = u32::MAX;
    move |p| {
        match p {
            Progress::Status(s) => eprintln!("[{label}] {s}..."),
            Progress::Lines { done, total } => {
                let pct = done * 100 / total.max(1);
                if pct != last {
                    last = pct;
                    eprint!("\r[{label}] reading {pct:3}% ({done}/{total} lines)");
                }
                if done == total {
                    eprintln!();
                    last = u32::MAX;
                    let _ = std::io::stderr().flush();
                }
            }
        }
        true
    }
}

fn parse_frames(s: &str, max: u32) -> Result<Vec<u32>> {
    let max = max.max(1);
    if s == "all" {
        return Ok((1..=max).collect());
    }
    let mut v = vec![];
    for part in s.split(',') {
        if let Some((a, b)) = part.split_once('-') {
            let (a, b): (u32, u32) = (a.trim().parse()?, b.trim().parse()?);
            v.extend(a..=b);
        } else {
            v.push(part.trim().parse()?);
        }
    }
    for &f in &v {
        if f == 0 || f > max {
            bail!("frame {f} out of range (holder has {max} frame(s))");
        }
    }
    Ok(v)
}

fn parse_floats(s: &str, n: usize) -> Result<Vec<f64>> {
    let v: Vec<f64> = s
        .split(',')
        .map(|x| x.trim().parse::<f64>())
        .collect::<std::result::Result<_, _>>()?;
    if v.len() != n {
        bail!("expected {n} comma separated numbers, got '{s}'");
    }
    Ok(v)
}

fn out_path(template: &Path, n: u32, multi: bool) -> PathBuf {
    let s = template.to_string_lossy();
    if s.contains("{n}") {
        PathBuf::from(s.replace("{n}", &n.to_string()))
    } else if multi {
        let stem = template.file_stem().unwrap_or_default().to_string_lossy();
        let ext = template
            .extension()
            .map(|e| e.to_string_lossy().to_string())
            .unwrap_or_else(|| "tif".into());
        template.with_file_name(format!("{stem}-{n}.{ext}"))
    } else {
        template.to_path_buf()
    }
}

fn save(img: &RawImage, path: &Path, eight_bit: bool) -> Result<()> {
    let fmt = Format::from_path(path, !eight_bit);
    output::save(img, path, fmt, 95)?;
    eprintln!(
        "saved {} ({}x{}, {} ch)",
        path.display(),
        img.width,
        img.height,
        img.channels
    );
    Ok(())
}

fn report(rep: &process::ProcessReport) {
    for w in &rep.warnings {
        eprintln!("warning: {w}");
    }
    if let Some(d) = &rep.dust {
        eprintln!(
            "dust removal: {} defect pixels inpainted, {} attenuated pixels restored (IR crosstalk {:.3})",
            d.defect_pixels, d.restored_pixels, d.crosstalk
        );
    }
    if let Some(sr) = &rep.scratches {
        eprintln!(
            "scratch removal: {} scratch(es) / {} px, {} spot(s) / {} px",
            sr.scratches, sr.scratch_pixels, sr.spots, sr.spot_pixels
        );
    }
    if let Some(h) = &rep.hdr {
        eprintln!(
            "HDR merge: alignment {:?}, measured exposure ratios {:?}",
            h.shifts, h.factors
        );
    }
    if let Some(b) = rep.film_base {
        eprintln!(
            "film base (transmission): R {:.3} G {:.3} B {:.3}",
            b[0], b[1], b[2]
        );
    }
}

fn cmd_scan(cli: &Cli, a: &ScanArgs) -> Result<()> {
    let mut sc = open(cli)?;
    let settings = a.proc.settings(false);
    // the raw DNGs keep the infrared channel: dust removal stays possible later
    let wants_ir = true;
    let mut exposure = Exposure {
        multiplier: a.gain,
        ..Default::default()
    };
    if let Some(e) = &a.exposure {
        let v = parse_floats(e, 3)?;
        exposure.r = v[0];
        exposure.g = v[1];
        exposure.b = v[2];
    }
    let area = match &a.area {
        Some(s) => {
            let v = parse_floats(s, 4)?;
            Some(AreaMm {
                x0: v[0],
                y0: v[1],
                x1: v[2],
                y1: v[3],
            })
        }
        None => None,
    };
    let base = ScanParams {
        dpi: a.dpi,
        area,
        frame: 1,
        bits: a.bits,
        infrared: wants_ir,
        hw_negative: false,
        hw_samples: a.samples,
        exposure,
        auto_exposure: match a.ae {
            AeArg::Off => AutoExposure::Off,
            AeArg::On => AutoExposure::On,
            AeArg::Wb => AutoExposure::WhiteBalance,
            AeArg::Smart => AutoExposure::Smart,
        },
        focus: match (a.focus, a.no_focus) {
            (Some(v), _) => Focus::Manual(v),
            (None, true) => Focus::Keep,
            _ => Focus::AutoCentre,
        },
        lines_per_read: a.lines_per_read,
        offset_mm: a.offset_mm,
    };
    let negative = settings.film.is_negative();
    // (label, params) for each scan
    let jobs: Vec<(u32, ScanParams)> = if a.auto_frames {
        let mut pp = progress_printer("detect".into());
        let layout = workflow::detect_strip(&mut sc, &base, negative, &mut pp)?;
        eprintln!("{} picture(s) detected on the strip", layout.frames.len());
        let sel = if a.frames == "1" {
            "all".to_string()
        } else {
            a.frames.clone()
        };
        let idx = parse_frames(&sel, layout.frames.len() as u32)?;
        idx.into_iter()
            .map(|i| {
                let f = &layout.frames[i as usize - 1];
                eprintln!(
                    "  picture {i}: {:.1}..{:.1} mm along the film ({:.1} mm){}",
                    f.y0_mm,
                    f.y1_mm,
                    f.length_mm(),
                    if f.truncated {
                        " [touches the holder end]"
                    } else {
                        ""
                    }
                );
                let mut p =
                    workflow::params_for_detected(&base, f, &sc.caps, workflow::DETECTED_MARGIN_MM);
                p.offset_mm += a.offset_mm;
                if a.area.is_some() {
                    p.area = area;
                }
                (i, p)
            })
            .collect()
    } else {
        parse_frames(&a.frames, sc.caps.frames)?
            .into_iter()
            .map(|f| {
                (
                    f,
                    ScanParams {
                        frame: f,
                        ..base.clone()
                    },
                )
            })
            .collect()
    };
    let multi = jobs.len() > 1;
    // every scan is saved as a document: raw DNGs + sidecar, and the output as its export
    let evs = library::bracket_evs(a.hdr);
    let mut targets = vec![];
    for (f, _) in &jobs {
        let path = out_path(&a.output, *f, multi);
        let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
        let raw_dir = library::raw_dir(&dir, &a.raw_folder);
        let ext = path
            .extension()
            .map(|e| e.to_string_lossy().into_owned())
            .unwrap_or_else(|| "tif".into());
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| format!("scan-{f}"));
        targets.push((dir, raw_dir, stem, ext));
    }
    let clashing: Vec<&str> = targets
        .iter()
        .filter(|(d, r, s, e)| library::clashes(d, r, s, &evs, e))
        .map(|t| t.2.as_str())
        .collect();
    if !clashing.is_empty() && !a.replace && !a.keep_both {
        anyhow::bail!(
            "files of {} already exist: use --replace (old files to the Trash) or --keep-both (next free names)",
            clashing.join(", ")
        );
    }
    if a.keep_both {
        // every frame of a batch has the same folders and extension
        if let Some((d, r, _, e)) = targets.first().cloned() {
            let stems: Vec<String> = targets.iter().map(|t| t.2.clone()).collect();
            for (t, s) in targets
                .iter_mut()
                .zip(library::free_stems(&d, &r, &stems, &evs, &e))
            {
                t.2 = s;
            }
        }
    }
    let develop = a.proc.develop();
    let meta = Descriptive {
        film_stock: a.film_stock.clone().unwrap_or_default(),
        roll: a.roll.clone().unwrap_or_default(),
        ..Default::default()
    };
    for (i, ((f, mut p), (dir, raw_dir, stem, ext))) in jobs.into_iter().zip(targets).enumerate() {
        if i > 0 && a.focus.is_none() && !a.no_focus {
            p.focus = Focus::AutoCentre; // refocus each frame (film flatness varies)
        }
        let g = sc.geometry(&p)?;
        eprintln!(
            "frame {f}: {}x{} px at {} dpi{}",
            g.width,
            g.height,
            g.res_x,
            if wants_ir { " + IR" } else { "" }
        );
        let mut pp = progress_printer(format!("frame {f}"));
        let raw = match a.hdr {
            Some(ev) => {
                workflow::hdr_bracket(&mut sc, &p, ev, a.passes, &mut |_n, _pass, pr| pp(pr))?
            }
            None => process::RawScan::single(workflow::multi_pass(
                &mut sc,
                &p,
                a.passes,
                &mut |_pass, pr| pp(pr),
            )?),
        };
        let path = dir.join(format!("{stem}.{ext}"));
        if a.replace {
            let gone = library::trash_frame(&dir, &raw_dir, &stem, &raw.ev, &ext)?;
            if !gone.is_empty() {
                eprintln!("{stem}: {} earlier file(s) moved to the Trash", gone.len());
            }
        }
        let (img, rep) = process::process_scan(&raw, &settings);
        report(&rep);
        let info = library::scan_info_of(&sc, &p, &raw, a.passes);
        let (sidecar, mut doc) =
            library::save_scan(&raw_dir, &stem, &raw, &info, &develop, &meta, Some(&img))?;
        let fmt = Format::from_path(&path, !a.eight_bit);
        library::export(
            &mut doc,
            &sidecar,
            "",
            &img,
            &path,
            fmt,
            95,
            settings.keep_ir,
        )?;
        doc.save(&sidecar)?;
        eprintln!(
            "saved {} ({}x{}, {} ch), raw scan {}",
            path.display(),
            img.width,
            img.height,
            img.channels,
            sidecar.display()
        );
    }
    Ok(())
}

/// The sidecars named by the `develop` arguments: sidecars, DNGs, or folders (their
/// sidecars and those of their raw folder).
fn sidecars(inputs: &[PathBuf], raw_folder: &str) -> Result<Vec<PathBuf>> {
    let mut v = vec![];
    for p in inputs {
        if p.is_dir() {
            for d in [p.clone(), library::raw_dir(p, raw_folder)] {
                let Ok(rd) = std::fs::read_dir(&d) else {
                    continue;
                };
                let mut found: Vec<PathBuf> = rd
                    .flatten()
                    .map(|e| e.path())
                    .filter(|f| f.extension().is_some_and(|e| e.eq_ignore_ascii_case("xmp")))
                    .collect();
                found.sort();
                v.extend(found);
            }
        } else if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("dng")) {
            let dir = p.parent().unwrap_or(Path::new("."));
            v.push(library::sidecar_path(dir, &library::stem_of(p)));
        } else {
            v.push(p.clone());
        }
    }
    v.sort();
    v.dedup();
    if v.is_empty() {
        anyhow::bail!("no scan found in {inputs:?}");
    }
    Ok(v)
}

fn cmd_develop(
    inputs: &[PathBuf],
    format: Option<FormatArg>,
    output: Option<&Path>,
    all_copies: bool,
    copy: Option<&str>,
    raw_folder: &str,
    jpeg_quality: u8,
) -> Result<()> {
    for sidecar in sidecars(inputs, raw_folder)? {
        let o = library::open_document(&sidecar)?;
        for w in &o.warnings {
            eprintln!("warning: {w}");
        }
        let sidecar = o.sidecar;
        let mut doc = o.doc;
        let stem = library::stem_of(&sidecar);
        let raw_dir = sidecar.parent().unwrap_or(Path::new(".")).to_path_buf();
        let versions: Vec<String> = match copy {
            Some(c) => vec![c.to_string()],
            None if all_copies => std::iter::once(String::new())
                .chain(doc.copies.iter().map(|c| c.name.clone()))
                .collect(),
            None => vec![String::new()],
        };
        for v in versions {
            let Some(develop) = doc.develop_of(&v).cloned() else {
                anyhow::bail!("{}: no virtual copy named \"{v}\"", sidecar.display());
            };
            let last = doc.last_export(&v).cloned();
            let fmt = format
                .map(FormatArg::format)
                .or(last.as_ref().map(|x| x.format))
                .unwrap_or(Format::Tiff16);
            let quality = match (format, &last) {
                (None, Some(x)) => x.jpeg_quality,
                _ => jpeg_quality,
            };
            let keep_ir = last.as_ref().is_some_and(|x| x.keep_ir);
            let last_path = last
                .as_ref()
                .map(|x| library::normalize(&raw_dir.join(&x.path)));
            let name = library::export_name(&stem, &v, ext_of(fmt));
            let target = match (output, &last_path) {
                (Some(dir), _) => dir.join(name),
                (None, Some(p)) if format.is_none() => p.clone(),
                (None, Some(p)) => p.with_file_name(name),
                (None, None) => {
                    let in_raw = raw_dir.file_name().is_some_and(|n| n == raw_folder);
                    match raw_dir.parent().filter(|_| in_raw) {
                        Some(d) => d.join(name),
                        None => raw_dir.join(name),
                    }
                }
            };
            let img = library::render(&o.scan, &develop, keep_ir);
            library::export(&mut doc, &sidecar, &v, &img, &target, fmt, quality, keep_ir)?;
            eprintln!(
                "saved {} ({}x{}, {} ch){}",
                target.display(),
                img.width,
                img.height,
                img.channels,
                if v.is_empty() {
                    String::new()
                } else {
                    format!(", virtual copy \"{v}\"")
                }
            );
        }
        doc.save(&sidecar)?;
    }
    Ok(())
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let level = match cli.verbose {
        0 => "warn",
        1 => "info",
        2 => "debug",
        _ => "trace",
    };
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(level)).init();

    match &cli.cmd {
        Cmd::List => {
            let found = transport::usb::list()?;
            if found.is_empty() {
                println!("No Nikon Coolscan found. (Supported USB IDs: 04b0:4000 LS-40, 04b0:4001 LS-50, 04b0:4002 LS-5000)");
            }
            for f in found {
                println!(
                    "bus {:03} dev {:03}  {:04x}:{:04x}  {}",
                    f.info.busnum(),
                    f.info.device_address(),
                    f.info.vendor_id(),
                    f.info.product_id(),
                    f.name
                );
            }
        }
        Cmd::Info => {
            let sc = open(&cli)?;
            let c = &sc.caps;
            println!("Model:            {}", sc.model.name());
            println!("Firmware:         {}", sc.inquiry.revision);
            println!(
                "Max resolution:   {} x {} dpi (min {} dpi)",
                c.res_x_max, c.res_y_max, c.res_x_min
            );
            println!("Resolutions:      {:?}", c.resolutions());
            println!("Bit depth:        {} bits", c.max_bits);
            println!(
                "Scan area:        {} x {} px ({:.1} x {:.1} mm)",
                c.boundary_x,
                c.boundary_y,
                c.boundary_x as f64 * c.unit_mm,
                c.boundary_y as f64 * c.unit_mm
            );
            println!("Frames in holder: {}", c.frames);
            println!("Focus range:      {}..{}", c.focus_min, c.focus_max);
            println!(
                "HW multisample:   {}",
                if sc.model.hw_multisample() {
                    "yes"
                } else {
                    "no (use --passes)"
                }
            );
        }
        Cmd::Eject => {
            open(&cli)?.eject()?;
            println!("ejected");
        }
        Cmd::Load => {
            open(&cli)?.load()?;
            println!("loaded");
        }
        Cmd::Focus { frame, set } => {
            let mut sc = open(&cli)?;
            match set {
                Some(v) => {
                    sc.set_focus(*v)?;
                    println!("focus set to {}", sc.read_focus()?);
                }
                None => {
                    let p = ScanParams {
                        frame: *frame,
                        ..Default::default()
                    };
                    let g = sc.geometry(&p)?;
                    let v = sc.autofocus_at(g.x + g.real_width / 2, g.y + g.real_height / 2)?;
                    println!("autofocus position: {v}");
                }
            }
        }
        Cmd::Scan(a) => cmd_scan(&cli, a)?,
        Cmd::Detect {
            positive,
            output,
            input,
        } => {
            let t0 = std::time::Instant::now();
            // nominal slot pitch of the LS-40 strip adapter
            let (pitch_mm, slots) = (4351.0 * 25.4 / 2900.0, 6);
            let layout = match input {
                Some(path) => {
                    let ov = output::load(path)?;
                    let frames = workflow::frames_on_overview(&ov, !*positive);
                    workflow::StripLayout {
                        frames,
                        overview_dpi: ov.res_y,
                        overview: ov,
                    }
                }
                None => {
                    let mut sc = open(&cli)?;
                    let base = ScanParams {
                        lines_per_read: 16,
                        ..Default::default()
                    };
                    let l = workflow::detect_strip(
                        &mut sc,
                        &base,
                        !*positive,
                        &mut progress_printer("overview".into()),
                    )?;
                    let rp = output.with_file_name(format!(
                        "{}-raw.tif",
                        output.file_stem().unwrap_or_default().to_string_lossy()
                    ));
                    save(&l.overview, &rp, false)?;
                    l
                }
            };
            println!(
                "{} picture(s) on the strip (holder has {} positions) — {:.1}s",
                layout.frames.len(),
                slots,
                t0.elapsed().as_secs_f32()
            );
            for (i, f) in layout.frames.iter().enumerate() {
                let nominal = f.y0_mm / pitch_mm + 1.0;
                println!(
                    "  {}: {:6.1} .. {:6.1} mm ({:.1} x {:.1} mm), near nominal position {:.2}{}",
                    i + 1,
                    f.y0_mm,
                    f.y1_mm,
                    f.length_mm(),
                    f.x1_mm - f.x0_mm,
                    nominal,
                    if f.truncated {
                        "  [touches holder end]"
                    } else {
                        ""
                    }
                );
            }
            // overview image (raw, rotated for display) with outlines
            let mut ov = layout.overview.rgb();
            let k = layout.overview.res_y as f64 / 25.4;
            for f in &layout.frames {
                let (x0, x1) = (
                    (f.x0_mm * k) as u32,
                    ((f.x1_mm * k) as u32).min(ov.width - 1),
                );
                let (y0, y1) = (
                    (f.y0_mm * k) as u32,
                    ((f.y1_mm * k) as u32).min(ov.height - 1),
                );
                for x in x0..=x1 {
                    for c in 0..3 {
                        ov.set(x, y0, c, if c == 0 { 65535 } else { 0 });
                        ov.set(x, y1, c, if c == 0 { 65535 } else { 0 });
                    }
                }
                for y in y0..=y1 {
                    for c in 0..3 {
                        ov.set(x0, y, c, if c == 0 { 65535 } else { 0 });
                        ov.set(x1, y, c, if c == 0 { 65535 } else { 0 });
                    }
                }
            }
            save(&ov.transform(3, false), output, true)?;
        }
        Cmd::Preview {
            output,
            frame,
            proc,
        } => {
            let mut sc = open(&cli)?;
            let base = ScanParams {
                frame: *frame,
                auto_exposure: AutoExposure::WhiteBalance,
                ..Default::default()
            };
            let raw = workflow::preview(&mut sc, &base, &mut progress_printer("preview".into()))?;
            let (img, rep) = process::process(&raw, &proc.settings(false));
            report(&rep);
            save(&img, output, true)?;
        }
        Cmd::Thumbs { output, dpi, proc } => {
            let mut sc = open(&cli)?;
            std::fs::create_dir_all(output)?;
            let base = ScanParams {
                bits: 8,
                auto_exposure: AutoExposure::WhiteBalance,
                ..Default::default()
            };
            let mut pp = progress_printer("thumbnails".into());
            let th = workflow::thumbnails(&mut sc, &base, *dpi, &mut |_f, p| pp(p))?;
            let s = proc.settings(false);
            let mut processed = vec![];
            for (i, t) in th.iter().enumerate() {
                let (img, _) = process::process(t, &s);
                save(&img, &output.join(format!("frame-{}.png", i + 1)), true)?;
                processed.push(img);
            }
            let sheet = contact_sheet(&processed);
            save(&sheet, &output.join("contact-sheet.png"), true)?;
        }
        Cmd::Process {
            input,
            output,
            proc,
            eight_bit,
        } => {
            // a document brings every exposure of its HDR bracket
            let raw = if library::is_document_file(input) {
                let o = library::open_document(input)?;
                for w in &o.warnings {
                    eprintln!("warning: {w}");
                }
                o.scan
            } else {
                process::RawScan::single(output::load(input)?)
            };
            if raw.is_hdr() {
                eprintln!("HDR scan: exposures {:?} EV", raw.ev);
            }
            let (img, rep) = process::process_scan(&raw, &proc.settings(false));
            report(&rep);
            save(&img, output, *eight_bit)?;
        }
        Cmd::Develop {
            inputs,
            format,
            output,
            all_copies,
            copy,
            raw_folder,
            jpeg_quality,
        } => cmd_develop(
            inputs,
            *format,
            output.as_deref(),
            *all_copies,
            copy.as_deref(),
            raw_folder,
            *jpeg_quality,
        )?,
        Cmd::Split {
            input,
            output,
            frame_mm,
            proc,
        } => {
            let raw = output::load(input)?;
            let s = proc.settings(false);
            let rects = workflow::split_frames(&raw, s.film, s.hw_inverted, *frame_mm);
            std::fs::create_dir_all(output)?;
            for (i, r) in rects.iter().enumerate() {
                eprintln!("frame {}: x {}..{} y {}..{}", i + 1, r.x0, r.x1, r.y0, r.y1);
                let crop = raw.crop(
                    r.x0 as u32,
                    r.y0 as u32,
                    r.width() as u32,
                    r.height() as u32,
                );
                let (img, _) = process::process(&crop, &s);
                save(&img, &output.join(format!("frame-{}.tif", i + 1)), false)?;
            }
        }
        Cmd::Unscratch {
            input,
            output: out,
            strength,
            polarity,
            horizontal,
            spots,
            mask,
            sensitivity,
            min_length,
            sixteen,
        } => {
            use ocs_core::process::scratch::{self, Direction, Polarity, ScratchParams};
            let raw = output::load(input)?;
            eprintln!(
                "loaded {} ({}x{}, {} ch, {} bit, {} dpi)",
                input.display(),
                raw.width,
                raw.height,
                raw.channels,
                raw.bits,
                raw.res_x
            );
            let mut p = ScratchParams::for_dpi(raw.res_x, *strength);
            p.polarity = match polarity {
                PolarityArg::Bright => Polarity::Bright,
                PolarityArg::Dark => Polarity::Dark,
                PolarityArg::Both => Polarity::Both,
            };
            p.direction = if *horizontal {
                Direction::Horizontal
            } else {
                Direction::Vertical
            };
            if !*spots {
                p.spot_size = 0;
            }
            if let Some(s) = sensitivity {
                p.sensitivity = *s;
            }
            if let Some(m) = min_length {
                p.min_length = *m;
            }
            let t0 = std::time::Instant::now();
            let mut planes = process::Planes::from_raw(&raw);
            let (rep, m) = scratch::remove_scratches(&mut planes, &p);
            eprintln!(
                "{} scratch track(s), {} px repaired; {} spot(s), {} px — {:.1}s",
                rep.scratches,
                rep.scratch_pixels,
                rep.spots,
                rep.spot_pixels,
                t0.elapsed().as_secs_f32()
            );
            let mut img = planes.to_raw(raw.res_x, raw.res_y);
            img.bits = raw.bits;
            save(&img, out, raw.bits <= 8 && !*sixteen)?;
            if let Some(mp) = mask {
                let mut mi = RawImage::new(raw.width, raw.height, 1, raw.res_x, raw.res_y, 8);
                for (d, &b) in mi.data.iter_mut().zip(&m) {
                    *d = if b { 65535 } else { 0 };
                }
                save(&mi, mp, true)?;
            }
        }
        Cmd::Reset => {
            transport::usb::reset_first()?;
            println!("USB reset done");
        }
        Cmd::Udev => {
            println!("# /etc/udev/rules.d/60-opencoolscan.rules");
            println!("# Nikon Coolscan IV ED (LS-40), V ED (LS-50), 5000 ED");
            for (pid, name) in transport::usb::SUPPORTED_PIDS {
                println!(
                    "SUBSYSTEM==\"usb\", ATTRS{{idVendor}}==\"04b0\", ATTRS{{idProduct}}==\"{pid:04x}\", MODE=\"0664\", GROUP=\"plugdev\", TAG+=\"uaccess\"  # {name}"
                );
            }
            println!("# then: sudo udevadm control --reload && sudo udevadm trigger");
        }
        Cmd::Raw { hex, read } => {
            let mut sc = open(&cli)?;
            let bytes: Vec<u8> = hex
                .split_whitespace()
                .map(|t| u8::from_str_radix(t, 16))
                .collect::<std::result::Result<_, _>>()?;
            let (data, sense) = sc.raw_command(&bytes, *read)?;
            println!("sense: {sense}");
            for (i, chunk) in data.chunks(16).enumerate() {
                println!("{:04x}: {:02x?}", i * 16, chunk);
            }
        }
    }
    Ok(())
}

/// Simple contact sheet: thumbnails side by side (rotated so frames are landscape).
fn contact_sheet(imgs: &[RawImage]) -> RawImage {
    let imgs: Vec<RawImage> = imgs
        .iter()
        .map(|i| {
            if i.height > i.width {
                i.transform(3, false)
            } else {
                i.clone()
            }
        })
        .collect();
    let cols = 3usize;
    let rows = imgs.len().div_ceil(cols);
    let cw = imgs.iter().map(|i| i.width).max().unwrap_or(1);
    let ch = imgs.iter().map(|i| i.height).max().unwrap_or(1);
    let pad = 8;
    let chans = imgs.first().map(|i| i.channels.min(3)).unwrap_or(3);
    let mut sheet = RawImage::new(
        cols as u32 * (cw + pad) + pad,
        rows as u32 * (ch + pad) + pad,
        chans,
        72,
        72,
        16,
    );
    sheet.data.iter_mut().for_each(|v| *v = 12000);
    for (k, im) in imgs.iter().enumerate() {
        let ox = pad + (k % cols) as u32 * (cw + pad);
        let oy = pad + (k / cols) as u32 * (ch + pad);
        for y in 0..im.height {
            for x in 0..im.width {
                for c in 0..chans {
                    sheet.set(ox + x, oy + y, c, im.px(x, y, c.min(im.channels - 1)));
                }
            }
        }
    }
    sheet
}
