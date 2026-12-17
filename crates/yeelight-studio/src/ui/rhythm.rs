//! The two rhythms: "Follow daylight" and "Colour flow", their note when
//! a manual change ends one, the flow's options, and the daylight horizon
//! along the bottom edge.

use eframe::egui::{self, pos2, vec2, Align2, Id, Rect, Shape, Stroke, Ui};
use yeelight_core::flow::{FLOW_SPEED_MAX_MS, FLOW_SPEED_MIN_MS};

use super::controls::{self, Kind, Look};
use crate::app::Studio;
use crate::model::Rhythm;
use crate::theme;

pub const TOGGLES: f32 = 30.0;
const NOTE: f32 = 22.0;
const OPTION_ROW: f32 = 30.0;
const OPTIONS: f32 = OPTION_ROW * 2.0 + 48.0;
/// The most that can appear below the toggles (a note and the flow
/// options, or a note and the horizon under the shelf). The layout keeps
/// this free so the rest of the window holds still.
pub const EXTENSION: f32 = NOTE + if OPTIONS > HORIZON { OPTIONS } else { HORIZON };

/// Height the rhythm block needs.
pub fn height(studio: &Studio) -> f32 {
    let mut h = TOGGLES;
    if studio.note.is_some() {
        h += NOTE;
    }
    if studio.rhythm.flow_chosen() {
        h += OPTIONS;
    }
    h
}

pub fn rhythm(ui: &mut Ui, look: &Look, studio: &mut Studio, rect: Rect) {
    let p = look.p;
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::top_down(egui::Align::Center)),
    );
    let ui = &mut child;
    ui.spacing_mut().item_spacing.y = 0.0;

    // The two toggles, centred as a pair.
    let row = Rect::from_min_size(rect.min, vec2(rect.width(), TOGGLES));
    let mut row_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(row)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    let gap = 28.0;
    let pair_width = controls::toggle_width(&row_ui, "Follow daylight")
        + gap
        + controls::toggle_width(&row_ui, "Colour flow");
    row_ui.add_space(((row.width() - pair_width) / 2.0).max(0.0));
    row_ui.spacing_mut().item_spacing.x = gap;
    if controls::toggle(
        &mut row_ui,
        look,
        studio.rhythm.daylight(),
        "Follow daylight",
    )
    .clicked()
    {
        studio.toggle_daylight();
    }
    if controls::toggle(
        &mut row_ui,
        look,
        studio.rhythm.flow_chosen(),
        "Colour flow",
    )
    .clicked()
    {
        studio.toggle_flow();
    }
    ui.allocate_space(vec2(rect.width(), TOGGLES));

    if let Some(note) = &studio.note {
        let r = Rect::from_min_size(
            pos2(rect.left(), ui.cursor().top()),
            vec2(rect.width(), NOTE),
        );
        controls::paint_text(
            ui,
            r.center(),
            Align2::CENTER_CENTER,
            &note.text,
            theme::small(),
            p.fg,
        );
        ui.allocate_space(vec2(rect.width(), NOTE));
    }

    if studio.rhythm.flow_chosen() {
        flow_options(ui, look, studio, rect.width());
    }
}

fn flow_options(ui: &mut Ui, look: &Look, studio: &mut Studio, width: f32) {
    let p = look.p;
    let label_w = 86.0;
    let value_w = 52.0;
    let slider_w = (width - label_w - value_w - 16.0).clamp(120.0, 300.0);
    let total = label_w + slider_w + value_w + 16.0;
    let span = (FLOW_SPEED_MAX_MS - FLOW_SPEED_MIN_MS) as f32;

    let mut speed = studio.prefs.speed;
    let mut intensity = studio.prefs.intensity;
    let mut changed = None;

    ui.add_space(8.0);
    for (label, value_text, t, id) in [
        (
            "Transition",
            format!("{:.1} s", speed as f32 / 1000.0),
            (speed - FLOW_SPEED_MIN_MS) as f32 / span,
            Id::new("flow-speed"),
        ),
        (
            "Intensity",
            format!("{intensity} %"),
            (f32::from(intensity) - 1.0) / 99.0,
            Id::new("flow-intensity"),
        ),
    ] {
        ui.allocate_ui_with_layout(
            vec2(total, OPTION_ROW),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let (r, _) =
                    ui.allocate_exact_size(vec2(label_w, OPTION_ROW), egui::Sense::hover());
                controls::paint_text(
                    ui,
                    r.left_center(),
                    Align2::LEFT_CENTER,
                    label,
                    theme::body(),
                    p.fg,
                );
                let (response, new) = controls::line_slider(ui, look, id, t, slider_w);
                let (r, _) =
                    ui.allocate_exact_size(vec2(value_w, OPTION_ROW), egui::Sense::hover());
                controls::paint_text(
                    ui,
                    r.right_center(),
                    Align2::RIGHT_CENTER,
                    &value_text,
                    theme::body(),
                    p.fg,
                );
                let last = response.drag_stopped()
                    || response.clicked()
                    || (new.is_some() && !response.dragged());
                if let Some(t) = new {
                    if id == Id::new("flow-speed") {
                        let ms = FLOW_SPEED_MIN_MS as f32 + t * span;
                        speed = ((ms / 100.0).round() * 100.0) as u32;
                    } else {
                        intensity = (1.0 + t * 99.0).round() as u8;
                    }
                    changed = Some(last);
                } else if response.drag_stopped() {
                    changed = Some(true);
                }
            },
        );
    }
    if let Some(last) = changed {
        studio.set_flow_options(speed, intensity, last);
    }

    ui.add_space(10.0);
    let running = studio.rhythm == Rhythm::FlowRunning;
    let label = if running { "Stop flow" } else { "Start flow" };
    let enabled = studio.connected();
    if controls::button(ui, look, label, Kind::Primary, enabled).clicked() {
        if running {
            studio.stop_flow();
        } else {
            studio.start_flow();
        }
    }
}

/// Height of the horizon band at the bottom of the window.
pub const HORIZON: f32 = 46.0;

/// The daylight curve as a thin horizon along the bottom of `rect` (the
/// window), with a marker at the current time.
pub fn horizon(ui: &Ui, look: &Look, rect: Rect, now_minute: f32) {
    let p = look.p;
    let band = Rect::from_min_max(
        pos2(rect.left(), rect.bottom() - HORIZON),
        pos2(rect.right(), rect.bottom() - 8.0),
    );
    let samples = yeelight_core::circadian_curve(144);
    if samples.is_empty() {
        return;
    }
    let point = |minute: f32, brightness: u8| {
        let x = band.left() + minute / 1440.0 * band.width();
        let y = band.bottom() - (f32::from(brightness.max(1)) - 1.0) / 99.0 * band.height();
        pos2(x, y)
    };
    let mut points: Vec<_> = samples
        .iter()
        .map(|s| point(s.minute, s.brightness))
        .collect();
    // Close the day at midnight so the line reaches the right edge.
    if let Some(first) = samples.first() {
        points.push(point(1440.0, first.brightness));
    }
    ui.painter()
        .add(Shape::line(points.clone(), Stroke::new(1.5, p.faint(0.8))));

    // Marker: interpolate the curve at the current minute.
    let step = 1440.0 / samples.len() as f32;
    let i = ((now_minute / step) as usize).min(samples.len() - 1);
    let a = points[i];
    let b = points[(i + 1).min(points.len() - 1)];
    let t = (now_minute - samples[i].minute) / step;
    let marker = a.lerp(b, t.clamp(0.0, 1.0));
    let painter = ui.painter();
    painter.line_segment(
        [pos2(marker.x, band.bottom() + 4.0), marker],
        Stroke::new(1.0, p.faint(0.6)),
    );
    painter.circle_filled(marker, 4.5, p.fg);
}
