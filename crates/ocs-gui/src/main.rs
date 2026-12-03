//! OpenCoolScan — graphical scanning application (Nikon Scan replacement).

mod app;
mod settings;
mod worker;

fn main() -> eframe::Result {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn,ocs_core=info,opencoolscan=info")).init();
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("OpenCoolScan")
            .with_inner_size([1280.0, 860.0])
            .with_min_inner_size([900.0, 600.0]),
        ..Default::default()
    };
    eframe::run_native("OpenCoolScan", options, Box::new(|cc| Ok(Box::new(app::App::new(cc)))))
}
