//! The scenes shelf: one dot per scene in its colour with its name
//! beneath, built-in moods first, then saved scenes, then a dot that saves
//! the current light.

use eframe::egui::{
    self, pos2, vec2, Color32, CursorIcon, Id, Key, Rect, Sense, Stroke, Ui, WidgetInfo, WidgetType,
};
use yeelight_core::{ColorMode, LightState, Scene, SceneColor};

use super::controls::{self, Kind, Look};
use crate::app::Studio;
use crate::theme;

pub const SLOT: egui::Vec2 = vec2(62.0, 66.0);
const DOT: f32 = 15.0;

pub fn naming_id() -> Id {
    Id::new("scene-name")
}

/// A scene's dot: its colour at its brightness, mapped the way the field
/// maps the light, so Night (4 %) reads deeper than Relax (40 %).
pub fn scene_colour(scene: &Scene) -> Color32 {
    let c = match scene.kind {
        SceneColor::Ct(k) => yeelight_core::kelvin_to_rgb(k),
        SceneColor::Rgb(rgb) => rgb,
    };
    crate::field::peak_for(c, scene.brightness).to_color32()
}

/// The light is showing exactly this scene.
fn matches(scene: &Scene, light: &LightState) -> bool {
    if !light.is_on() || light.flowing || light.brightness != scene.brightness {
        return false;
    }
    match (scene.kind, light.color_mode) {
        (SceneColor::Ct(k), ColorMode::Temperature) => k == light.ct,
        (SceneColor::Rgb(rgb), ColorMode::Rgb | ColorMode::Hsv) => rgb == light.rgb,
        _ => false,
    }
}

/// How far the clipped edges fade into the field.
const FADE: f32 = 36.0;

pub fn shelf(ui: &mut Ui, look: &Look, studio: &mut Studio, rect: Rect) {
    if studio.naming.is_some() {
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect));
        naming_row(&mut child, look, studio);
        return;
    }
    // The save slot is pinned at the right end; the dots scroll beside it.
    let add_rect = Rect::from_min_size(
        pos2(rect.right() - ADD_SLOT_WIDTH, rect.top()),
        vec2(ADD_SLOT_WIDTH, SLOT.y),
    );
    let dots_rect = Rect::from_min_max(rect.min, pos2(add_rect.left(), rect.bottom()));
    let mut add_ui = ui.new_child(egui::UiBuilder::new().max_rect(add_rect));
    add_slot(&mut add_ui, look, studio);

    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(dots_rect));
    let output = egui::ScrollArea::horizontal()
        .id_salt("shelf")
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
        .show(&mut child, |ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.horizontal(|ui| {
                let moods = yeelight_core::moods();
                let mood_count = moods.len();
                for (i, scene) in moods.iter().enumerate() {
                    slot(ui, look, studio, scene, i, None);
                }
                let saved = studio.prefs.scenes.clone();
                let removed_at = studio.removed.as_ref().map(|(i, _, _)| *i);
                for (i, scene) in saved.iter().enumerate() {
                    if removed_at == Some(i) {
                        undo_slot(ui, look, studio);
                    }
                    slot(ui, look, studio, scene, mood_count + i, Some(i));
                }
                if removed_at.is_some_and(|i| i >= saved.len()) {
                    undo_slot(ui, look, studio);
                }
            });
        });

    // Fade whichever edge has more dots beyond it, instead of a scroll bar.
    let offset = output.state.offset.x;
    let hidden = output.content_size.x - output.inner_rect.width();
    let view = output.inner_rect;
    if offset > 1.0 {
        fade(ui, look, view, true);
    }
    if hidden - offset > 1.0 {
        fade(ui, look, view, false);
    }
}

/// A band at one edge of `view` that goes from clear to the field's own
/// colour, so dots slide out of sight rather than being cut.
fn fade(ui: &Ui, look: &Look, view: Rect, left: bool) {
    let band = if left {
        Rect::from_min_max(view.min, pos2(view.left() + FADE, view.bottom()))
    } else {
        Rect::from_min_max(pos2(view.right() - FADE, view.top()), view.max)
    };
    let mut mesh = egui::Mesh::default();
    let steps = 6;
    for j in 0..=steps {
        let y = band.top() + band.height() * j as f32 / steps as f32;
        for (x, opaque) in [(band.left(), left), (band.right(), !left)] {
            let field = look.field_at(pos2(x, y));
            let colour = if opaque {
                field
            } else {
                field.gamma_multiply(0.0)
            };
            mesh.colored_vertex(pos2(x, y), colour);
        }
    }
    for j in 0..steps as u32 {
        let a = j * 2;
        mesh.add_triangle(a, a + 1, a + 2);
        mesh.add_triangle(a + 1, a + 3, a + 2);
    }
    ui.painter().add(egui::Shape::mesh(mesh));
}

fn name_below(ui: &Ui, rect: Rect, name: &str, color: Color32) {
    let mut job = egui::text::LayoutJob::simple_singleline(name.to_owned(), theme::small(), color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(rect.width() - 6.0);
    let galley = ui.painter().layout_job(job);
    let pos = pos2(
        rect.center().x - galley.size().x / 2.0,
        rect.top() + 2.0 * DOT + 10.0,
    );
    ui.painter().galley(pos, galley, color);
}

fn slot(
    ui: &mut Ui,
    look: &Look,
    studio: &mut Studio,
    scene: &Scene,
    position: usize,
    saved_index: Option<usize>,
) {
    let p = look.p;
    let (rect, _) = ui.allocate_exact_size(SLOT, Sense::hover());
    let id = Id::new(("scene", position, &scene.name));
    let response = ui.interact(rect, id, Sense::click());
    let label = if position < 9 {
        format!(
            "Scene {}, {} (key {})",
            scene.name,
            scene.brightness,
            position + 1
        )
    } else {
        format!("Scene {}", scene.name)
    };
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, &label));
    let response = response.on_hover_cursor(CursorIcon::PointingHand);

    let centre = pos2(rect.center().x, rect.top() + DOT + 2.0);
    let painter = ui.painter();
    let grow = if response.hovered() { 1.5 } else { 0.0 };
    painter.circle_filled(centre, DOT + grow, scene_colour(scene));
    // A thin ring in the contrast tone keeps a dot apart from a field of
    // the same colour.
    painter.circle_stroke(centre, DOT + grow, Stroke::new(1.0, p.fg));
    if matches(scene, &studio.light) {
        painter.circle_stroke(centre, DOT + 5.0, Stroke::new(1.5, p.fg));
    }
    name_below(ui, rect, &scene.name, p.fg);

    if look.keyboard && response.has_focus() {
        look.ring(
            ui,
            Rect::from_center_size(centre, egui::Vec2::splat(2.0 * DOT + 6.0)),
            DOT + 3.0,
        );
    }

    let mut remove = false;
    if let Some(index) = saved_index {
        let show = response.contains_pointer() || response.has_focus();
        let x_centre = centre + vec2(DOT * 0.8, -DOT * 0.8);
        let x_rect = Rect::from_center_size(x_centre, egui::Vec2::splat(18.0));
        if show {
            let x_resp = ui.interact(x_rect, id.with("remove"), Sense::click());
            x_resp.widget_info(|| {
                WidgetInfo::labeled(WidgetType::Button, true, format!("Remove {}", scene.name))
            });
            let painter = ui.painter();
            painter.circle_filled(x_centre, 8.0, p.fg);
            let d = 3.0;
            let s = Stroke::new(1.5, p.on_fg());
            painter.line_segment([x_centre + vec2(-d, -d), x_centre + vec2(d, d)], s);
            painter.line_segment([x_centre + vec2(-d, d), x_centre + vec2(d, -d)], s);
            if x_resp.clicked() {
                remove = true;
            }
            x_resp.on_hover_text("Remove scene");
        }
        if response.has_focus() && ui.input(|i| i.key_pressed(Key::Delete)) {
            remove = true;
        }
        if remove {
            studio.remove_scene(index);
            return;
        }
    }
    if response.clicked() {
        studio.apply_scene(scene);
    }
}

fn undo_slot(ui: &mut Ui, look: &Look, studio: &mut Studio) {
    let p = look.p;
    let (rect, _) = ui.allocate_exact_size(SLOT, Sense::hover());
    let centre = pos2(rect.center().x, rect.top() + DOT + 2.0);
    ui.painter()
        .circle_stroke(centre, DOT, Stroke::new(1.0, p.faint(0.5)));
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(Rect::from_min_size(
                pos2(rect.left(), rect.top() + 2.0 * DOT + 4.0),
                vec2(rect.width(), 24.0),
            ))
            .layout(egui::Layout::top_down(egui::Align::Center)),
    );
    if controls::button(&mut child, look, "Undo", Kind::Quiet, true).clicked() {
        studio.undo_remove();
    }
}

/// The save slot is wider so its label reads in full.
pub const ADD_SLOT_WIDTH: f32 = 84.0;

fn add_slot(ui: &mut Ui, look: &Look, studio: &mut Studio) {
    let p = look.p;
    let (rect, _) = ui.allocate_exact_size(vec2(ADD_SLOT_WIDTH, SLOT.y), Sense::hover());
    let response = ui.interact(rect, Id::new("save-scene-dot"), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, "Save scene"));
    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    let centre = pos2(rect.center().x, rect.top() + DOT + 2.0);
    let painter = ui.painter();
    let width = if response.hovered() { 2.0 } else { 1.5 };
    painter.circle_stroke(centre, DOT, Stroke::new(width, p.fg));
    let d = 6.0;
    let s = Stroke::new(1.5, p.fg);
    painter.line_segment([centre - vec2(d, 0.0), centre + vec2(d, 0.0)], s);
    painter.line_segment([centre - vec2(0.0, d), centre + vec2(0.0, d)], s);
    name_below(ui, rect, "Save scene", p.fg);
    if look.keyboard && response.has_focus() {
        look.ring(
            ui,
            Rect::from_center_size(centre, egui::Vec2::splat(2.0 * DOT + 6.0)),
            DOT + 3.0,
        );
    }
    if response.clicked() && studio.connected() {
        studio.naming = Some(String::new());
        ui.memory_mut(|m| m.request_focus(naming_id()));
    }
}

/// Inline naming: a dot of the current light, the name, and two buttons.
fn naming_row(ui: &mut Ui, look: &Look, studio: &mut Studio) {
    let p = look.p;
    let preview = yeelight_core::state_color(&studio.light);
    let preview = Color32::from_rgb(preview.r, preview.g, preview.b);
    let mut save = false;
    let mut cancel = false;
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 14.0;
        let (dot_rect, _) =
            ui.allocate_exact_size(egui::Vec2::splat(2.0 * DOT + 4.0), Sense::hover());
        ui.painter().circle_filled(dot_rect.center(), DOT, preview);
        ui.painter()
            .circle_stroke(dot_rect.center(), DOT, Stroke::new(1.0, p.faint(0.35)));
        let mut name = studio.naming.clone().unwrap_or_default();
        let width = (ui.available_width() - 190.0).clamp(110.0, 220.0);
        let output = controls::line_edit(
            ui,
            look,
            naming_id(),
            &mut name,
            "Name this scene",
            width,
            false,
            theme::body(),
        );
        if output.response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
            save = true;
        }
        if ui.input(|i| i.key_pressed(Key::Escape)) {
            cancel = true;
        }
        studio.naming = Some(name.chars().take(yeelight_core::SCENE_NAME_MAX).collect());
        let ready = !name.trim().is_empty();
        if controls::button(ui, look, "Save scene", Kind::Primary, ready).clicked() {
            save = true;
        }
        if controls::button(ui, look, "Cancel", Kind::Quiet, true).clicked() {
            cancel = true;
        }
    });
    ui.add_space(6.0);
    controls::text(
        ui,
        "Saves the light as it is now: colour and brightness.",
        theme::small(),
        p.muted,
    );
    if save {
        let name = studio.naming.clone().unwrap_or_default();
        if studio.save_scene(&name) {
            studio.naming = None;
        } else {
            ui.memory_mut(|m| m.request_focus(naming_id()));
        }
    } else if cancel {
        studio.naming = None;
    }
}
