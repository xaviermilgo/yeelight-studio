//! The top edge (room name, connection word, power) and the connection
//! details that the connection word opens.

use std::f32::consts::TAU;
use std::time::Instant;

use eframe::egui::{
    self, pos2, vec2, CursorIcon, Id, Key, Rect, Sense, Shape, Stroke, Ui, WidgetInfo, WidgetType,
};

use yeelight_core::BulbInfo;

use super::controls::{self, Kind, Look};
use crate::app::{Conn, Studio};
use crate::setup::Stage;
use crate::theme;

pub const HEIGHT: f32 = 36.0;

pub fn room_id() -> Id {
    Id::new("room-name")
}
pub fn power_id() -> Id {
    Id::new("power")
}

/// The top edge across `rect`.
pub fn top_edge(ui: &mut Ui, look: &Look, studio: &mut Studio, rect: Rect) {
    let p = look.p;

    // Power, at the far right, whenever there is a light to switch.
    let power_rect = Rect::from_center_size(
        pos2(rect.right() - 17.0, rect.center().y),
        egui::Vec2::splat(34.0),
    );
    let mut right = rect.right();
    if studio.connected() {
        power_button(ui, look, studio, power_rect);
        right = power_rect.left() - 14.0;
    }

    // The connection word.
    let (word, clickable) = match &studio.conn {
        Conn::Connected(_) => ("Connected", true),
        Conn::Setup(Stage::Searching) => ("Looking for the light", false),
        Conn::Setup(Stage::Provisioning | Stage::Connecting) => ("Setting up", false),
        Conn::Setup(_) => ("Not connected", false),
    };
    let galley = ui
        .painter()
        .layout_no_wrap(word.to_owned(), theme::small(), p.fg);
    let word_rect = Rect::from_min_size(
        pos2(
            right - galley.size().x,
            rect.center().y - galley.size().y / 2.0,
        ),
        galley.size(),
    );
    let word_left = word_rect.left();
    if clickable {
        let response = ui.interact(
            word_rect.expand(6.0),
            Id::new("connection-word"),
            Sense::click(),
        );
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, word));
        let response = response.on_hover_cursor(CursorIcon::PointingHand);
        if response.hovered() || response.has_focus() {
            ui.painter().line_segment(
                [
                    pos2(word_rect.left(), word_rect.bottom() + 1.0),
                    pos2(word_rect.right(), word_rect.bottom() + 1.0),
                ],
                Stroke::new(1.0, p.fg),
            );
        }
        look.ring_if(ui, &response, word_rect.expand(2.0), 6.0);
        if response.clicked() {
            studio.details_open = !studio.details_open;
        }
    }
    ui.painter().galley(word_rect.min, galley, p.fg);

    // The room name, editable in place.
    let name_rect = Rect::from_min_max(
        pos2(rect.left(), rect.top()),
        pos2((word_left - 16.0).max(rect.left() + 80.0), rect.bottom()),
    );
    room_name(ui, look, studio, name_rect);
}

fn room_name(ui: &mut Ui, look: &Look, studio: &mut Studio, rect: Rect) {
    let p = look.p;
    if let Some(mut buffer) = studio.room_edit.take() {
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rect)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        let output = controls::line_edit(
            &mut child,
            look,
            room_id(),
            &mut buffer,
            "Name this room",
            rect.width().min(260.0),
            false,
            theme::body(),
        );
        let escape = ui.input(|i| i.key_pressed(Key::Escape));
        if escape {
            return;
        }
        if output.response.lost_focus() {
            studio.set_room(&buffer);
            return;
        }
        if !output.response.has_focus() {
            output.response.request_focus();
        }
        studio.room_edit = Some(buffer);
        return;
    }

    let mut job =
        egui::text::LayoutJob::simple_singleline(studio.prefs.room.clone(), theme::body(), p.fg);
    job.wrap = egui::text::TextWrapping::truncate_at_width(rect.width());
    let galley = ui.painter().layout_job(job);
    let text_rect = Rect::from_min_size(
        pos2(rect.left(), rect.center().y - galley.size().y / 2.0),
        vec2(galley.size().x.min(rect.width()), galley.size().y),
    );
    let response = ui.interact(
        text_rect.expand(4.0),
        room_id().with("label"),
        Sense::click(),
    );
    let room = studio.prefs.room.clone();
    response.widget_info(|| {
        WidgetInfo::labeled(
            WidgetType::Button,
            true,
            format!("Room name, {room}. Rename"),
        )
    });
    let response = response
        .on_hover_cursor(CursorIcon::Text)
        .on_hover_text("Rename");
    ui.painter()
        .with_clip_rect(rect)
        .galley(text_rect.min, galley, p.fg);
    if response.hovered() {
        ui.painter().line_segment(
            [
                pos2(text_rect.left(), text_rect.bottom() + 1.0),
                pos2(text_rect.right(), text_rect.bottom() + 1.0),
            ],
            Stroke::new(1.0, p.faint(0.6)),
        );
    }
    look.ring_if(ui, &response, text_rect.expand(2.0), 6.0);
    if response.clicked() {
        studio.room_edit = Some(studio.prefs.room.clone());
        ui.memory_mut(|m| m.request_focus(room_id()));
    }
}

fn power_button(ui: &mut Ui, look: &Look, studio: &mut Studio, rect: Rect) {
    let p = look.p;
    let on = studio.light.is_on();
    let response = ui.interact(rect, power_id(), Sense::click());
    response.widget_info(|| {
        WidgetInfo::selected(
            WidgetType::Checkbox,
            true,
            on,
            if on {
                "Turn the light off"
            } else {
                "Turn the light on"
            },
        )
    });
    let response = response
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(if on {
            "Turn off (Space)"
        } else {
            "Turn on (Space)"
        });
    let painter = ui.painter();
    let c = rect.center();
    let r = rect.width() / 2.0;
    let glyph = if on {
        painter.circle_filled(c, r, p.fg);
        p.on_fg()
    } else {
        painter.circle_stroke(c, r - 0.75, Stroke::new(1.5, p.fg));
        p.fg
    };
    // The power symbol: an open ring with a bar through the gap.
    let ring = r * 0.42;
    let gap = 0.16 * TAU;
    let points: Vec<_> = (0..=40)
        .map(|i| {
            let a = -TAU / 4.0 + gap / 2.0 + (TAU - gap) * i as f32 / 40.0;
            c + vec2(a.cos(), a.sin()) * ring
        })
        .collect();
    let stroke = Stroke::new(1.8, glyph);
    painter.add(Shape::line(points, stroke));
    painter.line_segment(
        [c - vec2(0.0, ring * 1.25), c - vec2(0.0, ring * 0.15)],
        stroke,
    );
    look.ring_if(ui, &response, rect, r + 2.0);
    if response.clicked() {
        studio.toggle_power();
    }
}

/// Connection details: the light, its address, the log.
pub fn details(ui: &mut Ui, look: &Look, studio: &mut Studio, rect: Rect) {
    let Conn::Connected(info) = studio.conn.clone() else {
        return;
    };
    // The close button holds its place at the bottom; in a short window
    // everything above it scrolls as one, otherwise only the log does.
    const CLOSE: f32 = 32.0;
    let short = rect.height() < 340.0;
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    let ui = &mut child;
    ui.spacing_mut().item_spacing.y = 4.0;
    if short {
        let output = egui::ScrollArea::vertical()
            .id_salt("details")
            .auto_shrink([false, false])
            .max_height(rect.height() - CLOSE - 10.0)
            .show(ui, |ui| {
                about(ui, look, studio, &info);
                super::setup::log_lines(ui, look, studio, 60);
            });
        controls::fade_scrolled(ui, look, &output);
        ui.add_space(6.0);
    } else {
        about(ui, look, studio, &info);
        let log_height = rect.bottom() - ui.cursor().top() - 60.0;
        egui::ScrollArea::vertical()
            .id_salt("details-log")
            .max_height(log_height)
            .stick_to_bottom(true)
            .show(ui, |ui| {
                ui.set_width(rect.width());
                super::setup::log_lines(ui, look, studio, 60);
            });
        ui.add_space(14.0);
    }
    if controls::button(ui, look, "Close details", Kind::Quiet, true).clicked() {
        studio.details_open = false;
    }
    if ui.input(|i| i.key_pressed(Key::Escape)) {
        studio.details_open = false;
    }
}

/// The light, its address, when it was last heard, and the log's heading.
fn about(ui: &mut Ui, look: &Look, studio: &Studio, info: &BulbInfo) {
    let p = look.p;
    controls::para(ui, &info.name, theme::title(), p.fg);
    ui.add_space(4.0);
    let model = if info.model.is_empty() {
        String::new()
    } else {
        format!(", model {}", info.model)
    };
    controls::para(
        ui,
        &format!("Connected at {}{model}.", info.ip),
        theme::body(),
        p.fg,
    );
    let heard = match studio.last_heard {
        Some(at) => {
            let s = Instant::now().saturating_duration_since(at).as_secs();
            if s < 3 {
                "Last heard from just now.".to_owned()
            } else {
                format!("Last heard from {s} seconds ago.")
            }
        }
        None => "Not heard from yet.".to_owned(),
    };
    controls::para(ui, &heard, theme::body(), p.muted);
    ui.add_space(20.0);
    controls::text(ui, "What happened so far", theme::body(), p.fg);
    ui.add_space(4.0);
}
