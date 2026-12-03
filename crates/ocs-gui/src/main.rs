//! OpenCoolScan — graphical scanning application for Nikon Coolscan scanners, with a
//! user interface modelled on Nikon Scan 4 (scan window, tool palette, preferences).

mod app;
mod curves;
mod dialogs;
mod palettes;
mod prefs;
mod scan_window;
mod settings;
mod theme;
mod worker;

fn main() -> eframe::Result {
    env_logger::Builder::from_env(
        env_logger::Env::default().default_filter_or("warn,ocs_core=info,opencoolscan=info"),
    )
    .init();
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("OpenCoolScan")
            .with_inner_size([1400.0, 900.0])
            .with_min_inner_size([1000.0, 640.0]),
        ..Default::default()
    };
    eframe::run_native(
        "OpenCoolScan",
        options,
        Box::new(|cc| Ok(Box::new(app::App::new(cc)))),
    )
}
