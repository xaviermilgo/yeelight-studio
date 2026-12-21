//! The numeral, the colour line beneath it, the two ribbons and the hex
//! field.

use std::time::Instant;

use eframe::egui::{
    self, pos2, vec2, Align2, Color32, CursorIcon, Id, Mesh, Pos2, Rect, Sense, Stroke, Ui,
    WidgetInfo, WidgetType,
};
use yeelight_core::{ColorMode, Rgb, CT_MAX, CT_MIN};

use super::controls::{self, Look};
use crate::app::{Studio, SCROLL_SETTLE};
use crate::theme;

/// Figtree's digits rise from the baseline to 0.712 em; the baseline sits
/// 0.95 em below the top of a line.
const DIGIT_TOP: f32 = 0.95 - 0.712;
pub const DIGIT_HEIGHT: f32 = 0.712;

pub fn numeral_id() -> Id {
    Id::new("brightness-numeral")
}
pub fn warmth_id() -> Id {
    Id::new("warmth-ribbon")
}
pub fn hue_id() -> Id {
    Id::new("hue-ribbon")
}
pub fn hex_id() -> Id {
    Id::new("hex-field")
}

fn width_per_point(ui: &Ui, text: &str) -> f32 {
    ui.painter()
        .layout_no_wrap(text.to_owned(), theme::numeral(100.0), Color32::WHITE)
        .size()
        .x
        / 100.0
}

/// Width per point of font size of a two-digit value and its percent sign:
/// the numeral is sized for this, so it holds still while dragged through
/// the common range.
pub fn usual_width_per_point(ui: &Ui) -> f32 {
    width_per_point(ui, "88") + PCT_SHARE * 2.0
}

/// The numeral's size for `text`: `size` unless the text would not fit in
/// `width` ("100" and "Off" may come out a little smaller).
fn fitted_size(ui: &Ui, text: &str, size: f32, width: f32) -> f32 {
    let pct = if text == "Off" { 0.0 } else { PCT_SHARE * 2.0 };
    let per_point = width_per_point(ui, text) + pct;
    let fit = ((width / per_point) / 4.0).floor() * 4.0;
    size.min(fit)
}

/// The percent sign's size as a share of the numeral's.
const PCT_SHARE: f32 = 0.2;

/// Per-gesture state kept in egui memory.
#[derive(Clone, Copy, Default)]
struct Gesture {
    value: f32,
}

/// The numeral, centred in `rect` (whose height is the digits' height).
pub fn numeral(ui: &mut Ui, look: &Look, studio: &mut Studio, rect: Rect, size: f32) {
    let p = look.p;
    let on = studio.light.is_on();
    let text = if on {
        studio.light.brightness.to_string()
    } else {
        "Off".to_owned()
    };
    let full = size;
    let size = fitted_size(ui, &text, size, ui.ctx().content_rect().width() - 48.0);
    let galley = ui
        .painter()
        .layout_no_wrap(text.clone(), theme::numeral(size), p.fg);
    let digits = Rect::from_min_size(
        pos2(rect.center().x - galley.size().x / 2.0, rect.top()),
        vec2(galley.size().x, size * DIGIT_HEIGHT),
    );
    // A smaller "100" or "Off" sits on the same baseline.
    let digits = digits.translate(vec2(0.0, (full - size) * DIGIT_HEIGHT));
    ui.painter().galley(
        pos2(digits.left(), digits.top() - size * DIGIT_TOP),
        galley,
        p.fg,
    );
    if on {
        // The percent sign hangs off the top right, small and light.
        let pct_font = theme::light((size * PCT_SHARE).max(theme::TITLE));
        controls::paint_text(
            ui,
            pos2(digits.right() + size * 0.03, digits.top() - size * 0.03),
            Align2::LEFT_TOP,
            "%",
            pct_font,
            p.fg,
        );
    }

    let hit = Rect::from_center_size(
        digits.center(),
        vec2(
            rect.width().min(digits.width() + size * 0.8),
            rect.height() + 24.0,
        ),
    );
    let response = ui.interact(hit, numeral_id(), Sense::click_and_drag());
    let label = if on {
        format!("Brightness {} percent", studio.light.brightness)
    } else {
        "Light off".to_owned()
    };
    response.widget_info(|| WidgetInfo::slider(true, f64::from(studio.light.brightness), &label));
    let response = response.on_hover_cursor(CursorIcon::ResizeVertical);

    let gesture_id = numeral_id().with("gesture");
    if response.drag_started() {
        studio.dragging.brightness = true;
        ui.data_mut(|d| {
            d.insert_temp(
                gesture_id,
                Gesture {
                    value: f32::from(studio.light.brightness),
                },
            )
        });
    }
    if response.dragged() {
        let span = (ui.ctx().content_rect().height() * 0.55).max(240.0);
        let dy = response.drag_delta().y;
        if dy != 0.0 {
            let mut g: Gesture = ui.data(|d| d.get_temp(gesture_id)).unwrap_or_default();
            g.value = (g.value - dy * 100.0 / span).clamp(1.0, 100.0);
            ui.data_mut(|d| d.insert_temp(gesture_id, g));
            studio.set_brightness(g.value.round() as u8, false);
        }
    }
    if response.drag_stopped() {
        studio.dragging.brightness = false;
        let pct = studio.light.brightness;
        studio.set_brightness(pct, true);
    } else if response.clicked() && !on {
        studio.toggle_power();
    }

    if response.hovered() {
        let scroll = ui.input(|i| i.raw_scroll_delta.y);
        if scroll != 0.0 {
            let acc_id = numeral_id().with("scroll");
            let mut acc: f32 = ui.data(|d| d.get_temp(acc_id)).unwrap_or(0.0);
            acc += scroll / 10.0;
            let steps = acc.trunc();
            ui.data_mut(|d| d.insert_temp(acc_id, acc - steps));
            if steps != 0.0 {
                let pct = (f32::from(studio.light.brightness) + steps).clamp(1.0, 100.0) as u8;
                studio.set_brightness(pct, false);
                studio.scroll_settle_at = Some(Instant::now() + SCROLL_SETTLE);
            }
        }
    }

    look.ring_if(ui, &response, digits.expand2(vec2(14.0, 10.0)), 16.0);
}

/// The plain-words line under the numeral.
pub fn description(ui: &mut Ui, look: &Look, studio: &Studio, rect: Rect) {
    let text = if studio.light.flowing && studio.flow.is_some() {
        format!(
            "Colour flow, {:.1} s per colour",
            studio.prefs.speed as f32 / 1000.0
        )
    } else {
        crate::model::describe(&studio.light)
    };
    if text.is_empty() {
        return;
    }
    controls::paint_text(
        ui,
        rect.center_top(),
        Align2::CENTER_TOP,
        &text,
        theme::body(),
        look.p.fg,
    );
}

/// Which band.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Band {
    Warmth,
    Hue,
}

impl Band {
    fn colour(self, t: f32) -> Rgb {
        match self {
            Band::Warmth => yeelight_core::kelvin_to_rgb(kelvin_at(t)),
            Band::Hue => Rgb::from_hsv((t * 359.0).round() as u16, 100),
        }
    }
}

pub fn kelvin_at(t: f32) -> u16 {
    let k = f32::from(CT_MIN) + t.clamp(0.0, 1.0) * f32::from(CT_MAX - CT_MIN);
    // Whole fifties read better and the bulb cannot show the difference.
    ((k / 50.0).round() * 50.0) as u16
}

pub fn kelvin_t(k: u16) -> f32 {
    f32::from(k.clamp(CT_MIN, CT_MAX) - CT_MIN) / f32::from(CT_MAX - CT_MIN)
}

/// Height of one ribbon row (label and band) when there is room; a short
/// window sets the two rows a little closer.
pub const RIBBON_ROW: f32 = 46.0;

/// Both ribbons and the hex field, sharing `rect`'s height.
pub fn ribbons(ui: &mut Ui, look: &Look, studio: &mut Studio, rect: Rect) {
    let white = studio.light.color_mode == ColorMode::Temperature;
    // While a flow runs neither ribbon is in charge.
    let on = studio.light.is_on() && !studio.light.flowing;

    let warm_rect = Rect::from_min_size(rect.min, vec2(rect.width(), rect.height() / 2.0));
    let t = kelvin_t(studio.light.ct);
    if let Some((t, last)) = ribbon(
        ui,
        look,
        warmth_id(),
        warm_rect,
        Band::Warmth,
        "Warmth",
        t,
        on && white,
        format!("Warmth {} kelvin", studio.light.ct),
    ) {
        studio.dragging.color = !last;
        studio.set_ct(kelvin_at(t), last);
    }

    let hue_rect = warm_rect.translate(vec2(0.0, warm_rect.height()));
    let t = f32::from(studio.last_hue) / 359.0;
    if let Some((t, last)) = ribbon(
        ui,
        look,
        hue_id(),
        hue_rect,
        Band::Hue,
        "Colour",
        t,
        on && !white,
        format!("Colour hue {} degrees", studio.last_hue),
    ) {
        studio.dragging.color = !last;
        studio.set_hue((t * 359.0).round() as u16, last);
    }

    hex_field(ui, look, studio, hue_rect);
}

/// One ribbon: label on the left above a thin gradient band with a handle.
/// Returns the new position and whether the gesture ended.
#[allow(clippy::too_many_arguments)]
fn ribbon(
    ui: &mut Ui,
    look: &Look,
    id: Id,
    rect: Rect,
    band: Band,
    label: &str,
    t: f32,
    active: bool,
    a11y: String,
) -> Option<(f32, bool)> {
    let p = look.p;
    controls::paint_text(
        ui,
        rect.left_top() + vec2(0.0, 2.0),
        Align2::LEFT_TOP,
        label,
        theme::small(),
        p.fg,
    );

    let band_rect = Rect::from_min_max(
        pos2(rect.left(), rect.top() + 28.0),
        pos2(rect.right(), rect.top() + 34.0),
    );
    let hit = band_rect.expand2(vec2(10.0, 12.0));
    let response = ui.interact(hit, id, Sense::click_and_drag());
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Slider, true, &a11y));
    let response = response.on_hover_cursor(CursorIcon::PointingHand);

    let mut out = None;
    if let Some(pos) = response.interact_pointer_pos() {
        let nt = ((pos.x - band_rect.left()) / band_rect.width()).clamp(0.0, 1.0);
        if response.drag_started() || response.dragged() {
            out = Some((nt, false));
        }
        if response.clicked() {
            out = Some((nt, true));
        }
    }
    if response.drag_stopped() {
        let nt = response
            .interact_pointer_pos()
            .map(|pos| ((pos.x - band_rect.left()) / band_rect.width()).clamp(0.0, 1.0))
            .unwrap_or(t);
        out = Some((nt, true));
    }
    let shown = out.map_or(t, |(t, _)| t);

    paint_band(ui, band_rect, band, if active { 1.0 } else { 0.4 });
    let handle = pos2(
        band_rect.left() + shown * band_rect.width(),
        band_rect.center().y,
    );
    let painter = ui.painter();
    if active {
        painter.circle_filled(handle, 10.0, p.fg);
        painter.circle_filled(handle, 7.0, rgb32(band.colour(shown)));
    } else {
        painter.circle_stroke(handle, 6.0, Stroke::new(1.5, p.faint(0.7)));
    }
    look.ring_if(ui, &response, band_rect.expand2(vec2(10.0, 6.0)), 10.0);
    out
}

fn rgb32(c: Rgb) -> Color32 {
    Color32::from_rgb(c.r, c.g, c.b)
}

fn paint_band(ui: &Ui, rect: Rect, band: Band, alpha: f32) {
    let segments = 48;
    let mut mesh = Mesh::default();
    for i in 0..=segments {
        let t = i as f32 / segments as f32;
        let x = rect.left() + t * rect.width();
        let c = rgb32(band.colour(t)).gamma_multiply(alpha);
        mesh.colored_vertex(Pos2::new(x, rect.top()), c);
        mesh.colored_vertex(Pos2::new(x, rect.bottom()), c);
    }
    for i in 0..segments as u32 {
        let a = i * 2;
        mesh.add_triangle(a, a + 1, a + 2);
        mesh.add_triangle(a + 1, a + 3, a + 2);
    }
    let painter = ui.painter();
    painter.add(egui::Shape::mesh(mesh));
    // Round the ends.
    let r = rect.height() / 2.0;
    painter.circle_filled(
        pos2(rect.left(), rect.center().y),
        r,
        rgb32(band.colour(0.0)).gamma_multiply(alpha),
    );
    painter.circle_filled(
        pos2(rect.right(), rect.center().y),
        r,
        rgb32(band.colour(1.0)).gamma_multiply(alpha),
    );
}

/// The hex field, at the right end of the colour ribbon's label row.
fn hex_field(ui: &mut Ui, look: &Look, studio: &mut Studio, row: Rect) {
    let p = look.p;
    let colour_mode = studio.light.color_mode != ColorMode::Temperature && studio.light.is_on();
    let width = 74.0;
    let field_rect = Rect::from_min_size(
        pos2(row.right() - width, row.top() - 3.0),
        vec2(width, 22.0),
    );

    let editing = studio.hex_edit.is_some();
    // At rest the field only says "Hex": the line under the numeral
    // already shows the value. It fills in once you start editing.
    let current = if colour_mode {
        studio.light.rgb.to_hex()
    } else {
        String::new()
    };
    let mut buffer = studio.hex_edit.clone().unwrap_or_default();
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(field_rect)
            .layout(egui::Layout::right_to_left(egui::Align::TOP)),
    );
    let output = controls::line_edit(
        &mut child,
        look,
        hex_id(),
        &mut buffer,
        "Hex",
        width,
        false,
        theme::small(),
    );
    let response = output.response;
    if response.gained_focus() || (response.has_focus() && !editing) {
        buffer = current;
        studio.hex_edit = Some(buffer.clone());
    } else if response.changed() {
        studio.hex_edit = Some(buffer.clone());
        studio.hex_invalid = false;
    }
    let submitted = response.lost_focus();
    if submitted {
        let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
        let typed = studio.hex_edit.take().unwrap_or_default();
        let trimmed = typed.trim();
        if !trimmed.is_empty() && (enter || trimmed != studio.light.rgb.to_hex()) {
            match Rgb::from_hex(trimmed) {
                Ok(rgb) => {
                    studio.hex_invalid = false;
                    if enter || rgb != studio.light.rgb || !colour_mode {
                        studio.set_rgb(rgb);
                    }
                }
                Err(_) => studio.hex_invalid = true,
            }
        }
    } else if response.has_focus() {
        studio.hex_edit = Some(buffer);
    }
    if studio.hex_invalid {
        // Clear of the ribbon's own label on the left.
        let room = row.width() - width - 12.0 - 60.0;
        let full = "Use six hex digits, like #FF9966";
        let text = if controls::text_width(ui, full, theme::small()) <= room {
            full
        } else {
            "Use six hex digits"
        };
        controls::paint_text(
            ui,
            pos2(row.right() - width - 12.0, row.top() + 2.0),
            Align2::RIGHT_TOP,
            text,
            theme::small(),
            p.fg,
        );
    }
}
