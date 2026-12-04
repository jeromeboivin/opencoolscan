//! Size and speed of the raw DNG on a real scan: `cargo run --release -p ocs-core
//! --example dng_bench -- scan-raw.tif` (an old-style 16-bit RGB/RGBI TIFF).
fn main() {
    let src = std::env::args().nth(1).expect("raw TIFF");
    let img = ocs_core::output::load(std::path::Path::new(&src)).unwrap();
    let out = std::env::temp_dir().join("ocs-dng-bench.dng");
    let meta = ocs_core::dng::DngMeta {
        model: "LS-40 ED".into(),
        ..Default::default()
    };
    let t = std::time::Instant::now();
    ocs_core::dng::write(&out, &img, &meta, None).unwrap();
    let tw = t.elapsed();
    let t = std::time::Instant::now();
    let back = ocs_core::dng::read(&out).unwrap();
    let tr = t.elapsed();
    assert!(back.image.data == img.data, "lossless");
    let raw = img.data.len() * 2;
    let size = std::fs::metadata(&out).unwrap().len() as usize;
    println!(
        "{}x{}x{}: {:.1} MB → {:.1} MB ({:.0} %), write {tw:.2?}, read {tr:.2?}",
        img.width,
        img.height,
        img.channels,
        raw as f64 / 1e6,
        size as f64 / 1e6,
        size as f64 * 100.0 / raw as f64
    );
    std::fs::remove_file(out).ok();
}
