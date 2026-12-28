//! The setup sequence, shown on the dusk field when the light can't be
//! reached: 1. Find the light, 2. Put it on your Wi-Fi, 3. Connect.

use eframe::egui::{self, pos2, vec2, Align2, Id, Rect, Stroke, Ui};

use super::controls::{self, Kind, Look};
use crate::app::{Conn, Studio};
use crate::setup::{steps, Stage, Status};
use crate::theme;
use crate::wifi::{Choice, Verdict};

pub fn network_id() -> Id {
    Id::new("wifi-network")
}

pub fn setup(ui: &mut Ui, look: &Look, studio: &mut Studio, rect: Rect) {
    let Conn::Setup(stage) = studio.conn.clone() else {
        return;
    };
    let p = look.p;
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    let mut area = egui::ScrollArea::vertical()
        .id_salt("setup")
        .auto_shrink([false, false]);
    if let Some(offset) = studio.pinned_scroll {
        area = area.vertical_scroll_offset(offset);
    }
    let output = area.show(&mut child, |ui| {
        ui.set_width(rect.width());
        ui.spacing_mut().item_spacing.y = 4.0;
        controls::text(ui, "Set up your light", theme::title(), p.fg);
        // The shortest windows go straight to the steps, so the first
        // one's button is in sight.
        if rect.height() >= 340.0 {
            ui.add_space(4.0);
            controls::para(
                ui,
                "Yeelight Studio can't reach your light yet. Three steps get it going.",
                theme::body(),
                p.muted,
            );
            ui.add_space(22.0);
        } else {
            ui.add_space(12.0);
        }

        let shown = steps(
            &stage,
            studio.pairing_network.as_deref(),
            studio.provisioned,
            &studio.wifi,
        );
        for (i, step) in shown.iter().enumerate() {
            step_view(ui, look, studio, &stage, i, step);
            ui.add_space(20.0);
        }

        let label = if studio.setup_details_open {
            "Hide details"
        } else {
            "Show details"
        };
        if controls::button(ui, look, label, Kind::Quiet, true).clicked() {
            studio.setup_details_open = !studio.setup_details_open;
        }
        if studio.setup_details_open {
            ui.add_space(6.0);
            log_lines(ui, look, studio, 12);
        }
        super::follow_focus(ui, look);
    });
    controls::fade_scrolled(ui, look, &output);
}

fn step_view(
    ui: &mut Ui,
    look: &Look,
    studio: &mut Studio,
    stage: &Stage,
    index: usize,
    step: &crate::setup::Step,
) {
    let p = look.p;
    let gutter = 44.0;
    let top = ui.cursor().top();
    let left = ui.cursor().left();

    // The step number, in a disc once done, in a ring when it's the
    // current one, bare while waiting.
    let centre = pos2(left + 15.0, top + 13.0);
    let number = (index + 1).to_string();
    let painter = ui.painter();
    let (text_colour, number_font) = match step.status {
        Status::Done => {
            painter.circle_filled(centre, 14.0, p.fg);
            (p.on_fg(), theme::body())
        }
        Status::Working | Status::YourTurn | Status::Failed => {
            painter.circle_stroke(centre, 14.0, Stroke::new(1.5, p.fg));
            (p.fg, theme::body())
        }
        Status::Waiting => (p.muted, theme::body()),
    };
    painter.text(
        centre,
        Align2::CENTER_CENTER,
        number,
        number_font,
        text_colour,
    );

    ui.horizontal(|ui| {
        ui.add_space(gutter);
        ui.vertical(|ui| {
            ui.set_width(ui.available_width());
            let title_colour = if step.status == Status::Waiting {
                p.muted
            } else {
                p.fg
            };
            ui.add_space(3.0);
            controls::text(ui, step.title, theme::body(), title_colour);
            let line_colour = match step.status {
                Status::Waiting | Status::Done => p.muted,
                _ => p.fg,
            };
            ui.add_space(2.0);
            controls::para(ui, &step.line, theme::body(), line_colour);
            if let Some(next) = &step.next {
                ui.add_space(4.0);
                controls::para(ui, next, theme::body(), p.fg);
            }

            match (index, stage) {
                (0, Stage::NotFound { .. } | Stage::SearchFailed(_)) => {
                    ui.add_space(10.0);
                    if controls::button(ui, look, "Search again", Kind::Primary, true).clicked() {
                        studio.search_again();
                    }
                }
                (1, Stage::NeverJoined) => {
                    ui.add_space(10.0);
                    if controls::button(ui, look, "Search again", Kind::Primary, true).clicked() {
                        studio.search_again();
                    }
                }
                (1, Stage::NeedsWifi { .. } | Stage::ProvisionFailed(_)) => {
                    ui.add_space(10.0);
                    wifi_form(ui, look, studio);
                }
                (2, Stage::ConnectFailed(_)) => {
                    ui.add_space(10.0);
                    if controls::button(ui, look, "Try connecting again", Kind::Primary, true)
                        .clicked()
                    {
                        studio.connect_again();
                    }
                }
                _ => {}
            }
            if let Some(aside) = &step.aside {
                ui.add_space(10.0);
                controls::para(ui, aside, theme::small(), p.muted);
            }
        });
    });
}

fn wifi_form(ui: &mut Ui, look: &Look, studio: &mut Studio) {
    let width = ui.available_width();
    let label_w = 84.0;
    // In a narrow window the labels sit above their fields.
    let beside = width >= 270.0;
    let field_w = if beside {
        (width - label_w - 8.0).min(260.0)
    } else {
        width
    };
    let names = studio.wifi.names();
    let mut options: Vec<&str> = names.iter().map(String::as_str).collect();
    options.push("Other…");
    let chosen = match studio.wifi.choice() {
        Choice::None => None,
        Choice::Listed(name) => names.iter().position(|n| n == name),
        Choice::Other => Some(names.len()),
    };
    field_row(ui, look, "Network", label_w, beside, |ui| {
        let hint = "Pick a network";
        let id = network_id();
        let picked = controls::choice(ui, look, id, "Network", chosen, hint, &options, field_w);
        if let Some(i) = picked {
            let choice = names.get(i).cloned().map_or(Choice::Other, Choice::Listed);
            studio.wifi.choose(choice);
        }
    });
    if *studio.wifi.choice() == Choice::Other {
        ui.add_space(6.0);
        field_row(ui, look, "Name", label_w, beside, |ui| {
            controls::line_edit(
                ui,
                look,
                Id::new("wifi-name"),
                &mut studio.wifi.typed,
                "Your Wi-Fi's name",
                field_w,
                false,
                theme::body(),
            );
        });
    }
    let verdict = studio.wifi.verdict();
    if let Verdict::Unchecked(why) | Verdict::Refused(why) = verdict {
        ui.add_space(4.0);
        controls::para(ui, why, theme::small(), look.p.fg);
    }
    ui.add_space(6.0);
    field_row(ui, look, "Password", label_w, beside, |ui| {
        controls::line_edit(
            ui,
            look,
            Id::new("wifi-password"),
            &mut studio.wifi.password,
            "Empty if there's none",
            field_w - 50.0,
            !studio.show_password,
            theme::body(),
        );
        let label = if studio.show_password { "Hide" } else { "Show" };
        if controls::button(ui, look, label, Kind::Quiet, true).clicked() {
            studio.show_password = !studio.show_password;
        }
    });
    ui.add_space(14.0);
    let ready = matches!(verdict, Verdict::Fine | Verdict::Unchecked(_));
    if controls::button(ui, look, "Connect light to Wi-Fi", Kind::Primary, ready).clicked() {
        studio.provision();
    }
    if *studio.wifi.choice() == Choice::None {
        ui.add_space(4.0);
        if controls::button(ui, look, "Look again", Kind::Quiet, true).clicked() {
            studio.search_again();
        }
    }
}

/// A label with its field beside it, or above it when there is no room.
fn field_row(
    ui: &mut Ui,
    look: &Look,
    label: &str,
    label_w: f32,
    beside: bool,
    field: impl FnOnce(&mut Ui),
) {
    if !beside {
        controls::text(ui, label, theme::small(), look.p.fg);
    }
    ui.horizontal(|ui| {
        if beside {
            let (r, _) = ui.allocate_exact_size(vec2(label_w, 28.0), egui::Sense::hover());
            controls::paint_text(
                ui,
                r.left_center(),
                Align2::LEFT_CENTER,
                label,
                theme::body(),
                look.p.fg,
            );
        }
        field(ui);
    });
}

/// The most recent `max` lines of the log, oldest first.
pub fn log_lines(ui: &mut Ui, look: &Look, studio: &Studio, max: usize) {
    let p = look.p;
    if studio.log.is_empty() {
        controls::text(ui, "Nothing has happened yet.", theme::small(), p.muted);
        return;
    }
    let skip = studio.log.len().saturating_sub(max);
    for line in studio.log.iter().skip(skip) {
        controls::para(ui, line, theme::small(), p.muted);
    }
}

/// Space the setup view wants above its content, so it sits a little
/// below the top edge rather than jammed against it.
pub fn top_gap(window_height: f32) -> f32 {
    if window_height < 480.0 {
        6.0
    } else {
        18.0
    }
}
