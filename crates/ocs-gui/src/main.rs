//! OpenCoolScan — graphical scanning application for Nikon Coolscan scanners, with a
//! user interface modelled on Nikon Scan 4 (scan window, tool palette, preferences).

mod app;
mod crop;
mod curves;
mod dialogs;
mod documents;
mod docview;
mod frame_state;
mod palettes;
mod prefs;
mod repreview;
mod scan_window;
mod settings;
mod sync;
mod theme;
mod worker;

/// Application id: Wayland app_id / X11 WM_CLASS, and the name of the desktop file and
/// of the icon installed by `make install`.
const APP_ID: &str = "io.github.jeromeboivin.OpenCoolScan";

fn main() -> eframe::Result {
    env_logger::Builder::from_env(
        env_logger::Env::default().default_filter_or("warn,ocs_core=info,opencoolscan=info"),
    )
    .init();
    let icon = eframe::icon_data::from_png_bytes(include_bytes!(
        "../../../assets/icons/hicolor/256x256/apps/io.github.jeromeboivin.OpenCoolScan.png"
    ))
    .expect("embedded application icon");
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("OpenCoolScan")
            .with_app_id(APP_ID)
            .with_icon(icon)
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
