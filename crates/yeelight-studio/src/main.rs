//! `yeelight-studio`: the desktop lighting studio plus its tray icon.
//!
//! Owner: `feat/ui` (this wiring is fixed: the tray is spawned here and its
//! handle passed to the app, so `feat/tray` never edits this file).

mod app;
mod mock;
mod pages;
mod theme;
mod tray;
mod widgets;
mod worker;

fn main() -> eframe::Result {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("Yeelight Studio")
            .with_app_id("yeelight-studio")
            .with_inner_size([980.0, 740.0])
            .with_min_inner_size([860.0, 640.0]),
        ..Default::default()
    };

    eframe::run_native(
        "Yeelight Studio",
        options,
        Box::new(|cc| {
            let ctx = cc.egui_ctx.clone();
            let tray = tray::spawn(move || ctx.request_repaint());
            Ok(Box::new(app::StudioApp::new(cc, tray)))
        }),
    )
}
