//! Drawing the window: the field, and the controls laid out on it by hand.
//!
//! Portrait first (about 440 x 700), holding from roughly 380 x 600 up to a
//! maximised window: the numeral grows with the window height while the
//! content column stays at most [`COLUMN_MAX`] wide and centred.

pub mod controls;
pub mod light;
pub mod rhythm;
pub mod setup;
pub mod shelf;
pub mod top;

use eframe::egui::{pos2, vec2, Context, Event, Id, Key, RawInput, Rect, Ui};
use yeelight_core::chrono::Timelike;

use crate::app::Studio;
use crate::field::{self, FieldFrame};
use controls::Look;

/// Widest the content column gets.
pub const COLUMN_MAX: f32 = 460.0;

/// Everything below the top edge, for one frame.
pub fn draw(ui: &mut Ui, look: &Look, studio: &mut Studio, frame: &FieldFrame, minute: f32) {
    let screen = ui.ctx().content_rect();
    field::paint(ui.painter(), screen, frame);

    let margin = (screen.width() * 0.05).clamp(18.0, 30.0);
    let top_rect = Rect::from_min_max(
        pos2(screen.left() + margin, screen.top() + margin * 0.75),
        pos2(
            screen.right() - margin,
            screen.top() + margin * 0.75 + top::HEIGHT,
        ),
    );
    top::top_edge(ui, look, studio, top_rect);

    let col_w = (screen.width() - 2.0 * margin).min(COLUMN_MAX);
    let col_left = screen.center().x - col_w / 2.0;
    let column = |top: f32, bottom: f32| {
        Rect::from_min_max(pos2(col_left, top), pos2(col_left + col_w, bottom.max(top)))
    };

    if !studio.connected() {
        let rect = column(
            top_rect.bottom() + setup::TOP_GAP,
            screen.bottom() - margin * 0.5,
        );
        setup::setup(ui, look, studio, rect);
        return;
    }
    if studio.details_open {
        let rect = column(top_rect.bottom() + 24.0, screen.bottom() - margin);
        top::details(ui, look, studio, rect);
        return;
    }

    let daylight = studio.rhythm.daylight();
    let horizon = if daylight { rhythm::HORIZON } else { 0.0 };
    let shelf_h = shelf::SLOT.y + 14.0;
    let shelf_top = screen.bottom() - margin * 0.6 - horizon - shelf_h;
    let shelf_rect = column(shelf_top, shelf_top + shelf_h);
    // The shelf may use the full window width when the window is wide, so
    // more scenes show before it scrolls.
    let shelf_rect = shelf_rect
        .with_min_x(shelf_rect.left().min(screen.left() + margin))
        .with_max_x(shelf_rect.right().max(screen.right() - margin));
    let shelf_rect = if studio.naming.is_some() {
        column(shelf_top, shelf_top + shelf_h)
    } else {
        centred_row(shelf_rect, studio)
    };

    // Everything down to the toggles is laid out the same in every state,
    // so the numeral never moves at a given window size. The space below
    // the toggles is kept free for the tallest thing that can appear
    // there: the flow options, or the horizon pushing the shelf up.
    let middle_top = top_rect.bottom() + 8.0;
    let shelf_floor = screen.bottom() - margin * 0.6 - shelf_h;
    let middle_bottom = shelf_floor - 14.0 - rhythm::EXTENSION;
    let middle_h = middle_bottom - middle_top;

    const DESC: f32 = 26.0;
    const GAP_A: f32 = 22.0;
    const GAP_B: f32 = 16.0;
    let ribbons_h = light::RIBBON_ROW * 2.0;
    let rhythm_h = rhythm::height(studio);
    let fixed = DESC + GAP_A + ribbons_h + GAP_B + rhythm::TOGGLES;
    let want = screen.height() / 3.0;
    let digits_h = want.min(middle_h - fixed - 12.0).max(56.0);
    // Never wider than the window: "100" plus its percent sign must fit.
    let per_point = light::usual_width_per_point(ui);
    let by_width = (screen.width() - 2.0 * margin) / per_point;
    let size = (digits_h / light::DIGIT_HEIGHT).min(by_width);
    // Quantise so resizing doesn't fill the font atlas with every size.
    let size = (size / 4.0).floor() * 4.0;
    let digits_h = size * light::DIGIT_HEIGHT;
    let block = digits_h + fixed;
    // A little above the middle of the space.
    let start = middle_top + ((middle_h - block) * 0.42).max(4.0);

    let numeral_rect = column(start, start + digits_h);
    light::numeral(ui, look, studio, numeral_rect, size);
    let desc_rect = column(
        numeral_rect.bottom() + 14.0,
        numeral_rect.bottom() + DESC + 14.0,
    );
    light::description(ui, look, studio, desc_rect);
    let ribbons_rect = column(
        desc_rect.bottom() + GAP_A - 14.0,
        desc_rect.bottom() + GAP_A - 14.0 + ribbons_h,
    );
    light::ribbons(ui, look, studio, ribbons_rect);
    let rhythm_rect = column(
        ribbons_rect.bottom() + GAP_B,
        ribbons_rect.bottom() + GAP_B + rhythm_h,
    );
    rhythm::rhythm(ui, look, studio, rhythm_rect);

    shelf::shelf(ui, look, studio, shelf_rect);
    if daylight {
        rhythm::horizon(ui, look, screen, minute);
    }
}

/// Centre the shelf's dots when they don't fill the row.
fn centred_row(rect: Rect, studio: &Studio) -> Rect {
    let count = yeelight_core::MOOD_NAMES.len()
        + studio.prefs.scenes.len()
        + usize::from(studio.removed.is_some())
        + 1;
    let natural = (count - 1) as f32 * shelf::SLOT.x + shelf::ADD_SLOT_WIDTH;
    if natural >= rect.width() {
        return rect;
    }
    Rect::from_center_size(rect.center(), vec2(natural, rect.height()))
}

/// The current minute of the day, for the horizon marker.
pub fn minute_of_day(time: yeelight_core::chrono::NaiveTime) -> f32 {
    time.hour() as f32 * 60.0 + time.minute() as f32 + time.second() as f32 / 60.0
}

/// Focus rings show from the first Tab press until the next click.
pub fn note_navigation(raw: &RawInput, keyboard_nav: &mut bool) {
    for e in &raw.events {
        match e {
            Event::Key {
                key: Key::Tab,
                pressed: true,
                ..
            } => *keyboard_nav = true,
            Event::PointerButton { pressed: true, .. } => *keyboard_nav = false,
            _ => {}
        }
    }
}

/// A keyboard shortcut, taken out of egui's input before widgets see it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shortcut {
    Power,
    Brightness(i16),
    Warmth(i16),
    Hue(i16),
    Scene(usize),
}

/// Take the window's shortcuts out of `raw`: Space (power), Up/Down
/// (brightness), Left/Right (warmth, or hue while the hue ribbon has
/// focus), 1-9 (scenes). Nothing is taken while a text field has focus;
/// Space is left to a focused button; Left/Right are left to a focused
/// slider.
pub fn take_shortcuts(ctx: &Context, raw: &mut RawInput) -> Vec<Shortcut> {
    if ctx.wants_keyboard_input() {
        return Vec::new();
    }
    let focused = ctx.memory(|m| m.focused());
    let ours = [light::numeral_id(), light::warmth_id(), light::hue_id()];
    let space_ok = focused.is_none_or(|id| ours.contains(&id));
    let slider =
        focused.is_some_and(|id| id == Id::new("flow-speed") || id == Id::new("flow-intensity"));
    let hue = focused == Some(light::hue_id());

    let mut out = Vec::new();
    let mut took_space = false;
    let mut took_digit = None;
    raw.events.retain(|e| {
        let Event::Key {
            key,
            pressed,
            modifiers,
            ..
        } = e
        else {
            return true;
        };
        let fine = modifiers.shift;
        let plain = !modifiers.ctrl && !modifiers.alt && !modifiers.command;
        let action = match key {
            Key::Space if space_ok && plain => {
                took_space = true;
                Some(Shortcut::Power)
            }
            Key::ArrowUp if plain => Some(Shortcut::Brightness(if fine { 1 } else { 5 })),
            Key::ArrowDown if plain => Some(Shortcut::Brightness(if fine { -1 } else { -5 })),
            Key::ArrowLeft | Key::ArrowRight if plain && !slider => {
                let sign = if *key == Key::ArrowLeft { -1 } else { 1 };
                Some(if hue {
                    Shortcut::Hue(sign * if fine { 1 } else { 6 })
                } else {
                    Shortcut::Warmth(sign * if fine { 50 } else { 200 })
                })
            }
            k if plain && !modifiers.shift => digit(*k).map(|n| {
                took_digit = Some(n);
                Shortcut::Scene(n - 1)
            }),
            _ => None,
        };
        match action {
            Some(action) => {
                if *pressed {
                    out.push(action);
                }
                false
            }
            None => true,
        }
    });
    if took_space || took_digit.is_some() {
        raw.events.retain(|e| match e {
            Event::Text(t) => {
                let space = took_space && t == " ";
                let digit = took_digit.is_some_and(|n| *t == n.to_string());
                !(space || digit)
            }
            _ => true,
        });
    }
    out
}

fn digit(key: Key) -> Option<usize> {
    Some(match key {
        Key::Num1 => 1,
        Key::Num2 => 2,
        Key::Num3 => 3,
        Key::Num4 => 4,
        Key::Num5 => 5,
        Key::Num6 => 6,
        Key::Num7 => 7,
        Key::Num8 => 8,
        Key::Num9 => 9,
        _ => return None,
    })
}

/// Carry out a shortcut.
pub fn apply_shortcut(studio: &mut Studio, shortcut: Shortcut) {
    match shortcut {
        Shortcut::Power => studio.toggle_power(),
        Shortcut::Brightness(d) => {
            let pct = if studio.light.is_on() {
                (i16::from(studio.light.brightness) + d).clamp(1, 100) as u8
            } else {
                studio.light.brightness
            };
            studio.set_brightness(pct, true);
        }
        Shortcut::Warmth(d) => {
            let k = (i32::from(studio.light.ct) + i32::from(d)).clamp(1700, 6500) as u16;
            studio.set_ct(k, true);
        }
        Shortcut::Hue(d) => {
            let h = (i32::from(studio.last_hue) + i32::from(d)).rem_euclid(360) as u16;
            studio.set_hue(h, true);
        }
        Shortcut::Scene(n) => studio.apply_nth_scene(n),
    }
}
