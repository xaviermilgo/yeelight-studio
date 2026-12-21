//! Drawing the window: the field, and the controls laid out on it by hand.
//!
//! Portrait first (about 400 x 620), holding from 300 x 360 up to a
//! maximised window: the numeral grows with the window height while the
//! content column stays at most [`COLUMN_MAX`] wide and centred. See
//! [`Plan`] for what gives way when the window is short.

pub mod controls;
pub mod light;
pub mod rhythm;
pub mod setup;
pub mod shelf;
pub mod top;

use eframe::egui::{self, pos2, vec2, Context, Event, Id, Key, RawInput, Rect, Ui, UiBuilder};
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
            top_rect.bottom() + setup::top_gap(screen.height()),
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

    // "88" and its percent sign must fit across the window.
    let widest = (screen.width() - 2.0 * margin) / light::usual_width_per_point(ui);
    let plan = Plan::new(screen, top_rect.bottom(), margin, widest);

    let numeral_rect = column(plan.numeral, plan.numeral + plan.size * light::DIGIT_HEIGHT);
    light::numeral(ui, look, studio, numeral_rect, plan.size);
    light::description(
        ui,
        look,
        studio,
        column(plan.description, plan.description + DESC),
    );
    let ribbons_rect = column(plan.ribbons, plan.ribbons + 2.0 * plan.ribbon_row);
    light::ribbons(ui, look, studio, ribbons_rect);

    let daylight = studio.rhythm.daylight();
    let rhythm_h = rhythm::height(ui, studio, col_w);
    let shelf_h = shelf::height(studio, col_w);
    let shelf_at = |top: f32, studio: &Studio| {
        if studio.naming.is_some() {
            return column(top, top + shelf_h);
        }
        // The dots may use the full window width when the window is wide,
        // so more scenes show before they scroll.
        let row = Rect::from_min_max(
            pos2(screen.left() + margin, top),
            pos2(screen.right() - margin, top + shelf_h),
        );
        centred_row(row, studio)
    };
    let view = |top: f32, bottom: f32| {
        Rect::from_min_max(pos2(screen.left(), top), pos2(screen.right(), bottom))
    };

    match plan.lower {
        Lower::Apart { rhythm, shelf } => {
            let horizon = if daylight { rhythm::HORIZON } else { 0.0 };
            let shelf_rect = shelf_at(shelf - horizon, studio);
            let view = view(rhythm, shelf_rect.top() - 4.0);
            section(ui, look, view, rhythm_h, |ui, top| {
                rhythm::rhythm(ui, look, studio, column(top, top + rhythm_h));
            });
            shelf::shelf(ui, look, studio, shelf_rect);
            if daylight {
                rhythm::horizon(ui, look, screen, rhythm::HORIZON, minute);
            }
        }
        Lower::Together {
            top,
            bottom,
            horizon,
        } => {
            let horizon = horizon.filter(|_| daylight);
            let view = view(top, bottom - horizon.unwrap_or(0.0));
            let content = shelf_h + rhythm_h;
            section(ui, look, view, content, |ui, top| {
                shelf::shelf(ui, look, studio, shelf_at(top, studio));
                let top = top + shelf_h;
                rhythm::rhythm(ui, look, studio, column(top, top + rhythm_h));
            });
            if let Some(height) = horizon {
                rhythm::horizon(ui, look, screen, height, minute);
            }
        }
    }
}

/// Height of the line under the numeral.
const DESC: f32 = 20.0;
/// What the lower section of a short window always has room for: the shelf,
/// the toggles and a note of two lines, or the toggles and the flow options.
const LOWER_MIN: f32 = {
    let idle = shelf::SLOT.y + rhythm::NOTE_TWO_LINES;
    let flow = rhythm::OPTIONS;
    rhythm::TOGGLES + if idle > flow { idle } else { flow }
};

/// Where the parts below the ribbons go.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Lower {
    /// Room for everything: the toggles and their options under the
    /// ribbons, the shelf along the bottom edge (tops of each).
    Apart { rhythm: f32, shelf: f32 },
    /// A short window: the shelf, then the toggles, then their options in
    /// one section that scrolls when it has to. The daylight horizon shrinks
    /// with the window and finally goes.
    Together {
        top: f32,
        bottom: f32,
        horizon: Option<f32>,
    },
}

/// The vertical layout for one window size. It depends on nothing else, so
/// the numeral and ribbons never move when something opens below them.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Plan {
    /// The numeral's font size.
    size: f32,
    /// Tops of the numeral, the line under it, and the ribbons.
    numeral: f32,
    description: f32,
    ribbons: f32,
    ribbon_row: f32,
    lower: Lower,
}

impl Plan {
    /// Below this digit height the roomy layout gives way to the short one.
    const MIN_ROOMY_DIGITS: f32 = 100.0;

    /// `top` is where the top edge ends; `widest` the largest numeral that
    /// fits across the window.
    fn new(screen: Rect, top: f32, margin: f32, widest: f32) -> Self {
        // Quantised so resizing doesn't fill the font atlas with every size.
        let size_for = |digits: f32| {
            let size = (digits / light::DIGIT_HEIGHT).min(widest);
            (size / 4.0).floor() * 4.0
        };
        let height = screen.height();

        // The space below the toggles is kept free for the tallest thing
        // that can appear there: the flow options, or the horizon pushing
        // the shelf up.
        let middle_top = top + 8.0;
        let shelf = screen.bottom() - margin * 0.6 - shelf::SLOT.y - 14.0;
        let middle_h = shelf - 14.0 - rhythm::EXTENSION - middle_top;
        let under = 14.0 + DESC + 14.0;
        let row = light::RIBBON_ROW;
        let fixed = under + 2.0 * row + 16.0 + rhythm::TOGGLES;
        let room = middle_h - fixed - 12.0;
        if room >= Self::MIN_ROOMY_DIGITS {
            let size = size_for(room.min(height / 3.0));
            let digits = size * light::DIGIT_HEIGHT;
            // A little above the middle of the space.
            let numeral = middle_top + ((middle_h - digits - fixed) * 0.42).max(4.0);
            let ribbons = numeral + digits + under;
            return Self {
                size,
                numeral,
                description: numeral + digits + 14.0,
                ribbons,
                ribbon_row: row,
                lower: Lower::Apart {
                    rhythm: ribbons + 2.0 * row + 16.0,
                    shelf,
                },
            };
        }

        // Short: the gaps close up between 560 and 360 points of height.
        let ease = ((height - 360.0) / 200.0).clamp(0.0, 1.0);
        let gap = |tight: f32, loose: f32| tight + (loose - tight) * ease;
        let middle_top = top + gap(4.0, 10.0);
        let under = gap(8.0, 14.0) + DESC + gap(4.0, 14.0);
        let row = gap(42.0, light::RIBBON_ROW);
        let lower_gap = gap(6.0, 14.0);
        let bottom = screen.bottom() - gap(6.0, 10.0);
        let horizon = rhythm::HORIZON * ((height - 360.0) / 120.0).clamp(0.0, 1.0);
        let lower_h = LOWER_MIN + horizon;
        let room = bottom - lower_h - lower_gap - 2.0 * row - under - middle_top;
        let size = size_for(room.min(height * 0.22)).max(24.0);
        let digits = size * light::DIGIT_HEIGHT;
        let numeral = middle_top + ((room - digits) * 0.3).max(0.0);
        let ribbons = numeral + digits + under;
        Self {
            size,
            numeral,
            description: numeral + digits + gap(8.0, 14.0),
            ribbons,
            ribbon_row: row,
            lower: Lower::Together {
                top: ribbons + 2.0 * row + lower_gap,
                bottom,
                horizon: (horizon >= rhythm::MIN_HORIZON).then_some(horizon),
            },
        }
    }
}

/// Draw `content` points of controls in `view`, scrolling only when they
/// don't fit. `add` gets the y of the content's top.
fn section(ui: &mut Ui, look: &Look, view: Rect, content: f32, add: impl FnOnce(&mut Ui, f32)) {
    // Start from the top each time it begins to overflow.
    let id = Id::new("lower-scrolls");
    let scrolled = ui.data(|d| d.get_temp(id)).unwrap_or(false);
    let scrolls = content > view.height();
    ui.data_mut(|d| d.insert_temp(id, scrolls));
    if !scrolls {
        add(ui, view.top());
        return;
    }
    let mut child = ui.new_child(UiBuilder::new().max_rect(view));
    // egui leaves this much above whatever it scrolls to.
    child.spacing_mut().item_spacing.y = 0.0;
    let mut area = egui::ScrollArea::vertical()
        .id_salt("lower")
        .auto_shrink([false, false]);
    if !scrolled {
        area = area.vertical_scroll_offset(0.0);
    }
    let output = area.show(&mut child, |ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(view.width(), content), egui::Sense::hover());
        add(ui, rect.top());
        follow_focus(ui, look);
    });
    controls::fade_scrolled(ui, look, &output);
}

/// Inside a scroll area: bring a control into view when the keyboard moves
/// to it.
pub fn follow_focus(ui: &Ui, look: &Look) {
    let id = Id::new("followed-focus").with(ui.id());
    let focused = ui.memory(|m| m.focused());
    let before = ui.data(|d| d.get_temp::<Option<Id>>(id)).flatten();
    if focused == before {
        return;
    }
    ui.data_mut(|d| d.insert_temp(id, focused));
    let Some(response) = focused.and_then(|f| ui.ctx().read_response(f)) else {
        return;
    };
    if look.keyboard && ui.min_rect().contains_rect(response.rect) {
        ui.scroll_to_rect(response.rect.expand(12.0), None);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(w: f32, h: f32) -> (Plan, f32) {
        let margin = (w * 0.05).clamp(18.0, 30.0);
        let top = margin * 0.75 + top::HEIGHT;
        let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(w, h));
        (
            Plan::new(screen, top, margin, (w - 2.0 * margin) / 1.6),
            top,
        )
    }

    /// At every size down to the minimum the parts follow one another
    /// without overlap, and the shelf, toggles and a note fit unscrolled.
    #[test]
    fn nothing_overlaps_at_any_size() {
        for w in (300..=1400).step_by(20) {
            for h in 360..=1200 {
                let (w, h) = (w as f32, h as f32);
                let (p, top) = plan(w, h);
                let digits = p.size * light::DIGIT_HEIGHT;
                assert!(p.size >= 48.0, "{w}x{h}: {p:?}");
                assert!(p.numeral >= top + 4.0, "{w}x{h}: {p:?}");
                assert!(p.description >= p.numeral + digits + 8.0);
                assert!(p.ribbons >= p.description + DESC);
                let ribbons_end = p.ribbons + 2.0 * p.ribbon_row;
                match p.lower {
                    Lower::Apart { rhythm, shelf } => {
                        assert!(rhythm >= ribbons_end);
                        let end = rhythm + rhythm::TOGGLES + rhythm::EXTENSION;
                        assert!(end <= shelf, "{w}x{h}: {p:?}");
                    }
                    Lower::Together {
                        top,
                        bottom,
                        horizon,
                    } => {
                        assert!(top >= ribbons_end);
                        let end = top + LOWER_MIN + horizon.unwrap_or(0.0);
                        assert!(end <= bottom + 0.01, "{w}x{h}: {p:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn the_default_size_has_the_roomy_layout() {
        let [w, h] = crate::window::DEFAULT_SIZE;
        assert!(matches!(plan(w, h).0.lower, Lower::Apart { .. }));
    }
}
