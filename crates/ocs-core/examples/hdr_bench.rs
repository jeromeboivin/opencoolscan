//! Time the HDR pipeline on a saved raw bracket: hdr_bench SCAN.dng|SCAN.xmp [downsample]
use ocs_core::process::{self, FilmType, ProcessSettings, Stroke};
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let scan = ocs_core::library::open_document(std::path::Path::new(&a[1]))
        .unwrap()
        .scan;
    let f: u32 = a.get(2).and_then(|s| s.parse().ok()).unwrap_or(1);
    let t = std::time::Instant::now();
    let scan = scan.downsample(f);
    eprintln!(
        "{}x{}, {} exposures (downsample {:.0?})",
        scan.width(),
        scan.height(),
        scan.exposures.len(),
        t.elapsed()
    );
    let mut s = ProcessSettings {
        film: FilmType::ColorNegative,
        ..Default::default()
    };
    let t = std::time::Instant::now();
    let pre = process::prepare(&scan, &s);
    eprintln!("prepare: {:.0?}", t.elapsed());
    for (label, local) in [
        ("finish, no strokes", vec![]),
        (
            "finish, 1 stroke",
            vec![Stroke {
                ev: 1.0,
                radius: 0.1,
                feather: 0.5,
                points: vec![[0.5, 0.5], [0.6, 0.6]],
            }],
        ),
    ] {
        s.local = local;
        let t = std::time::Instant::now();
        let _ = process::finish(&pre, &s);
        eprintln!("{label}: {:.0?}", t.elapsed());
    }
    let t = std::time::Instant::now();
    let single = process::RawScan::single(scan.base().clone());
    let _ = process::process_scan(
        &single,
        &ProcessSettings {
            film: FilmType::ColorNegative,
            ..Default::default()
        },
    );
    eprintln!("single exposure, whole pipeline: {:.0?}", t.elapsed());
}
