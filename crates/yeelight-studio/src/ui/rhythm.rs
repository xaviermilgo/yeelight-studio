//! The two rhythms: "Follow daylight" and "Colour flow", their note when
//! a manual change ends one, the flow's options, and the daylight horizon
//! along the bottom edge.

use std::sync::Arc;

use eframe::egui::{self, pos2, vec2, Align2, Galley, Id, Rect, Shape, Stroke, Ui};
use yeelight_core::flow::{FLOW_SPEED_MAX_MS, FLOW_SPEED_MIN_MS};

use super::controls::{self, Kind, Look};
use crate::app::Studio;
use crate::model::Rhythm;
use crate::theme;

pub const TOGGLES: f32 = 30.0;
/// A note of one line.
pub const NOTE: f32 = 22.0;
/// A note wrapped onto a second line.
pub const NOTE_TWO_LINES: f32 = 34.0;
const OPTION_ROW: f32 = 28.0;
const OPTIONS_GAP: f32 = 6.0;
/// Two sliders and the start button.
pub const OPTIONS: f32 = OPTION_ROW * 2.0 + OPTIONS_GAP * 2.0 + 36.0;
/// The most that can appear below the toggles (a note and the flow
/// options, or a note and the horizon under the shelf). The layout keeps
/// this free so the rest of the window holds still.
pub const EXTENSION: f32 = NOTE + if OPTIONS > HORIZON { OPTIONS } else { HORIZON };

/// The note under the toggles, wrapped to `width`, and the height it takes.
fn note(ui: &Ui, studio: &Studio, width: f32, color: egui::Color32) -> Option<(Arc<Galley>, f32)> {
    let text = studio.note.as_ref()?.text.clone();
    let mut job = egui::text::LayoutJob::simple(text, theme::small(), color, width);
    job.halign = egui::Align::Center;
    let galley = ui.painter().layout_job(job);
    let height = (galley.size().y + 2.0).max(NOTE);
    Some((galley, height))
}

/// Height the rhythm block needs at `width`.
pub fn height(ui: &Ui, studio: &Studio, width: f32) -> f32 {
    let mut h = TOGGLES;
    if let Some((_, note_h)) = note(ui, studio, width, egui::Color32::WHITE) {
        h += note_h;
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
    let names = ["Follow daylight", "Colour flow"];
    let labels_width = |labels: [&str; 2]| {
        labels
            .map(|l| controls::toggle_width(&row_ui, l))
            .iter()
            .sum::<f32>()
    };
    let gap = 28.0;
    let labels = if labels_width(names) + gap <= row.width() {
        names
    } else {
        ["Daylight", "Flow"]
    };
    let pair_width = labels_width(labels) + gap;
    row_ui.add_space(((row.width() - pair_width) / 2.0).max(0.0));
    row_ui.spacing_mut().item_spacing.x = gap;
    if controls::toggle(
        &mut row_ui,
        look,
        studio.rhythm.daylight(),
        labels[0],
        names[0],
    )
    .clicked()
    {
        studio.toggle_daylight();
    }
    if controls::toggle(
        &mut row_ui,
        look,
        studio.rhythm.flow_chosen(),
        labels[1],
        names[1],
    )
    .clicked()
    {
        studio.toggle_flow();
    }
    ui.allocate_space(vec2(rect.width(), TOGGLES));

    if let Some((galley, height)) = note(ui, studio, rect.width(), p.fg) {
        let top = ui.cursor().top() + (height - galley.size().y) / 2.0;
        ui.painter()
            .galley(pos2(rect.center().x, top), galley, p.fg);
        ui.allocate_space(vec2(rect.width(), height));
    }

    if studio.rhythm.flow_chosen() {
        flow_options(ui, look, studio, rect.width());
    }

    // When the options open in a window too short to show them, scroll to
    // them, with the toggles still in sight.
    let id = Id::new("flow-options-open");
    let open = studio.rhythm.flow_chosen();
    if ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false) != open {
        // Only once this frame's layout has made room for them.
        if !open || rect.height() >= TOGGLES + OPTIONS {
            ui.data_mut(|d| d.insert_temp(id, open));
        }
        if open {
            ui.scroll_to_rect_animation(
                rect,
                Some(egui::Align::TOP),
                egui::style::ScrollAnimation::none(),
            );
        }
    }
}

fn flow_options(ui: &mut Ui, look: &Look, studio: &mut Studio, width: f32) {
    let p = look.p;
    let label_w = if width < 320.0 { 74.0 } else { 86.0 };
    let value_w = 52.0;
    let slider_w = (width - label_w - value_w - 16.0).clamp(100.0, 300.0);
    let total = label_w + slider_w + value_w + 16.0;
    let span = (FLOW_SPEED_MAX_MS - FLOW_SPEED_MIN_MS) as f32;

    let mut speed = studio.prefs.speed;
    let mut intensity = studio.prefs.intensity;
    let mut changed = None;

    ui.add_space(OPTIONS_GAP);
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

    ui.add_space(OPTIONS_GAP);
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
/// Flatter than this the curve no longer reads as one.
pub const MIN_HORIZON: f32 = 28.0;

/// The daylight curve as a thin horizon along the bottom of `rect` (the
/// window), `height` points tall, with a marker at the current time.
pub fn horizon(ui: &Ui, look: &Look, rect: Rect, height: f32, now_minute: f32) {
    let p = look.p;
    let band = Rect::from_min_max(
        pos2(rect.left(), rect.bottom() - height),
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
