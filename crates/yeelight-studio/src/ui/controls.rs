//! Small controls drawn straight onto the field: no boxes, no fills except
//! the one primary button per view, every stroke in the contrast tone.

use eframe::egui::{
    self, pos2, vec2, Align2, Color32, CornerRadius, FontId, Id, Rect, Response, Sense, Stroke,
    StrokeKind, TextEdit, Ui, WidgetInfo, WidgetType,
};

use crate::theme::{self, Palette};

/// Shared drawing context for one frame.
#[derive(Clone, Copy)]
pub struct Look {
    pub p: Palette,
    /// Focus rings show only after keyboard navigation.
    pub keyboard: bool,
    /// The field this frame and the window it covers, for things drawn in
    /// the field's own colour.
    pub field: crate::contrast::FittedField,
    pub screen: Rect,
}

impl Look {
    /// The field's colour at `pos`.
    pub fn field_at(&self, pos: egui::Pos2) -> Color32 {
        let u = ((pos.x - self.screen.left()) / self.screen.width()).clamp(0.0, 1.0);
        let v = ((pos.y - self.screen.top()) / self.screen.height()).clamp(0.0, 1.0);
        self.field
            .peak
            .scale(crate::field::falloff(u, v))
            .to_color32()
    }

    pub fn ring(&self, ui: &Ui, rect: Rect, radius: f32) {
        ui.painter().rect_stroke(
            rect.expand(4.0),
            CornerRadius::same(radius.min(127.0) as u8),
            self.p.focus_stroke(),
            StrokeKind::Outside,
        );
    }

    pub fn ring_if(&self, ui: &Ui, response: &Response, rect: Rect, radius: f32) {
        if self.keyboard && response.has_focus() {
            self.ring(ui, rect, radius);
        }
    }
}

/// Plain text.
pub fn text(ui: &mut Ui, text: &str, font: FontId, color: Color32) -> Response {
    ui.label(egui::RichText::new(text).font(font).color(color))
}

/// Text that wraps within the available width, but not inside "2.4 GHz".
pub fn para(ui: &mut Ui, text: &str, font: FontId, color: Color32) -> Response {
    let text = text.replace(" GHz", "\u{a0}GHz");
    ui.add(egui::Label::new(egui::RichText::new(text).font(font).color(color)).wrap())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The one filled pill in a view.
    Primary,
    /// Text that underlines on hover.
    Quiet,
}

/// A button that says what it does.
pub fn button(ui: &mut Ui, look: &Look, label: &str, kind: Kind, enabled: bool) -> Response {
    let p = look.p;
    let font = theme::body();
    let fg = match kind {
        Kind::Primary => p.on_fg(),
        Kind::Quiet => p.fg,
    };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, fg);
    let pad = match kind {
        Kind::Primary => vec2(18.0, 9.0),
        Kind::Quiet => vec2(2.0, 4.0),
    };
    let size = galley.size() + pad * 2.0;
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, enabled, label));
    if ui.is_rect_visible(rect) {
        let alpha = if enabled { 1.0 } else { 0.45 };
        let painter = ui.painter();
        match kind {
            Kind::Primary => {
                let fill = if response.is_pointer_button_down_on() {
                    p.fg.gamma_multiply(0.85)
                } else {
                    p.fg
                };
                painter.rect_filled(rect, CornerRadius::same(127), fill.gamma_multiply(alpha));
                painter.galley(rect.min + pad, galley, fg);
                look.ring_if(ui, &response, rect, rect.height() / 2.0);
            }
            Kind::Quiet => {
                painter.galley(rect.min + pad, galley, fg.gamma_multiply(alpha));
                if enabled && (response.hovered() || response.has_focus()) {
                    let y = rect.bottom() - 2.0;
                    painter.line_segment(
                        [pos2(rect.left() + pad.x, y), pos2(rect.right() - pad.x, y)],
                        Stroke::new(1.0, p.fg),
                    );
                }
                look.ring_if(ui, &response, rect, 6.0);
            }
        }
    }
    if enabled {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    }
}

const TRACK: egui::Vec2 = vec2(30.0, 17.0);
const TRACK_GAP: f32 = 9.0;

/// Width of one line of `text`.
pub fn text_width(ui: &Ui, text: &str, font: FontId) -> f32 {
    ui.painter()
        .layout_no_wrap(text.to_owned(), font, Color32::WHITE)
        .size()
        .x
}

/// Width [`toggle`] takes for `label`.
pub fn toggle_width(ui: &Ui, label: &str) -> f32 {
    TRACK.x + TRACK_GAP + text_width(ui, label, theme::body())
}

/// A quiet on/off switch with its label. `name` is what it is called in
/// full, for when the label is shortened.
pub fn toggle(ui: &mut Ui, look: &Look, on: bool, label: &str, name: &str) -> Response {
    let p = look.p;
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), theme::body(), p.fg);
    let track = TRACK;
    let gap = TRACK_GAP;
    let size = vec2(
        track.x + gap + galley.size().x,
        galley.size().y.max(track.y) + 8.0,
    );
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| WidgetInfo::selected(WidgetType::Checkbox, true, on, name));
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let track_rect =
            Rect::from_center_size(pos2(rect.left() + track.x / 2.0, rect.center().y), track);
        let r = track.y / 2.0;
        if on {
            painter.rect_filled(track_rect, CornerRadius::same(127), p.fg);
            painter.circle_filled(
                pos2(track_rect.right() - r, track_rect.center().y),
                r - 3.0,
                p.on_fg(),
            );
        } else {
            painter.rect_stroke(
                track_rect,
                CornerRadius::same(127),
                Stroke::new(1.5, p.fg),
                StrokeKind::Inside,
            );
            painter.circle_filled(
                pos2(track_rect.left() + r, track_rect.center().y),
                r - 4.5,
                p.fg,
            );
        }
        let text_pos = pos2(
            track_rect.right() + gap,
            rect.center().y - galley.size().y / 2.0,
        );
        painter.galley(text_pos, galley, p.fg);
        look.ring_if(ui, &response, rect, 8.0);
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A single-line text field: just the text and a line under it.
#[allow(clippy::too_many_arguments)]
pub fn line_edit(
    ui: &mut Ui,
    look: &Look,
    id: Id,
    buffer: &mut String,
    hint: &str,
    width: f32,
    password: bool,
    font: FontId,
) -> egui::text_edit::TextEditOutput {
    let p = look.p;
    let output = TextEdit::singleline(buffer)
        .id(id)
        .font(font.clone())
        .text_color(p.fg)
        .hint_text(egui::RichText::new(hint).font(font).color(p.muted))
        .frame(false)
        .margin(vec2(0.0, 4.0))
        .desired_width(width)
        .password(password)
        .show(ui);
    let rect = output.response.rect;
    let focused = output.response.has_focus();
    let stroke = if focused {
        Stroke::new(2.0, p.fg)
    } else {
        Stroke::new(1.0, p.faint(0.55))
    };
    let y = rect.bottom() + 1.0;
    ui.painter()
        .line_segment([pos2(rect.left(), y), pos2(rect.right(), y)], stroke);
    output
}

/// One of several names: the chosen one (or `hint`) on a line like
/// [`line_edit`]'s, opening a list. Returns the index of a newly picked one.
#[allow(clippy::too_many_arguments)]
pub fn choice(
    ui: &mut Ui,
    look: &Look,
    id: Id,
    label: &str,
    chosen: Option<usize>,
    hint: &str,
    options: &[&str],
    width: f32,
) -> Option<usize> {
    let p = look.p;
    let one_line = |ui: &Ui, text: &str, color: Color32, width: f32| {
        let mut job =
            egui::text::LayoutJob::simple_singleline(text.to_owned(), theme::body(), color);
        job.wrap = egui::text::TextWrapping::truncate_at_width(width);
        ui.painter().layout_job(job)
    };

    let shown = chosen.and_then(|i| options.get(i)).copied();
    let (rect, _) = ui.allocate_exact_size(vec2(width, 28.0), Sense::hover());
    let response = ui
        .interact(rect, id, Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(WidgetType::ComboBox, true, label);
        info.current_text_value = Some(shown.unwrap_or(hint).to_owned());
        info
    });
    let colour = if shown.is_some() { p.fg } else { p.muted };
    let galley = one_line(ui, shown.unwrap_or(hint), colour, width - 22.0);
    let painter = ui.painter();
    let text_y = rect.center().y - galley.size().y / 2.0;
    painter.galley(pos2(rect.left(), text_y), galley, colour);
    let tip = pos2(rect.right() - 7.0, rect.center().y + 2.5);
    for side in [-5.0, 5.0] {
        painter.line_segment([tip + vec2(side, -5.0), tip], Stroke::new(1.5, p.fg));
    }
    let y = rect.bottom() + 1.0;
    let line = if response.hovered() || response.has_focus() {
        Stroke::new(2.0, p.fg)
    } else {
        Stroke::new(1.0, p.faint(0.55))
    };
    painter.line_segment([pos2(rect.left(), y), pos2(rect.right(), y)], line);
    look.ring_if(ui, &response, rect, 6.0);

    let list = choice_list(id);
    let mut picked = None;
    egui::Popup::from_toggle_button_response(&response)
        .id(list)
        .gap(6.0)
        .width(width)
        .frame(
            egui::Frame::new()
                .fill(p.field)
                .stroke(Stroke::new(1.0, p.faint(0.55)))
                .corner_radius(8)
                .inner_margin(vec2(0.0, 6.0)),
        )
        .show(|ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing.y = 0.0;
            egui::ScrollArea::vertical()
                .max_height(180.0)
                .show(ui, |ui| {
                    for (i, name) in options.iter().enumerate() {
                        let (row, response) =
                            ui.allocate_exact_size(vec2(width, 30.0), Sense::click());
                        let is_chosen = chosen == Some(i);
                        response.widget_info(|| {
                            WidgetInfo::selected(
                                WidgetType::SelectableLabel,
                                true,
                                is_chosen,
                                *name,
                            )
                        });
                        let galley = one_line(ui, name, p.fg, width - 40.0);
                        let painter = ui.painter();
                        if response.hovered() || response.has_focus() {
                            painter.rect_filled(row, CornerRadius::ZERO, p.faint(0.14));
                        }
                        if is_chosen {
                            painter.circle_filled(
                                pos2(row.left() + 13.0, row.center().y),
                                3.5,
                                p.fg,
                            );
                        }
                        let text_y = row.center().y - galley.size().y / 2.0;
                        painter.galley(pos2(row.left() + 26.0, text_y), galley, p.fg);
                        if response.has_focus() && look.keyboard {
                            response.scroll_to_me(None);
                        }
                        if response
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .clicked()
                        {
                            picked = Some(i);
                        }
                    }
                });
        });
    if picked.is_some() {
        egui::Popup::close_id(ui.ctx(), list);
        // Its row, which may have had the focus, is gone.
        response.request_focus();
    }
    picked
}

/// The list that belongs to the [`choice`] called `id`.
pub fn choice_list(id: Id) -> Id {
    id.with("list")
}

/// A thin monochrome slider. Returns the response and the new fraction
/// while it is being changed.
pub fn line_slider(
    ui: &mut Ui,
    look: &Look,
    id: Id,
    t: f32,
    width: f32,
) -> (Response, Option<f32>) {
    let p = look.p;
    let (rect, _) = ui.allocate_exact_size(vec2(width, 24.0), Sense::hover());
    let response = ui.interact(rect, id, Sense::click_and_drag());
    if response.has_focus() {
        ui.memory_mut(|m| {
            m.set_focus_lock_filter(
                id,
                egui::EventFilter {
                    horizontal_arrows: true,
                    ..Default::default()
                },
            );
        });
    }
    let mut new = None;
    if let Some(pos) = response.interact_pointer_pos() {
        if response.dragged() || response.clicked() || response.drag_started() {
            new = Some(((pos.x - rect.left()) / rect.width()).clamp(0.0, 1.0));
        }
    }
    if response.has_focus() {
        let step = ui.input(|i| {
            let fine = if i.modifiers.shift { 0.01 } else { 0.05 };
            if i.key_pressed(egui::Key::ArrowRight) {
                fine
            } else if i.key_pressed(egui::Key::ArrowLeft) {
                -fine
            } else {
                0.0
            }
        });
        if step != 0.0 {
            new = Some((t + step).clamp(0.0, 1.0));
        }
    }
    let shown = new.unwrap_or(t);
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let y = rect.center().y;
        let x = rect.left() + shown * rect.width();
        painter.line_segment(
            [pos2(rect.left(), y), pos2(rect.right(), y)],
            Stroke::new(1.5, p.faint(0.45)),
        );
        painter.line_segment([pos2(rect.left(), y), pos2(x, y)], Stroke::new(2.0, p.fg));
        painter.circle_filled(pos2(x, y), 6.5, p.fg);
        look.ring_if(ui, &response, rect, 8.0);
    }
    (
        response.on_hover_cursor(egui::CursorIcon::PointingHand),
        new,
    )
}

/// Text placed at an anchor, for layouts done by hand.
pub fn paint_text(
    ui: &Ui,
    pos: egui::Pos2,
    anchor: Align2,
    text: &str,
    font: FontId,
    color: Color32,
) -> Rect {
    ui.painter().text(pos, anchor, text, font, color)
}

/// An edge of a scrolled view.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
    Top,
    Bottom,
}

/// A band at one edge of `view` that goes from clear to the field's own
/// colour, so what scrolls slides out of sight rather than being cut.
pub fn fade(ui: &Ui, look: &Look, view: Rect, side: Side) {
    let depth = match side {
        Side::Left | Side::Right => 36.0,
        Side::Top | Side::Bottom => 10.0,
    };
    // A scroll area paints a little past its view; cover that too.
    let past = ui.visuals().clip_rect_margin + 1.0;
    let steps = 6;
    let mut mesh = egui::Mesh::default();
    for j in 0..=steps {
        let along = j as f32 / steps as f32;
        let y = view.top() + view.height() * along;
        let x = view.left() + view.width() * along;
        // `d` points in from the edge.
        let at = |d: f32| match side {
            Side::Left => pos2(view.left() + d, y),
            Side::Right => pos2(view.right() - d, y),
            Side::Top => pos2(x, view.top() + d),
            Side::Bottom => pos2(x, view.bottom() - d),
        };
        for (pos, alpha) in [(at(depth), 0.0), (at(0.0), 1.0), (at(-past), 1.0)] {
            mesh.colored_vertex(pos, look.field_at(pos).gamma_multiply(alpha));
        }
    }
    for j in 0..steps as u32 {
        for a in [j * 3, j * 3 + 1] {
            mesh.add_triangle(a, a + 1, a + 3);
            mesh.add_triangle(a + 1, a + 4, a + 3);
        }
    }
    ui.painter().add(egui::Shape::mesh(mesh));
}

/// Fade the top and bottom of a vertical scroll area where there is more
/// beyond them.
pub fn fade_scrolled<R>(ui: &Ui, look: &Look, output: &egui::scroll_area::ScrollAreaOutput<R>) {
    let offset = output.state.offset.y;
    let view = output.inner_rect;
    if offset > 1.0 {
        fade(ui, look, view, Side::Top);
    }
    if output.content_size.y - view.height() - offset > 1.0 {
        fade(ui, look, view, Side::Bottom);
    }
}
