//! The eframe application: page navigation, the shared light state, and
//! the glue between the worker, the tray, and the pages.
//!
//! Owner: `feat/ui`.

use eframe::egui;
use yeelight_core::LightState;

use crate::tray::{TrayEvent, TrayHandle};

pub struct StudioApp {
    tray: Option<TrayHandle>,
    state: LightState,
}

impl StudioApp {
    pub fn new(_cc: &eframe::CreationContext<'_>, tray: Option<TrayHandle>) -> Self {
        Self {
            tray,
            state: LightState::unknown(),
        }
    }

    /// Drain tray clicks and mirror the current state into the tray.
    fn sync_tray(&mut self, ctx: &egui::Context) {
        let Some(tray) = &self.tray else { return };
        for event in tray.events().try_iter() {
            match event {
                TrayEvent::ShowWindow => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                TrayEvent::Quit => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                // feat/ui: route these through the worker.
                TrayEvent::TogglePower | TrayEvent::Brightness(_) | TrayEvent::Scene(_) => {
                    log::debug!("tray event not handled yet: {event:?}");
                }
            }
        }
        tray.update(&self.state);
    }
}

impl eframe::App for StudioApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.sync_tray(ctx);
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(ui.available_height() / 3.0);
                ui.heading("Yeelight Studio");
                ui.label("Skeleton build: the studio is not implemented yet.");
            });
        });
    }
}
