//! One window's life: create it, run frames against the [`Studio`], and
//! return when it closes.
//!
//! The studio is borrowed, not owned, so it survives the window. That is
//! how hide-to-tray works on Wayland, where a window cannot be hidden and
//! shown again (winit's `set_visible` does nothing there, and a minimised
//! window cannot be restored): closing the window really closes it, the
//! studio keeps running with the tray, and `ShowWindow` opens a new one.

use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, IconData, RawInput, ViewportBuilder};

use crate::app::Studio;
use crate::contrast::Lin;
use crate::screenshot::Script;
use crate::theme::{self, Palette};
use crate::tray::TrayEvent;
use crate::ui::{self, controls::Look, Shortcut};
use crate::worker::Waker;

pub const DEFAULT_SIZE: [f32; 2] = [440.0, 700.0];
pub const MIN_SIZE: [f32; 2] = [380.0, 600.0];

/// Open a window on `studio` and run it until it closes.
pub fn run(studio: &mut Studio, waker: &Waker, script: Option<&mut Script>) -> eframe::Result {
    let size = script
        .as_ref()
        .map(|s| s.initial_size())
        .or(studio.window_size.map(|s| [s.x, s.y]))
        .unwrap_or(DEFAULT_SIZE);
    let mut viewport = ViewportBuilder::default()
        .with_title("Yeelight Studio")
        .with_app_id("yeelight-studio")
        .with_icon(Arc::new(icon()))
        .with_inner_size(size);
    viewport = if script.is_some() {
        viewport.with_resizable(false)
    } else {
        viewport.with_min_inner_size(MIN_SIZE)
    };
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    studio.window_opening();
    let result = eframe::run_native(
        "yeelight-studio",
        options,
        Box::new(|cc| {
            theme::install_fonts(&cc.egui_ctx);
            waker.set(Some(cc.egui_ctx.clone()));
            Ok(Box::new(WindowApp {
                studio,
                shortcuts: Vec::new(),
                keyboard_nav: false,
                palette: None,
                script,
            }))
        }),
    );
    waker.set(None);
    result
}

/// A soft disc of warm light, for the window icon.
fn icon() -> IconData {
    let n = 64u32;
    let mut rgba = Vec::with_capacity((n * n * 4) as usize);
    let c = (n as f32 - 1.0) / 2.0;
    for y in 0..n {
        for x in 0..n {
            let d = ((x as f32 - c).hypot(y as f32 - c)) / c;
            let glow = (1.0 - d).clamp(0.0, 1.0);
            let a = ((1.0 - d) * 24.0).clamp(0.0, 1.0);
            let warm =
                Lin::from_srgb8(255, 176, 92).lerp(Lin::from_srgb8(255, 236, 200), glow * glow);
            let [r, g, b] = warm.to_srgb8();
            rgba.extend_from_slice(&[r, g, b, (a * 255.0) as u8]);
        }
    }
    IconData {
        rgba,
        width: n,
        height: n,
    }
}

struct WindowApp<'a> {
    studio: &'a mut Studio,
    shortcuts: Vec<Shortcut>,
    keyboard_nav: bool,
    palette: Option<Palette>,
    script: Option<&'a mut Script>,
}

impl eframe::App for WindowApp<'_> {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut RawInput) {
        // Under a bare X server there is no window manager to give the
        // window focus, and egui shows no widget focus without it.
        if self.script.is_some() {
            raw.focused = true;
        }
        ui::note_navigation(raw, &mut self.keyboard_nav);
        if self.studio.connected() && !self.studio.details_open {
            let taken = ui::take_shortcuts(ctx, raw);
            self.shortcuts.extend(taken);
        }
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        theme::DUSK.to_normalized_gamma_f32()
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let now = Instant::now();
        let studio = &mut *self.studio;

        for request in studio.drain_tray() {
            match request {
                TrayEvent::ShowWindow => {
                    studio.look_now();
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    // Wayland has no way to take focus; there the most a
                    // window can do is ask the compositor for attention.
                    if !ctx.input(|i| i.focused) {
                        ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(
                            egui::UserAttentionType::Informational,
                        ));
                    }
                }
                TrayEvent::Quit => {
                    studio.quit = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                _ => {}
            }
        }
        if ctx.input(|i| i.viewport().close_requested()) && studio.tray.is_none() {
            studio.quit = true;
        }

        studio.note_focus(ctx.input(|i| i.focused));

        if let Some(script) = &mut self.script {
            script.step(ctx, studio, &mut self.keyboard_nav);
        }

        for shortcut in self.shortcuts.drain(..) {
            ui::apply_shortcut(studio, shortcut);
        }

        let due = studio.pump(now);
        studio.update_field(now);
        let (frame, animating) = studio.field.frame(now);
        let palette = Palette::new(&frame.field);
        if self.palette != Some(palette) {
            theme::apply_style(ctx, &palette);
            self.palette = Some(palette);
        }
        let look = Look {
            p: palette,
            keyboard: self.keyboard_nav,
            field: frame.field,
            screen: ctx.content_rect(),
        };
        let minute = ui::minute_of_day(studio.time_of_day());

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ctx, |ui_| ui::draw(ui_, &look, studio, &frame, minute));

        studio.update_tray();
        if let Some(rect) = ctx.input(|i| i.viewport().inner_rect) {
            studio.window_size = Some(rect.size());
        }

        let flowing = studio.flow.is_some() && studio.light.flowing;
        if animating || (flowing && studio.pinned_flow_phase.is_none()) {
            ctx.request_repaint();
        } else {
            let mut next = due.unwrap_or(Duration::from_secs(60));
            if studio.details_open || studio.rhythm.daylight() {
                next = next.min(Duration::from_secs(1));
            }
            ctx.request_repaint_after(next);
        }
    }
}
