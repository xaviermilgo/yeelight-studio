//! Typography and the egui style that follows the light field.
//!
//! One typeface, Figtree (SIL OFL 1.1, bundled under `assets/fonts/`), in
//! two weights: Light for the brightness numeral and Medium for everything
//! else. egui's own fonts are removed so nothing visible falls back to them.
//!
//! The type scale has four steps: the numeral (which scales with the
//! window), [`TITLE`], [`BODY`] and [`SMALL`].

use eframe::egui::{
    self, Color32, FontData, FontDefinitions, FontFamily, FontId,
    Stroke, Visuals,
};

use crate::contrast::{FittedField, Tone};

const FIGTREE_LIGHT: &[u8] = include_bytes!("../assets/fonts/Figtree-Light.ttf");
const FIGTREE_MEDIUM: &[u8] = include_bytes!("../assets/fonts/Figtree-Medium.ttf");

const LIGHT: &str = "figtree-light";
const MEDIUM: &str = "figtree-medium";

/// Headings in the setup sequence and the connection details.
pub const TITLE: f32 = 22.0;
/// Everything readable: room name, labels, buttons, the colour line.
pub const BODY: f32 = 15.0;
/// Scene names, the status word, notes.
pub const SMALL: f32 = 13.0;

/// The colour of the window when the light is off: dusk, not black.
pub const DUSK: Color32 = Color32::from_rgb(0x23, 0x2B, 0x45);

pub fn light_family() -> FontFamily {
    FontFamily::Name(LIGHT.into())
}

/// The numeral face at `size` points.
pub fn numeral(size: f32) -> FontId {
    FontId::new(size, light_family())
}

/// Light weight at a scale step (step numbers in the setup sequence).
pub fn light(size: f32) -> FontId {
    FontId::new(size, light_family())
}

pub fn title() -> FontId {
    FontId::proportional(TITLE)
}

pub fn body() -> FontId {
    FontId::proportional(BODY)
}

pub fn small() -> FontId {
    FontId::proportional(SMALL)
}

/// Replace egui's fonts with Figtree. Monospace maps to Figtree too, so
/// no data is ever shown in a monospace face.
pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::empty();
    fonts
        .font_data
        .insert(LIGHT.into(), FontData::from_static(FIGTREE_LIGHT).into());
    fonts
        .font_data
        .insert(MEDIUM.into(), FontData::from_static(FIGTREE_MEDIUM).into());
    fonts
        .families
        .insert(FontFamily::Proportional, vec![MEDIUM.into()]);
    fonts
        .families
        .insert(FontFamily::Monospace, vec![MEDIUM.into()]);
    fonts.families.insert(light_family(), vec![LIGHT.into()]);
    ctx.set_fonts(fonts);
}

/// Colours for one frame, derived from the fitted field.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    pub tone: Tone,
    /// Primary text and strokes.
    pub fg: Color32,
    /// Secondary text; still at least 4.5:1 on the field.
    pub muted: Color32,
    /// The field at its brightest, for things drawn in the field's colour.
    pub field: Color32,
}

impl Palette {
    pub fn new(field: &FittedField) -> Self {
        Self {
            tone: field.tone,
            fg: field.tone.color(),
            muted: field.muted(),
            field: field.peak.to_color32(),
        }
    }

    /// `fg` at `alpha` (0..=1), for non-text marks that should recede.
    pub fn faint(&self, alpha: f32) -> Color32 {
        self.fg.gamma_multiply(alpha)
    }

    /// Text on a filled `fg` shape.
    pub fn on_fg(&self) -> Color32 {
        self.tone.opposite().color()
    }

    pub fn focus_stroke(&self) -> Stroke {
        Stroke::new(2.0, self.fg)
    }
}

/// Make egui's own widgets (text edits, scroll bars, selection) agree with
/// the palette: no frames, no fills, everything in the contrast tone.
pub fn apply_style(ctx: &egui::Context, palette: &Palette) {
    ctx.style_mut(|style| {
        style.spacing.item_spacing = egui::vec2(8.0, 6.0);
        style.spacing.button_padding = egui::vec2(0.0, 0.0);
        style.spacing.scroll = egui::style::ScrollStyle::floating();
        style.spacing.scroll.floating_width = 3.0;
        style.spacing.scroll.bar_inner_margin = 2.0;
        style.interaction.selectable_labels = false;
        style.text_styles = [
            (egui::TextStyle::Small, small()),
            (egui::TextStyle::Body, body()),
            (egui::TextStyle::Button, body()),
            (egui::TextStyle::Heading, title()),
            (egui::TextStyle::Monospace, body()),
        ]
        .into();

        let fg = palette.fg;
        let mut v = match palette.tone {
            Tone::Paper => Visuals::dark(),
            Tone::Ink => Visuals::light(),
        };
        v.override_text_color = Some(fg);
        v.panel_fill = Color32::TRANSPARENT;
        v.window_fill = Color32::TRANSPARENT;
        v.extreme_bg_color = Color32::TRANSPARENT;
        v.faint_bg_color = Color32::TRANSPARENT;
        v.text_edit_bg_color = Some(Color32::TRANSPARENT);
        v.selection.bg_fill = fg.gamma_multiply(0.28);
        v.selection.stroke = Stroke::new(2.0, fg);
        v.text_cursor.stroke = Stroke::new(2.0, fg);
        v.hyperlink_color = fg;
        for w in [
            &mut v.widgets.noninteractive,
            &mut v.widgets.inactive,
            &mut v.widgets.hovered,
            &mut v.widgets.active,
            &mut v.widgets.open,
        ] {
            w.bg_fill = Color32::TRANSPARENT;
            w.weak_bg_fill = Color32::TRANSPARENT;
            w.bg_stroke = Stroke::NONE;
            w.fg_stroke = Stroke::new(1.5, fg);
            w.expansion = 0.0;
        }
        // Scroll bar handles.
        v.widgets.inactive.bg_fill = fg.gamma_multiply(0.35);
        v.widgets.hovered.bg_fill = fg.gamma_multiply(0.6);
        v.widgets.active.bg_fill = fg;
        style.visuals = v;
    });
}
