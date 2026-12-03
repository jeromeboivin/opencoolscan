//! Locate the film stall in saved raw scans: `cargo run --example stall -- file.tif:start_mm ...`
fn main() {
    let pitch_mm = 4351.0 * 25.4 / 2900.0;
    for arg in std::env::args().skip(1) {
        let (path, start) = arg
            .split_once(':')
            .map(|(p, s)| (p.to_string(), s.parse::<f64>().unwrap()))
            .unwrap_or((arg.clone(), 0.0));
        let raw = ocs_core::output::load(std::path::Path::new(&path)).expect("load");
        let mm = 25.4 / raw.res_y.max(1) as f64;
        let slot_end = ((start / pitch_mm).floor() + 1.0) * pitch_mm;
        let from = (((slot_end - start) / mm) - 0.3 / mm).max(1.0) as usize;
        match ocs_core::workflow::stall_start(&raw, from) {
            Some(r) => println!(
                "{path}: stall from row {r} = {:.2} mm on the strip (slot end {:.2})",
                start + r as f64 * mm,
                slot_end
            ),
            None => println!(
                "{path}: no stall (window ends at {:.2}, slot end {:.2})",
                start + raw.height as f64 * mm,
                slot_end
            ),
        }
    }
}
