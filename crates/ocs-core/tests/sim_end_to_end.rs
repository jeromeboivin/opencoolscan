use ocs_core::process::{self, DustMode, FilmType, ProcessSettings};
use ocs_core::protocol::Model;
use ocs_core::scanner::{AutoExposure, Focus, ScanParams, Scanner};
use ocs_core::sim::{open_sim, FilmKind, SimConfig};
use ocs_core::transport::StatusMode;

fn open(cfg: SimConfig) -> Scanner {
    Scanner::open(Box::new(open_sim(cfg))).expect("open sim")
}

#[test]
fn identifies_ls40() {
    let sc = open(SimConfig::default());
    assert_eq!(sc.model, Model::Ls40);
    assert_eq!(sc.caps.res_x_max, 2900);
    assert_eq!(sc.caps.frames, 6);
    assert_eq!(sc.caps.max_bits, 14);
}

#[test]
fn nikon_status_mode_also_works() {
    let t = open_sim(SimConfig::default()).with_status_mode(StatusMode::Request);
    let sc = Scanner::open(Box::new(t)).unwrap();
    assert_eq!(sc.model, Model::Ls40);
}

#[test]
fn eject_and_load() {
    let mut sc = open(SimConfig::default());
    assert!(sc.has_document().unwrap());
    sc.eject().unwrap();
    assert!(!sc.has_document().unwrap());
    let p = ScanParams {
        dpi: 290,
        ..Default::default()
    };
    assert!(matches!(
        sc.scan(&p, &mut |_| true),
        Err(ocs_core::Error::NoDocument)
    ));
    sc.load().unwrap();
    assert!(sc.has_document().unwrap());
}

#[test]
fn scan_negative_with_ir_and_clean() {
    let mut sc = open(SimConfig::default());
    let p = ScanParams {
        dpi: 290,
        infrared: true,
        bits: 14,
        auto_exposure: AutoExposure::WhiteBalance,
        focus: Focus::AutoCentre,
        ..Default::default()
    };
    let raw = sc.scan(&p, &mut |_| true).unwrap();
    assert_eq!(raw.channels, 4);
    assert_eq!(raw.width, 290);
    assert_eq!(raw.height, 430);
    assert_eq!(sc.focus_position, 287);
    // AE should have balanced the orange mask: film base roughly equal in all channels
    let base = process::film::estimate_base(&process::Planes::from_raw(&raw));
    assert!(
        (base[0] - base[2]).abs() < 0.15,
        "base not balanced: {base:?}"
    );

    let s = ProcessSettings {
        film: FilmType::ColorNegative,
        dust: DustMode::Normal,
        ..Default::default()
    };
    let (out, rep) = process::process(&raw, &s);
    assert_eq!(out.channels, 3);
    let d = rep.dust.expect("dust report");
    assert!(d.defect_pixels > 5, "expected defects, got {:?}", d);
}

#[test]
fn eight_bit_odd_width_and_frames() {
    let mut sc = open(SimConfig {
        film: FilmKind::Slide,
        ..Default::default()
    });
    // 2900/6 = 483 -> odd width; 8-bit exercises odd padding
    let p = ScanParams {
        dpi: 483,
        bits: 8,
        frame: 3,
        focus: Focus::Keep,
        ..Default::default()
    };
    let raw = sc.scan(&p, &mut |_| true).unwrap();
    assert_eq!(raw.width % 2, 1);
    let (out, _) = process::process(&raw, &ProcessSettings::default());
    assert_eq!(out.width, raw.width);
}

#[test]
fn thumbnails_of_strip() {
    let mut sc = open(SimConfig::default());
    let base = ScanParams {
        bits: 8,
        focus: Focus::Keep,
        ..Default::default()
    };
    let th = ocs_core::workflow::thumbnails(&mut sc, &base, 145, &mut |_, _| true).unwrap();
    assert_eq!(th.len(), 6);
}

#[test]
fn detects_two_frames_on_simulated_strip() {
    // simulator strip with 2 exposed frames, the rest unexposed
    let mut sc = open(SimConfig {
        frames: 6,
        exposed_frames: 2,
        ..Default::default()
    });
    let base = ScanParams {
        focus: Focus::Keep,
        ..Default::default()
    };
    let l = ocs_core::workflow::detect_strip(&mut sc, &base, true, &mut |_| true).unwrap();
    assert_eq!(l.frames.len(), 2, "{:?}", l.frames);
}

#[test]
fn picture_straddling_slots_is_scanned_completely() {
    use ocs_core::workflow;
    // pictures shifted by 17.5 mm: picture 2 spans the slot 2/3 boundary
    let cfg = SimConfig {
        frames: 6,
        exposed_frames: 2,
        picture_shift: 2000,
        ..Default::default()
    };
    let base = ScanParams {
        dpi: 290,
        bits: 12,
        focus: Focus::Keep,
        auto_exposure: AutoExposure::Off,
        ..Default::default()
    };

    let mut sc = open(cfg.clone());
    let layout = workflow::detect_strip(&mut sc, &base, true, &mut |_| true).unwrap();
    assert_eq!(layout.frames.len(), 2, "{:?}", layout.frames);
    let f = layout.frames[1];
    let pitch_mm = 4351.0 * 25.4 / 2900.0;
    assert!(
        f.y0_mm < 2.0 * pitch_mm && f.y1_mm > 2.0 * pitch_mm,
        "picture 2 should straddle the boundary: {f:?}"
    );

    // a single window stalls at the slot end...
    let single = sc
        .scan(
            &workflow::params_for_detected(&base, &f, &sc.caps, 1.0),
            &mut |_| true,
        )
        .unwrap();
    assert!(
        workflow::stalled_tail(&single) > 20,
        "single window should stall"
    );

    // ...the span scan does not
    let stitched = workflow::scan_detected(&mut sc, &base, &f, 1.0, &mut |_| true).unwrap();
    let want_rows = ((f.length_mm() + 2.0) / 25.4 * 290.0).round() as i64;
    assert!(
        (stitched.height as i64 - want_rows).abs() <= 3,
        "{} rows, want {}",
        stitched.height,
        want_rows
    );

    // compare with a scanner without the travel limit
    let mut free = open(SimConfig {
        slot_travel_limit: false,
        ..cfg
    });
    let truth = workflow::scan_detected(&mut free, &base, &f, 1.0, &mut |_| true).unwrap();
    // flat rows at the end can only be genuine flat film, present in the truth as well
    assert!(workflow::stalled_tail(&stitched) <= workflow::stalled_tail(&truth) + 2);
    let n = stitched.height.min(truth.height);
    let mut err = 0f64;
    for y in 0..n {
        for (a, b) in stitched.row(y).iter().zip(truth.row(y)) {
            err += (*a as f64 - *b as f64).abs();
        }
    }
    let mae = err / (n as f64 * stitched.stride() as f64) / 65535.0;
    assert!(mae < 0.01, "stitched differs from ground truth: MAE {mae}");
}

#[test]
fn overlapping_pieces_are_aligned() {
    use ocs_core::workflow;
    // film travels 0.6 mm past the slot end before stalling: the pieces overlap
    let cfg = SimConfig {
        frames: 6,
        exposed_frames: 2,
        picture_shift: 2000,
        slot_overshoot: 70,
        ..Default::default()
    };
    let base = ScanParams {
        dpi: 725,
        bits: 12,
        focus: Focus::Keep,
        auto_exposure: AutoExposure::Off,
        ..Default::default()
    };
    let mut sc = open(cfg.clone());
    let layout = workflow::detect_strip(&mut sc, &base, true, &mut |_| true).unwrap();
    let f = layout.frames[1];
    let stitched = workflow::scan_detected(&mut sc, &base, &f, 1.0, &mut |_| true).unwrap();
    // reference: one single window on a scanner without the travel limit
    let mut free = open(SimConfig {
        slot_travel_limit: false,
        ..cfg
    });
    let p = workflow::params_for_detected(&base, &f, &free.caps, 1.0);
    let truth = free.scan(&p, &mut |_| true).unwrap();
    // same start; the single window is capped at the max window height
    assert!(
        stitched.height >= truth.height,
        "{} vs {}",
        stitched.height,
        truth.height
    );
    // the single window may start a few rows later (it is centred and height-capped):
    // find the constant offset first, then every row must match
    let row_err = |sy: u32, ty: u32| -> f64 {
        stitched
            .row(sy)
            .iter()
            .zip(truth.row(ty))
            .map(|(a, b)| (*a as f64 - *b as f64).abs())
            .sum::<f64>()
            / stitched.stride() as f64
            / 65535.0
    };
    let off = (0..12u32)
        .min_by(|&a, &b| {
            let ea: f64 = (0..300).map(|y| row_err(y + a, y)).sum();
            let eb: f64 = (0..300).map(|y| row_err(y + b, y)).sum();
            ea.partial_cmp(&eb).unwrap()
        })
        .unwrap();
    let n = (stitched.height - off).min(truth.height);
    let mut worst = 0f64;
    for y in 0..n {
        let e = row_err(y + off, y);
        if e > 0.02 {
            eprintln!("bad row {y}: {e:.3}");
        }
        worst = worst.max(e);
    }
    assert!(worst < 0.02, "worst row error {worst}");
}

#[test]
fn sideways_slot_shift_is_corrected() {
    use ocs_core::workflow;
    // pieces overlap (overshoot) AND land 8 px (2 rows at 725 dpi... here 2 columns) apart
    for overshoot in [70u32, 0] {
        let cfg = SimConfig {
            frames: 6,
            exposed_frames: 2,
            picture_shift: 2000,
            slot_overshoot: overshoot,
            slot_x_jitter: 8,
            ..Default::default()
        };
        let base = ScanParams {
            dpi: 725,
            bits: 12,
            focus: Focus::Keep,
            auto_exposure: AutoExposure::Off,
            ..Default::default()
        };
        let mut sc = open(cfg.clone());
        let layout = workflow::detect_strip(&mut sc, &base, true, &mut |_| true).unwrap();
        let f = layout.frames[1];
        let st = workflow::scan_detected(&mut sc, &base, &f, 1.0, &mut |_| true).unwrap();
        // the hair/specks are absent here, but the vertical stripes of the simulated scene
        // reveal any sideways jump: compare rows just before and after the slot boundary
        let pitch_mm = 4351.0 * 25.4 / 2900.0;
        let seam = (((2.0 * pitch_mm) - (f.y0_mm - 1.0)) / 25.4 * 725.0) as u32;
        let (a, b) = (st.row(seam - 6), st.row(seam + 6));
        let c = st.channels as usize;
        let mut best = (f64::MAX, 0i64);
        for dx in -6i64..=6 {
            let mut e = 0f64;
            for x in 10..(st.width as i64 - 10) {
                e += (a[(x as usize) * c + 1] as f64 - b[((x + dx) as usize) * c + 1] as f64).abs();
            }
            if e < best.0 {
                best = (e, dx);
            }
        }
        assert_eq!(
            best.1, 0,
            "sideways jump of {} columns left at the seam (overshoot {overshoot})",
            best.1
        );
    }
}

#[test]
fn hdr_bracket_merges_fuses_and_round_trips() {
    use ocs_core::library;
    use ocs_core::process::{RawScan, Stroke};
    let mut sc = open(SimConfig {
        film: FilmKind::Slide,
        frames: 1,
        ..Default::default()
    });
    let p = ScanParams {
        dpi: 290,
        infrared: true,
        auto_exposure: AutoExposure::Smart,
        focus: Focus::AutoCentre,
        ..Default::default()
    };
    let mut calls = 0;
    let scan = ocs_core::workflow::hdr_bracket(&mut sc, &p, 1.5, 1, &mut |_, _, _| {
        calls += 1;
        true
    })
    .unwrap();
    assert!(calls > 0);
    assert_eq!(scan.ev, vec![-1.5, 0.0, 1.5]);
    assert_eq!(scan.base_index(), 1);
    let mean = |r: &ocs_core::RawImage| {
        r.data.iter().map(|&v| v as f64).sum::<f64>() / r.data.len() as f64
    };
    let m: Vec<f64> = scan.exposures.iter().map(mean).collect();
    assert!(m[0] < m[1] && m[1] < m[2], "exposures not ordered: {m:?}");

    let s = ProcessSettings {
        film: FilmType::Positive,
        ..Default::default()
    };
    let (out, rep) = process::process_scan(&scan, &s);
    let hdr = rep.hdr.expect("merge report");
    // the darker exposure got ~1/2.8 of the light (measured from the data)
    let f = hdr.factors[0][1];
    assert!((f - 2f32.powf(-1.5)).abs() < 0.08, "ratio {f}");
    assert_eq!((out.width, out.height), (scan.width(), scan.height()));
    assert_eq!(out.channels, 3);

    // dodging the whole picture makes it lighter, burning makes it darker
    let paint = |ev: f32| ProcessSettings {
        local: vec![Stroke {
            ev,
            radius: 1.0,
            feather: 0.0,
            points: vec![[0.5, 0.5]],
        }],
        ..s.clone()
    };
    let light = mean(&process::process_scan(&scan, &paint(1.0)).0);
    let dark = mean(&process::process_scan(&scan, &paint(-1.0)).0);
    let plain = mean(&out);
    assert!(
        light > plain * 1.1 && dark < plain * 0.9,
        "{dark} {plain} {light}"
    );

    // the three originals are kept (one DNG each) and found again from any of them
    let dir = std::env::temp_dir().join(format!("ocs-hdr-{}", std::process::id()));
    let info = library::scan_info_of(&sc, &ScanParams::default(), &scan, 1);
    let (sidecar, doc) = library::save_scan(
        &dir,
        "x",
        &scan,
        &info,
        &Default::default(),
        &Default::default(),
        Some(&out),
    )
    .unwrap();
    assert_eq!(doc.exposures.len(), 3);
    let back: RawScan = library::open_document(&dir.join(&doc.exposures[2].file))
        .unwrap()
        .scan;
    assert_eq!(back.ev, scan.ev);
    assert_eq!(back.exposures[1].data, scan.exposures[1].data);
    assert!(library::open_document(&sidecar).unwrap().scan.is_hdr());
    std::fs::remove_dir_all(&dir).ok();
}

/// A scanner that cannot give the bright exposure all the light asked for (dense
/// negative, exposure at its limit): the merge must use the ratio it measures, and the
/// HDR rendering must keep the brightness of the single-exposure one.
#[test]
fn hdr_with_a_clamped_exposure_keeps_the_brightness() {
    let mut sc = open(SimConfig {
        film: FilmKind::BlackAndWhite,
        frames: 1,
        // the metered exposure is ~122700 device units: +1.5 EV is clamped to ~1.2x
        max_exposure: Some(150_000),
        ..Default::default()
    });
    let p = ScanParams {
        dpi: 290,
        bits: 12,
        auto_exposure: AutoExposure::On,
        focus: Focus::AutoCentre,
        ..Default::default()
    };
    let scan = ocs_core::workflow::hdr_bracket(&mut sc, &p, 1.5, 1, &mut |_, _, _| true).unwrap();
    let s = ProcessSettings {
        film: FilmType::BwNegative,
        ..Default::default()
    };
    let mean = |r: &ocs_core::RawImage| {
        r.data.iter().map(|&v| v as f64).sum::<f64>() / r.data.len() as f64 / 65535.0
    };
    let single = mean(&process::process(scan.base(), &s).0);
    let (out, rep) = process::process_scan(&scan, &s);
    let hdr = mean(&out);
    let f = rep.hdr.unwrap().factors[2][0];
    assert!(
        (f - 1.22).abs() < 0.1,
        "measured ratio of the clamped exposure: {f}"
    );
    assert!(
        (hdr - single).abs() < 0.05,
        "HDR mean {hdr:.3} vs single exposure {single:.3}"
    );
}

/// HDR only changes what the metered exposure clips: every tone the normal rendering
/// shows well (not blown, not crushed) keeps its value, so the picture keeps its
/// contrast and brightness.
#[test]
fn hdr_keeps_the_tones_that_are_not_clipped() {
    for (film, kind) in [
        (FilmKind::BlackAndWhite, FilmType::BwNegative),
        (FilmKind::ColorNegative, FilmType::ColorNegative),
        (FilmKind::Slide, FilmType::Positive),
    ] {
        let mut sc = open(SimConfig {
            film,
            frames: 1,
            ..Default::default()
        });
        let p = ScanParams {
            dpi: 290,
            bits: 12,
            auto_exposure: AutoExposure::On,
            focus: Focus::AutoCentre,
            ..Default::default()
        };
        let scan =
            ocs_core::workflow::hdr_bracket(&mut sc, &p, 1.5, 1, &mut |_, _, _| true).unwrap();
        let s = ProcessSettings {
            film: kind,
            ..Default::default()
        };
        let single = process::process(scan.base(), &s).0;
        let hdr = process::process_scan(&scan, &s).0;
        let mut d: Vec<f64> = single
            .data
            .iter()
            .zip(&hdr.data)
            .map(|(a, b)| (*a as f64 / 65535.0, *b as f64 / 65535.0))
            .filter(|(a, _)| *a > 0.05 && *a < 0.95)
            .map(|(a, b)| (a - b).abs())
            .collect();
        d.sort_by(f64::total_cmp);
        let mean = d.iter().sum::<f64>() / d.len().max(1) as f64;
        let p95 = d[d.len() * 95 / 100];
        eprintln!("{kind:?}: unclipped tones change by {mean:.4} on average, p95 {p95:.4}");
        // (the merge alone moves negatives by ~0.75 %: less noise in the dense areas)
        assert!(
            p95 < 0.015,
            "{kind:?}: unclipped tones changed, p95 {p95:.3}"
        );
    }
}

/// A frame moved towards the strip start: its window begins in the previous holder slot,
/// so the scan is joined from two pieces. The joined image must be the same picture as
/// the unshifted scan, moved by the shift (no sideways error at the join).
#[test]
fn negative_frame_offset_joins_pieces_without_shifting_them() {
    let scan = |offset_mm: f64| {
        let mut sc = open(SimConfig {
            noise: 0.0,
            ..SimConfig::default()
        });
        let p = ScanParams {
            dpi: 290,
            frame: 6,
            offset_mm,
            ..Default::default()
        };
        ocs_core::workflow::scan_frame(&mut sc, &p, &mut |_| true).unwrap()
    };
    let (a, b) = (scan(0.0), scan(-1.0));
    // -1 mm is 114 device px = 11 rows at 290 dpi (10 px per row)
    let shift = 11usize;
    let w = a.width as usize * a.channels as usize;
    let (mut sum, mut n) = (0f64, 0u64);
    for r in 50..(a.height as usize - 50) {
        for c in (0..w).step_by(3) {
            sum += (b.data[(r) * w + c] as f64 - a.data[(r - shift) * w + c] as f64).abs();
            n += 1;
        }
    }
    let mean = sum / n as f64;
    assert!(mean < 100.0, "joined piece misplaced: mean difference {mean:.0}");
}

/// A scanner whose command parser is out of step (a previous program died mid-command)
/// refuses the first MODE SELECT with 05/2c. Opening must resynchronise and succeed.
#[test]
fn open_recovers_when_mode_select_is_refused_once() {
    use ocs_core::protocol::Sense;
    use ocs_core::transport::{Reply, Transport};

    // The simulator only answers a phase query while a CDB is pending, so its idle
    // resynchronisation cannot be exercised here: `recover` is stubbed and counted.
    struct RefuseModeSelectOnce {
        inner: Box<dyn Transport>,
        armed: bool,
        recovered: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    }
    impl Transport for RefuseModeSelectOnce {
        fn command(&mut self, packet: &[u8], data_in: usize) -> ocs_core::Result<Reply> {
            if self.armed && packet.first() == Some(&0x15) {
                self.armed = false;
                return Ok(Reply {
                    data: vec![],
                    sense: Sense {
                        key: 5,
                        asc: 0x2c,
                        ascq: 0,
                        extra: 0,
                    },
                });
            }
            self.inner.command(packet, data_in)
        }
        fn describe(&self) -> String {
            self.inner.describe()
        }
        fn recover(&mut self) -> ocs_core::Result<()> {
            self.recovered
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }
    }

    let recovered = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let t = RefuseModeSelectOnce {
        inner: Box::new(open_sim(SimConfig::default())),
        armed: true,
        recovered: recovered.clone(),
    };
    let sc = Scanner::open(Box::new(t)).expect("open after resynchronising");
    assert_eq!(sc.model, Model::Ls40);
    assert_eq!(sc.caps.frames, 6);
    assert_eq!(recovered.load(std::sync::atomic::Ordering::SeqCst), 1);
}

/// The last frame pushed towards the strip end: the film stops there and the scanner would
/// keep reading one stalled line. The window is shortened to what the film reaches, and
/// whatever stalled is trimmed, so no band of repeated lines ends the image.
#[test]
fn last_frame_pushed_past_the_film_end_has_no_stalled_band() {
    let mut sc = open(SimConfig::default());
    let p = ScanParams {
        dpi: 290,
        frame: 6,
        offset_mm: 2.0,
        ..Default::default()
    };
    let full = ocs_core::workflow::scan_frame(
        &mut sc,
        &ScanParams {
            offset_mm: 0.0,
            ..p.clone()
        },
        &mut |_| true,
    )
    .unwrap();
    let raw = ocs_core::workflow::scan_frame(&mut sc, &p, &mut |_| true).unwrap();
    assert!(
        raw.height < full.height,
        "window not shortened: {} rows",
        raw.height
    );
    // the last rows are film, not copies of one line
    let w = raw.width as usize * raw.channels as usize;
    let h = raw.height as usize;
    let repeated = (h - 8..h - 1)
        .filter(|&r| raw.data[r * w..(r + 1) * w] == raw.data[(r + 1) * w..(r + 2) * w])
        .count();
    assert!(repeated <= 1, "{repeated} of the last rows repeat a line");
}

#[test]
fn clamp_to_reach_only_shortens_windows_that_pass_the_film_end() {
    use ocs_core::workflow::{clamp_to_reach, film_end_mm};
    let sc = open(SimConfig::default());
    let caps = sc.caps.clone();
    let full = caps.boundary_y as f64 * caps.unit_mm;
    let pitch = caps.frame_offset as f64 * caps.unit_mm;
    // in reach: untouched
    let mut p = ScanParams {
        frame: 6,
        ..Default::default()
    };
    assert!(!clamp_to_reach(&mut p, &caps));
    assert!(p.area.is_none());
    // pushed 2 mm past: ends where the film does
    let mut p = ScanParams {
        frame: 6,
        offset_mm: 2.0,
        ..Default::default()
    };
    assert!(clamp_to_reach(&mut p, &caps));
    let a = p.area.unwrap();
    assert!((5.0 * pitch + 2.0 + a.y1 - film_end_mm(&caps)).abs() < 1e-9);
    assert!(a.y1 < full);
    assert_eq!((a.x0, a.y0), (0.0, 0.0));
    // another frame moved the same way is still far from the end
    let mut p = ScanParams {
        frame: 3,
        offset_mm: 2.0,
        ..Default::default()
    };
    assert!(!clamp_to_reach(&mut p, &caps));
}
