//! Higher level workflows built on [`Scanner`]: previews, strip thumbnails
//! ("multi-view"), host multi-pass averaging and batch scanning.

use crate::error::{Error, Result};
use crate::image::RawImage;
use crate::process::{frames, register, FilmType, Planes, RawScan};
use crate::scanner::{AutoExposure, Focus, Progress, ScanParams, Scanner};

/// Preview resolution used by Nikon Scan for the LS-40 is ~ 1/10 of max.
pub fn preview_params(base: &ScanParams, caps_max: u32) -> ScanParams {
    ScanParams {
        dpi: (caps_max / 10).max(150),
        // keep the caller's area: crops drawn on the preview must map to the final scan
        area: base.area,
        bits: 8.max(base.bits.min(12)),
        hw_samples: 1,
        lines_per_read: base.lines_per_read.max(1),
        ..base.clone()
    }
}

/// Low resolution preview of the selected frame.
pub fn preview(
    sc: &mut Scanner,
    base: &ScanParams,
    progress: &mut dyn FnMut(Progress) -> bool,
) -> Result<RawImage> {
    let p = preview_params(base, sc.caps.res_x_max);
    scan_frame(sc, &p, progress)
}

/// How far the film still travels past the end of the last holder slot (≈60 px at
/// 2900 dpi measured on a real LS-40).
pub const END_OVERSHOOT_MM: f64 = 0.5;

/// Where the film stops, in strip coordinates: no window can read further along the strip
/// (a strip adapter; a slide mount has no such limit worth modelling).
pub fn film_end_mm(caps: &crate::protocol::Capabilities) -> f64 {
    caps.frames.max(1) as f64 * caps.frame_offset as f64 * caps.unit_mm + END_OVERSHOOT_MM
}

/// Shorten the window of `p` so that it ends where the film does. Past that point the
/// scanner keeps reading one stalled line, which would show as a band of streaks; a
/// frame pushed towards the strip end therefore loses what is out of reach instead.
/// Returns whether the window was shortened.
pub fn clamp_to_reach(p: &mut ScanParams, caps: &crate::protocol::Capabilities) -> bool {
    if caps.frames <= 1 {
        return false;
    }
    let pitch_mm = caps.frame_offset as f64 * caps.unit_mm;
    let full = caps.boundary_y as f64 * caps.unit_mm;
    let (a0, a1) = p
        .area
        .map(|a| (a.y0.min(a.y1), a.y0.max(a.y1)))
        .unwrap_or((0.0, full));
    let origin = (p.frame.max(1) - 1) as f64 * pitch_mm + p.offset_mm;
    let room = film_end_mm(caps) - origin;
    if a1 <= room + 1e-9 {
        return false;
    }
    // keep a sliver at least: a window wholly out of reach is reported by the scan itself
    let y1 = room.max(a0 + 0.5);
    let (x0, x1) = p
        .area
        .map(|a| (a.x0, a.x1))
        .unwrap_or((0.0, caps.boundary_x as f64 * caps.unit_mm));
    p.area = Some(crate::scanner::AreaMm {
        x0,
        x1,
        y0: a0,
        y1,
    });
    true
}

/// Scan what `p` describes (frame slot + film offset + area) without ever running past
/// a holder slot end: the window is converted to strip coordinates and scanned with
/// [`scan_span`] (a single window when it fits inside its slot). The window is first
/// shortened to what the film can reach ([`clamp_to_reach`]).
pub fn scan_frame(
    sc: &mut Scanner,
    p: &ScanParams,
    progress: &mut dyn FnMut(Progress) -> bool,
) -> Result<RawImage> {
    let caps = sc.caps.clone();
    let mut clamped = p.clone();
    clamp_to_reach(&mut clamped, &caps);
    let p = &clamped;
    let pitch_mm = caps.frame_offset as f64 * caps.unit_mm;
    let full = caps.boundary_y as f64 * caps.unit_mm;
    let (a0, a1) = p
        .area
        .map(|a| (a.y0.min(a.y1), a.y0.max(a.y1)))
        .unwrap_or((0.0, full));
    let origin = (p.frame.max(1) - 1) as f64 * pitch_mm + p.offset_mm;
    let y0 = (origin + a0).max(0.0);
    let y1 = origin + a1.min(full);
    let span_end_in_slot = {
        let k = (y0 / pitch_mm).floor();
        (k + 1.0) * pitch_mm
    };
    if y1 <= span_end_in_slot + 1e-6 || caps.frames <= 1 {
        return sc.scan(p, progress); // fits in its slot (or no strip adapter)
    }
    scan_span(sc, p, y0, y1, progress)
}

/// Thumbnails of every frame in the holder (strip adapter = 6 frames).
pub fn thumbnails(
    sc: &mut Scanner,
    base: &ScanParams,
    dpi: u32,
    progress: &mut dyn FnMut(usize, Progress) -> bool,
) -> Result<Vec<RawImage>> {
    let n = sc.caps.frames.max(1);
    let mut out = Vec::with_capacity(n as usize);
    for f in 1..=n {
        let p = ScanParams {
            dpi,
            frame: f,
            area: None,
            infrared: false,
            hw_samples: 1,
            // focus once on the first frame, keep it for the rest (fast)
            focus: if f == 1 { base.focus } else { Focus::Keep },
            ..base.clone()
        };
        let img = sc.scan(&p, &mut |pr| progress(f as usize, pr))?;
        out.push(img);
    }
    Ok(out)
}

/// Host-side multi-sampling: scan `passes` times and average with registration.
pub fn multi_pass(
    sc: &mut Scanner,
    p: &ScanParams,
    passes: u32,
    progress: &mut dyn FnMut(u32, Progress) -> bool,
) -> Result<RawImage> {
    let passes = passes.max(1);
    let mut imgs = Vec::with_capacity(passes as usize);
    for i in 0..passes {
        let pp = if i == 0 {
            p.clone()
        } else {
            ScanParams {
                focus: Focus::Keep,
                ..p.clone()
            }
        };
        imgs.push(scan_frame(sc, &pp, &mut |pr| progress(i + 1, pr))?);
    }
    if imgs.len() == 1 {
        return Ok(imgs.pop().unwrap());
    }
    Ok(register::average_passes(&imgs, 3))
}

/// HDR bracket: the metered exposure (with focus and auto exposure as `p` asks), then
/// the same frame `ev_step` stops darker and brighter, with the focus and the exposure
/// locked. Each exposure may be multi-pass. `progress` gets the exposure number (1..3)
/// and the pass number.
pub fn hdr_bracket(
    sc: &mut Scanner,
    p: &ScanParams,
    ev_step: f32,
    passes: u32,
    progress: &mut dyn FnMut(u32, u32, Progress) -> bool,
) -> Result<RawScan> {
    let step = ev_step.abs().max(0.1);
    let base = multi_pass(sc, p, passes, &mut |pass, pr| progress(1, pass, pr))?;
    // the exposure the scanner actually used (auto exposure resolved, analog gain included)
    let metered = sc.last_scan_exposure.unwrap_or(p.exposure);
    let mut out = vec![(0.0f32, base)];
    for (n, ev) in [(2u32, -step), (3, step)] {
        let mut e = metered;
        e.multiplier *= 2f64.powf(ev as f64);
        log::info!(
            "HDR exposure {n}/3 ({ev:+.1} EV): r={:.0} g={:.0} b={:.0} (metered r={:.0} g={:.0} b={:.0})",
            e.r * e.multiplier * e.gain[0],
            e.g * e.multiplier * e.gain[1],
            e.b * e.multiplier * e.gain[2],
            metered.r * metered.multiplier * metered.gain[0],
            metered.g * metered.multiplier * metered.gain[1],
            metered.b * metered.multiplier * metered.gain[2],
        );
        let q = ScanParams {
            exposure: e,
            auto_exposure: AutoExposure::Off,
            focus: Focus::Keep,
            ..p.clone()
        };
        let img = multi_pass(sc, &q, passes, &mut |pass, pr| progress(n, pass, pr))?;
        out.push((ev, img));
    }
    Ok(RawScan::bracket(out))
}

/// Detect picture frames in a raw (non-processed) image.
pub fn split_frames(
    raw: &RawImage,
    film: FilmType,
    hw_inverted: bool,
    frame_len_mm: f64,
) -> Vec<frames::FrameRect> {
    let planes = Planes::from_raw(&raw.rgb());
    let look = match (film.is_negative(), hw_inverted) {
        (true, false) => frames::GapLook::Bright,
        _ => frames::GapLook::Dark,
    };
    let expected = (frame_len_mm / 25.4 * raw.res_y as f64) as f32;
    frames::detect_frames(&planes, look, Some(expected))
}

/// Convert a frame rectangle detected on a preview (pixels) into a scan area in mm.
pub fn rect_to_area_mm(
    r: &frames::FrameRect,
    preview_dpi: u32,
    margin_mm: f64,
) -> crate::scanner::AreaMm {
    let k = 25.4 / preview_dpi.max(1) as f64;
    crate::scanner::AreaMm {
        x0: (r.x0 as f64 * k - margin_mm).max(0.0),
        y0: (r.y0 as f64 * k - margin_mm).max(0.0),
        x1: r.x1 as f64 * k + margin_mm,
        y1: r.y1 as f64 * k + margin_mm,
    }
}

pub fn check_cancel(ok: bool) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(Error::Cancelled)
    }
}

/// A picture located on the strip, in holder coordinates (mm from the strip origin).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DetectedFrame {
    /// Along the film (scanner Y).
    pub y0_mm: f64,
    pub y1_mm: f64,
    /// Across the film (scanner X).
    pub x0_mm: f64,
    pub x1_mm: f64,
    pub truncated: bool,
}

impl DetectedFrame {
    pub fn length_mm(&self) -> f64 {
        self.y1_mm - self.y0_mm
    }
}

#[derive(Debug, Clone)]
pub struct StripLayout {
    pub frames: Vec<DetectedFrame>,
    /// The low resolution raw overview of the whole holder.
    pub overview: RawImage,
    pub overview_dpi: u32,
}

/// One fast low-resolution pass over the whole holder, then picture detection.
/// This is how the number and the real positions of the frames on a strip are found.
pub fn detect_strip(
    sc: &mut Scanner,
    base: &ScanParams,
    negative: bool,
    progress: &mut dyn FnMut(Progress) -> bool,
) -> Result<StripLayout> {
    let caps = sc.caps.clone();
    let dpi = (caps.res_x_max / 32).max(caps.res_x_min).max(90);
    let p = ScanParams {
        dpi,
        area: None,
        frame: 1,
        bits: 8,
        infrared: false,
        hw_negative: false,
        hw_samples: 1,
        auto_exposure: crate::scanner::AutoExposure::Off,
        focus: Focus::Keep,
        offset_mm: 0.0,
        lines_per_read: base.lines_per_read.max(8),
        ..base.clone()
    };
    // One low-res tile per holder slot (the scanner cannot scan across slots),
    // stitched by position. The ~0.2 mm between slots is not scanned.
    let g0 = sc.geometry(&p)?;
    let n = caps.frames.max(1);
    let rows_total = ((n * caps.frame_offset) / g0.pitch_y) as usize;
    let mut overview = RawImage::new(g0.width, rows_total as u32, 3, g0.res_x, g0.res_y, 8);
    let mut written = vec![false; rows_total];
    for k in 1..=n {
        let tp = ScanParams {
            frame: k,
            ..p.clone()
        };
        let g = sc.geometry(&tp)?;
        let tile = sc.scan(&tp, progress)?;
        let row0 = (g.y / g.pitch_y) as usize;
        for r in 0..tile.height as usize {
            let dst = row0 + r;
            if dst < rows_total {
                overview
                    .row_mut(dst as u32)
                    .copy_from_slice(tile.row(r as u32));
                written[dst] = true;
            }
        }
        // End of the strip reached (no film in this slot): nothing can follow.
        let tp_planes = Planes::from_raw(&tile.rgb());
        let w = tp_planes.width;
        let cls = frames::classify(&tp_planes, negative, true, (w / 5, w - w / 5));
        let no_film = cls
            .iter()
            .filter(|c| **c == frames::Content::Opaque)
            .count();
        if k > 1 && no_film * 10 >= cls.len() * 7 {
            log::info!("no film in slot {k}: end of strip, stopping overview");
            overview = overview.crop(
                0,
                0,
                overview.width,
                ((row0 + tile.height as usize).min(rows_total)) as u32,
            );
            break;
        }
    }
    // the few rows between slots are never scanned: fill them from the nearest row above
    let h = overview.height as usize;
    for y in 1..h.min(written.len()) {
        if !written[y] && written[y - 1] {
            let prev = overview.row(y as u32 - 1).to_vec();
            overview.row_mut(y as u32).copy_from_slice(&prev);
            written[y] = true;
        }
    }
    let frames = frames_on_overview(&overview, negative);
    Ok(StripLayout {
        frames,
        overview,
        overview_dpi: dpi,
    })
}

/// Picture detection on a raw strip overview (pure function, usable offline).
pub fn frames_on_overview(overview: &RawImage, negative: bool) -> Vec<DetectedFrame> {
    let res = overview.res_y.max(1) as f64;
    let planes = Planes::from_raw(&overview.rgb());
    let frame_len = (36.0 / 25.4 * res) as f32;
    let pics = frames::find_pictures(&planes, negative, frame_len);
    let k = 25.4 / res;
    let kx = 25.4 / overview.res_x.max(1) as f64;
    pics.iter()
        .map(|pc| DetectedFrame {
            y0_mm: pc.rect.y0 as f64 * k,
            y1_mm: pc.rect.y1 as f64 * k,
            x0_mm: pc.rect.x0 as f64 * kx,
            x1_mm: pc.rect.x1 as f64 * kx,
            truncated: pc.truncated,
        })
        .collect()
}

/// Scan parameters that cover a detected picture with `margin_mm` of film around it.
/// Film kept around a detected picture along the film (mm). Nothing is cropped across
/// the film: the whole film width is always scanned, cropping is left to the user.
pub const DETECTED_MARGIN_MM: f64 = 1.5;

/// Scan window for a detected picture: full film width, `margin_mm` of film before and
/// after the picture along the film.
pub fn params_for_detected(
    base: &ScanParams,
    f: &DetectedFrame,
    caps: &crate::protocol::Capabilities,
    margin_mm: f64,
) -> ScanParams {
    let max_len = caps.boundary_y as f64 * caps.unit_mm;
    let width_mm = caps.boundary_x as f64 * caps.unit_mm;
    let pitch_mm = caps.frame_offset as f64 * caps.unit_mm;
    let len = (f.length_mm() + 2.0 * margin_mm).min(max_len);
    let centre = (f.y0_mm + f.y1_mm) / 2.0;
    let start = centre - len / 2.0;
    // slot whose nominal position is closest; the frame table is shifted by the rest
    let slot = ((start / pitch_mm).round() as i64).clamp(0, caps.frames.max(1) as i64 - 1);
    ScanParams {
        frame: slot as u32 + 1,
        offset_mm: start - slot as f64 * pitch_mm,
        area: Some(crate::scanner::AreaMm {
            x0: 0.0,
            x1: width_mm,
            y0: 0.0,
            y1: len,
        }),
        ..base.clone()
    }
}

/// Number of trailing rows where the film stopped moving (the scanner kept reading the
/// same line). On the LS-40 + SA-21 this happens when a window runs past the end of
/// the holder slot it started in. Stalled rows differ from each other only by sensor
/// noise (≈0.3 %), picture rows by grain and content (several %).
pub fn stalled_tail(raw: &RawImage) -> usize {
    let (w, h, c) = (
        raw.width as usize,
        raw.height as usize,
        raw.channels.min(3) as usize,
    );
    if h < 8 {
        return 0;
    }
    let ch = raw.channels as usize;
    let row_mean = |y: usize| -> f64 {
        let r = raw.row(y as u32);
        (0..w)
            .map(|x| (0..c).map(|k| r[x * ch + k] as f64).sum::<f64>())
            .sum::<f64>()
            / (w * c) as f64
    };
    let d: Vec<f64> = (0..h - 1)
        .map(|y| {
            let (a, b) = (raw.row(y as u32), raw.row(y as u32 + 1));
            let mut s = 0f64;
            for x in 0..w {
                for k in 0..c {
                    s += (a[x * ch + k] as f64 - b[x * ch + k] as f64).abs();
                }
            }
            s / (w * c) as f64 / (row_mean(y) + 64.0)
        })
        .collect();
    let mut sorted = d[..d.len() / 2].to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let thr = (0.35 * sorted[sorted.len() / 2]).max(0.004);
    let mut n = 0;
    while n < d.len() && d[d.len() - 1 - n] < thr {
        n += 1;
    }
    // a stalled run reads the same line: ignore short flat stretches (they are film)
    if n < 6 {
        0
    } else {
        n + 1
    }
}

/// Find where the film stopped, searching from `from_row` (a little before the slot end).
/// A stall repeats one line: every later row equals the first stalled row up to sensor
/// noise, however far away it is, whereas real image rows drift away progressively
/// (even in grainless, smooth areas). Returns the first stalled row, if any.
pub fn stall_start(raw: &RawImage, from_row: usize) -> Option<usize> {
    let (w, h, ch) = (
        raw.width as usize,
        raw.height as usize,
        raw.channels as usize,
    );
    let c = ch.min(3);
    if h < 8 || from_row + 6 >= h {
        return None;
    }
    let step = (w / 400).max(1);
    let diff = |a: usize, b: usize| -> f64 {
        let (ra, rb) = (raw.row(a as u32), raw.row(b as u32));
        let mut s = 0f64;
        let mut m = 0f64;
        let mut n = 0f64;
        for x in (0..w).step_by(step) {
            for k in 0..c {
                s += (ra[x * ch + k] as f64 - rb[x * ch + k] as f64).abs();
                m += ra[x * ch + k] as f64;
                n += 1.0;
            }
        }
        s / n / (m / n + 64.0)
    };
    for r0 in from_row..h - 6 {
        // noise level: adjacent differences after r0
        let mut adj: Vec<f64> = (r0..h - 1).map(|r| diff(r, r + 1)).collect();
        adj.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let noise = adj[adj.len() / 2].max(1e-4);
        // every later row must stay within noise of row r0 (no drift) ...
        let far = (r0 + 1..h)
            .step_by(((h - r0) / 24).max(1))
            .map(|r| diff(r0, r))
            .fold(0f64, f64::max);
        // ... and the rows before r0 must be moving (otherwise the stall started earlier)
        if far <= 2.5 * noise && (r0 == 0 || diff(r0 - 1, r0) > 0.0) {
            return Some(r0);
        }
    }
    None
}

/// Scan an arbitrary stretch of film `[y0_mm, y1_mm)` (strip coordinates), even across
/// holder slots: one window per slot, the stall at each slot end is detected from the
/// data, the pieces are aligned on their overlap (if any) and joined. Focus and
/// exposure are measured on the first window and reused, so the pieces match.
pub fn scan_span(
    sc: &mut Scanner,
    base: &ScanParams,
    y0_mm: f64,
    y1_mm: f64,
    progress: &mut dyn FnMut(Progress) -> bool,
) -> Result<RawImage> {
    let caps = sc.caps.clone();
    let pitch_mm = caps.frame_offset as f64 * caps.unit_mm;
    let max_len = caps.boundary_y as f64 * caps.unit_mm;
    let slots = caps.frames.max(1) as i64;
    let (ax0, ax1) = base
        .area
        .map(|a| (a.x0, a.x1))
        .unwrap_or((0.0, caps.boundary_x as f64 * caps.unit_mm));
    let mut out: Option<RawImage> = None;
    let mut cur = y0_mm.max(0.0);
    let mut params = base.clone();
    let mut pieces = 0;
    while cur < y1_mm - 0.5 {
        pieces += 1;
        if pieces > 8 {
            return Err(Error::Protocol(
                "scan_span: no progress along the film".into(),
            ));
        }
        let k = ((cur / pitch_mm).floor() as i64).clamp(0, slots - 1);
        let slot_end = (k + 1) as f64 * pitch_mm;
        // ask a little beyond the slot end: some positions travel slightly further
        // +0.5 mm: window heights are rounded down to whole lines
        let len = (y1_mm - cur + 0.5).min(max_len).min(if k + 1 < slots {
            slot_end - cur + 1.5
        } else {
            max_len
        });
        let p = ScanParams {
            frame: k as u32 + 1,
            offset_mm: cur - k as f64 * pitch_mm,
            area: Some(crate::scanner::AreaMm {
                x0: ax0,
                x1: ax1,
                y0: 0.0,
                y1: len.max(0.5),
            }),
            ..params.clone()
        };
        let raw = sc.scan(&p, progress)?;
        let mm_per_row = 25.4 / raw.res_y.max(1) as f64;
        // A stall can only happen where the window ran into the slot end: look for the
        // repeated-line signature from just before that point.
        let slot_end_row = ((slot_end - cur) / mm_per_row).floor() as i64;
        // (the last slot ends where the film does: the stall there is searched too)
        let stalled = if (slot_end_row as usize) < raw.height as usize + 1 {
            let from = (slot_end_row - (0.3 / mm_per_row) as i64).max(1) as usize;
            stall_start(&raw, from)
                .map(|r| raw.height as usize - r)
                .unwrap_or(0)
        } else {
            0
        };
        log::debug!("span: from {cur:.2} mm, slot end {slot_end:.2} mm (row {slot_end_row}), {} rows, {stalled} stalled", raw.height);
        let valid = raw.height as usize - stalled.min(raw.height as usize);
        log::info!(
            "span piece {pieces}: slot {} from {:.2} mm, {} rows valid of {} (to {:.2} mm)",
            k + 1,
            cur,
            valid,
            raw.height,
            cur + valid as f64 * mm_per_row
        );
        if valid == 0 {
            return Err(Error::Protocol(format!(
                "scanner did not move the film at {cur:.1} mm"
            )));
        }
        if let Some(dir) = std::env::var_os("OCS_SAVE_PIECES") {
            // diagnostics: keep every raw piece to study joins offline
            let path = std::path::Path::new(&dir).join(format!("piece-{:.2}mm.tif", cur));
            let _ = crate::output::save(&raw, &path, crate::output::Format::Tiff16, 95);
        }
        let piece = raw.crop(0, 0, raw.width, valid as u32);
        out = Some(match out.take() {
            None => piece,
            Some(prev) => join_rows(&prev, &piece, y0_mm, cur, mm_per_row),
        });
        let end = cur + valid as f64 * mm_per_row;
        // later pieces: same focus and exposure as the first one (the exposure it was
        // scanned with, analog gain included: the last auto exposure run may be another
        // frame's, or older)
        params.focus = crate::scanner::Focus::Keep;
        if let Some(e) = sc.last_scan_exposure {
            params.exposure = e;
        }
        params.auto_exposure = crate::scanner::AutoExposure::Off;
        if end >= y1_mm - 0.5 || k + 1 >= slots {
            // done, or the film ended: nothing lies beyond the last slot
            break;
        }
        let next = if stalled > 0 && end >= slot_end - 0.5 {
            slot_end
        } else {
            end
        };
        // start the next piece on the first piece's row grid, so the pieces can be
        // joined without a sub-row shift (one output row = several sensor lines)
        let rows = ((next - y0_mm.max(0.0)) / mm_per_row - 1e-6).ceil();
        cur = y0_mm.max(0.0) + rows * mm_per_row;
    }
    let out = out.ok_or_else(|| Error::Protocol("scan_span: empty".into()))?;
    // exactly the requested stretch (pieces may overshoot by the rounding margin)
    let want = ((y1_mm - y0_mm.max(0.0)) / 25.4 * out.res_y as f64).round() as u32;
    Ok(if out.height > want && want > 0 {
        out.crop(0, 0, out.width, want)
    } else {
        out
    })
}

/// Append `next` (which starts at `next_mm` on the strip) below `prev` (which starts at
/// `prev_mm`), aligning them on their overlap when there is one.
fn join_rows(
    prev: &RawImage,
    next: &RawImage,
    prev_mm: f64,
    next_mm: f64,
    mm_per_row: f64,
) -> RawImage {
    let (w, c) = (prev.width.min(next.width) as usize, prev.channels as usize);
    let g = 1.min(c - 1); // green (or the only channel) for matching
    let n_prev = prev.height as i64;
    let expected = ((next_mm - prev_mm) / mm_per_row).round() as i64; // prev row matching next row 0
    let mut start = expected.min(n_prev);
    let overlap = n_prev - expected;
    // The holder may also land a few pixels sideways in the next slot (4 px seen on a
    // real LS-40): search a horizontal shift `dx` too. next column x matches prev x+dx.
    const DX: i64 = 10;
    let wi = w as i64;
    let sad_rows = |pi: usize, ni: usize, dx: i64| -> f64 {
        let (a, b) = (prev.row(pi as u32), next.row(ni as u32));
        let mut s = 0f64;
        let mut n = 0f64;
        let mut x = DX;
        while x < wi - DX {
            s += (a[((x + dx) as usize) * c + g] as f64 - b[x as usize * c + g] as f64).abs();
            n += 1.0;
            x += 2;
        }
        s / n.max(1.0)
    };
    let mut dx_best = 0i64;
    if overlap >= 4 {
        // 2-D search on the overlapping rows: ±10 rows, ±10 columns
        let mut best = (f64::MAX, expected, 0i64);
        for i in (expected - 10).max(0)..=(expected + 10).min(n_prev - 3) {
            let n = (n_prev - i).min(next.height as i64) as usize;
            for dx in -DX..=DX {
                let sad = (0..n).map(|r| sad_rows(i as usize + r, r, dx)).sum::<f64>() / n as f64;
                if sad < best.0 {
                    best = (sad, i, dx);
                }
            }
        }
        start = best.1;
        dx_best = best.2;
        log::info!(
            "join: overlap {} rows, aligned at prev row {} (expected {}), dx {}",
            overlap,
            start,
            expected,
            dx_best
        );
    } else if n_prev > 0 && next.height > 0 {
        // no overlap: the rows meeting at the seam are nearly identical in content,
        // which still pins down the sideways shift
        let k = 3.min(next.height as usize).min(n_prev as usize);
        let seam = |dx: i64| -> f64 {
            (0..k)
                .map(|r| sad_rows(n_prev as usize - 1 - r, r, dx))
                .sum()
        };
        let mut best = (f64::MAX, 0i64);
        for dx in -DX..=DX {
            let sad = seam(dx);
            if sad < best.0 {
                best = (sad, dx);
            }
        }
        // Only believe a sideways shift that clearly explains the seam. Rows that do not
        // meet at all (a stalled piece's rows past the slot end, or flat film) match no
        // shift, and the best of those is noise: joining with it moves the whole next
        // piece sideways.
        dx_best = if best.0 < 0.5 * seam(0) { best.1 } else { 0 };
        log::info!("join: no overlap, sideways shift {dx_best} px from the seam rows");
    }
    // keep every valid row of `prev`; drop the rows of `next` it already covers
    let keep_prev = n_prev as u32;
    let gap = (expected - n_prev).max(0) as u32; // missing rows between the pieces
    let skip = (n_prev - start).max(0) as u32; // rows of `next` already present in `prev`
    let add = next.height.saturating_sub(skip);
    let mut out = RawImage::new(
        prev.width,
        keep_prev + gap + add,
        prev.channels,
        prev.res_x,
        prev.res_y,
        prev.bits,
    );
    for y in 0..keep_prev {
        out.row_mut(y).copy_from_slice(prev.row(y));
    }
    // a row of `next`, moved sideways by dx into prev's column frame (edges repeated)
    let shifted = |y: u32| -> Vec<u16> {
        let src = next.row(y);
        let wn = next.width as i64;
        let mut v = vec![0u16; prev.width as usize * c];
        for x in 0..prev.width as i64 {
            let sx = (x - dx_best).clamp(0, wn - 1) as usize;
            v[x as usize * c..(x as usize + 1) * c].copy_from_slice(&src[sx * c..(sx + 1) * c]);
        }
        v
    };
    for gi in 0..gap {
        // tiny unscannable gap between slots: repeat the nearest row
        let src = if gi < gap / 2 {
            prev.row(n_prev as u32 - 1).to_vec()
        } else {
            shifted(skip.min(next.height - 1))
        };
        out.row_mut(keep_prev + gi).copy_from_slice(&src);
    }
    for y in 0..add {
        out.row_mut(keep_prev + gap + y)
            .copy_from_slice(&shifted(skip + y));
    }
    out
}

/// Scan a detected picture at full quality, across holder slots if necessary.
pub fn scan_detected(
    sc: &mut Scanner,
    base: &ScanParams,
    f: &DetectedFrame,
    margin_mm: f64,
    progress: &mut dyn FnMut(Progress) -> bool,
) -> Result<RawImage> {
    let caps = sc.caps.clone();
    let width_mm = caps.boundary_x as f64 * caps.unit_mm;
    // whole film width: nothing is cropped across the film
    let p = ScanParams {
        area: Some(crate::scanner::AreaMm {
            x0: 0.0,
            x1: width_mm,
            y0: 0.0,
            y1: 1.0,
        }),
        ..base.clone()
    };
    // autofocus on the middle of the picture (in the slot holding the picture centre)
    let mut p = p;
    if matches!(p.focus, Focus::AutoCentre) {
        let pitch_mm = caps.frame_offset as f64 * caps.unit_mm;
        let centre = (f.y0_mm + f.y1_mm) / 2.0;
        let x = (((f.x0_mm + f.x1_mm) / 2.0) / caps.unit_mm) as u32;
        let y = (centre / caps.unit_mm) as u32;
        let _ = pitch_mm;
        sc.autofocus_at(x, y)?;
        p.focus = Focus::Keep;
    }
    scan_span(
        sc,
        &p,
        (f.y0_mm - margin_mm).max(0.0),
        f.y1_mm + margin_mm,
        progress,
    )
}
