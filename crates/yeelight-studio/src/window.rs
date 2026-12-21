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

use eframe::egui::{self, vec2, IconData, RawInput, Vec2, ViewportBuilder};

use crate::app::Studio;
use crate::screenshot::Script;
use crate::theme::{self, Palette};
use crate::tray::TrayEvent;
use crate::ui::{self, controls::Look, Shortcut};
use crate::worker::Waker;

/// Fits a 1366 x 768 screen with room to spare.
pub const DEFAULT_SIZE: [f32; 2] = [400.0, 620.0];
/// The smallest the layout holds together at.
pub const MIN_SIZE: [f32; 2] = [300.0, 360.0];

/// Most of the monitor a window may take when it opens.
const MONITOR_SHARE: f32 = 0.9;
/// Points always left free for a dock or panel and the title bar. The
/// share alone leaves too little on a small logical screen.
const MONITOR_RESERVE: f32 = 80.0;
/// How long to keep looking for the monitor after the window opens.
const MONITOR_WAIT: Duration = Duration::from_secs(5);

/// `size` capped so that a window of that size, with its title bar, fits on
/// a monitor of `monitor` points. An unknown monitor changes nothing.
pub fn fit_to_monitor(size: Vec2, monitor: Option<Vec2>) -> Vec2 {
    let Some(monitor) = monitor.filter(|m| m.x > 0.0 && m.y > 0.0) else {
        return size;
    };
    let usable = (monitor * MONITOR_SHARE).min(monitor - Vec2::splat(MONITOR_RESERVE));
    size.min(usable.max(MIN_SIZE.into())).floor()
}

fn same_size(a: Vec2, b: Vec2) -> bool {
    (a - b).abs().max_elem() < 1.5
}

/// Keeps the window on the screen. The monitor is not known until the
/// window is on it (on Wayland, only after the first frame), and its size
/// in points changes with the display scale, so the size is checked again
/// whenever the monitor changes. In between the user's own size stands.
struct Fit {
    /// The size to have where there is room for it.
    wanted: Vec2,
    /// The size last asked of the window system.
    asked: Vec2,
    monitor: Option<Vec2>,
}

impl Fit {
    fn new(size: Vec2) -> Self {
        Self {
            wanted: size,
            asked: size,
            monitor: None,
        }
    }

    /// The size to change to, if the window should change.
    fn update(&mut self, current: Vec2, monitor: Option<Vec2>) -> Option<Vec2> {
        let monitor = monitor.filter(|m| m.x > 0.0 && m.y > 0.0)?;
        if self.monitor.is_some_and(|m| same_size(m, monitor)) {
            return None;
        }
        self.monitor = Some(monitor);
        if !same_size(current, self.asked) {
            // The user has resized it since.
            self.wanted = current;
        }
        let target = fit_to_monitor(self.wanted, Some(monitor));
        self.asked = target;
        (!same_size(target, current)).then_some(target)
    }
}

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
        viewport.with_resizable(true).with_min_inner_size(MIN_SIZE)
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
                fit: Fit::new(size.into()),
                opened: Instant::now(),
            }))
        }),
    );
    waker.set(None);
    result
}

/// The app logo, rendered from `assets/yeelight-studio.svg`. Wayland ignores
/// it and takes the icon from the menu entry instead (see `desktop_entry`).
fn icon() -> IconData {
    eframe::icon_data::from_png_bytes(include_bytes!(
        "../../../assets/logo/yeelight-studio-256.png"
    ))
    .expect("the embedded logo is a valid PNG")
}

struct WindowApp<'a> {
    studio: &'a mut Studio,
    shortcuts: Vec<Shortcut>,
    keyboard_nav: bool,
    palette: Option<Palette>,
    script: Option<&'a mut Script>,
    fit: Fit,
    opened: Instant,
}

impl WindowApp<'_> {
    /// Shrink a window that is too large for its monitor, and remember the
    /// size for the next time the window opens.
    fn keep_on_screen(&mut self, ctx: &egui::Context) {
        let (monitor, filled) = ctx.input(|i| {
            let v = i.viewport();
            let filled = v.maximized == Some(true) || v.fullscreen == Some(true);
            (v.monitor_size, filled)
        });
        // A maximised window is the window system's to size.
        if filled || self.script.is_some() {
            return;
        }
        // Not the viewport's inner_rect: Wayland never reports one.
        let current = ctx.content_rect().size();
        if let Some(size) = self.fit.update(current, monitor) {
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
        }
        let size = fit_to_monitor(current, monitor) * ctx.zoom_factor();
        self.studio.window_size = Some(vec2(size.x.round(), size.y.round()));
    }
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
        self.keep_on_screen(ctx);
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

        let flowing = studio.flow.is_some() && studio.light.flowing;
        if animating || (flowing && studio.pinned_flow_phase.is_none()) {
            ctx.request_repaint();
        } else {
            let mut next = due.unwrap_or(Duration::from_secs(60));
            if studio.details_open || studio.rhythm.daylight() {
                next = next.min(Duration::from_secs(1));
            }
            // Landing on a monitor does not wake the window by itself.
            if self.fit.monitor.is_none() && self.opened.elapsed() < MONITOR_WAIT {
                next = next.min(Duration::from_millis(50));
            }
            ctx.request_repaint_after(next);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAPTOP: Vec2 = vec2(1920.0, 1080.0);

    #[test]
    fn a_size_that_fits_is_kept() {
        let default = Vec2::from(DEFAULT_SIZE);
        for monitor in [LAPTOP, LAPTOP / 1.25, LAPTOP / 1.5, vec2(1366.0, 768.0)] {
            assert_eq!(fit_to_monitor(default, Some(monitor)), default);
        }
    }

    #[test]
    fn an_unknown_monitor_changes_nothing() {
        let size = vec2(3000.0, 2000.0);
        assert_eq!(fit_to_monitor(size, None), size);
        assert_eq!(fit_to_monitor(size, Some(Vec2::ZERO)), size);
    }

    #[test]
    fn a_large_size_leaves_room_for_bars() {
        // 200 % on a 1080-line panel: the 80-point reserve decides.
        let fitted = fit_to_monitor(vec2(440.0, 700.0), Some(LAPTOP / 2.0));
        assert_eq!(fitted, vec2(440.0, 460.0));
        // On a large screen the 90 % share decides.
        let fitted = fit_to_monitor(vec2(5000.0, 5000.0), Some(LAPTOP));
        assert_eq!(fitted, vec2(1728.0, 972.0));
    }

    #[test]
    fn never_capped_below_the_minimum() {
        let fitted = fit_to_monitor(vec2(400.0, 620.0), Some(vec2(320.0, 240.0)));
        assert_eq!(fitted, Vec2::from(MIN_SIZE));
        // Nor is a small window grown.
        let small = vec2(200.0, 310.0);
        assert_eq!(fit_to_monitor(small, Some(LAPTOP)), small);
    }

    #[test]
    fn corrected_once_the_monitor_is_known() {
        let mut fit = Fit::new(vec2(400.0, 620.0));
        let opened = vec2(400.0, 620.0);
        assert_eq!(fit.update(opened, None), None);
        let small = Some(LAPTOP / 2.0);
        assert_eq!(fit.update(opened, small), Some(vec2(400.0, 460.0)));
        assert_eq!(fit.update(vec2(400.0, 460.0), small), None);
        // The user may then make it as large as they like.
        assert_eq!(fit.update(vec2(400.0, 540.0), small), None);
    }

    #[test]
    fn a_late_scale_factor_gives_the_size_back() {
        // Wayland may report a whole-number scale first, then the real one.
        let mut fit = Fit::new(vec2(400.0, 620.0));
        let first = fit.update(vec2(400.0, 620.0), Some(LAPTOP / 2.0));
        assert_eq!(first, Some(vec2(400.0, 460.0)));
        let then = fit.update(vec2(400.0, 460.0), Some(LAPTOP / 1.5));
        assert_eq!(then, Some(vec2(400.0, 620.0)));
    }

    #[test]
    fn a_new_monitor_keeps_the_users_size() {
        let mut fit = Fit::new(vec2(400.0, 620.0));
        assert_eq!(fit.update(vec2(400.0, 620.0), Some(LAPTOP)), None);
        let resized = vec2(500.0, 900.0);
        assert_eq!(fit.update(resized, Some(LAPTOP * 2.0)), None);
        assert_eq!(
            fit.update(resized, Some(vec2(1366.0, 768.0))),
            Some(vec2(500.0, 688.0))
        );
    }

    #[test]
    fn the_embedded_logo_decodes() {
        let icon = super::icon();
        assert_eq!((icon.width, icon.height), (256, 256));
    }
}
