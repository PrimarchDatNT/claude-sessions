//! What shows for a moment at the window's foot: the Undo of a delete, a message.
use crate::app::act::Act;
use crate::app::tab::short;
use crate::app::ui::Draw;
use crate::app::view::UNDO_SECS;
use eframe::egui::{self, Align2, Stroke, vec2};

impl Draw<'_> {
    pub(in crate::app) fn toasts(&mut self, ctx: &egui::Context, now: f64, acts: &mut Vec<Act>) {
        let pal = self.m.pal;
        // the Undo of the last delete, with the toast above it when both show
        let undo_shown = self.v.undo.as_ref().is_some_and(|(_, t)| now - t < UNDO_SECS);
        if let Some((entries, _)) = self.v.undo.as_ref().filter(|_| undo_shown) {
            let what = match entries.as_slice() {
                [e] => format!("Deleted “{}”", short(&e.title)),
                es => format!("Deleted {} sessions", es.len()),
            };
            egui::Area::new(egui::Id::unique("undo")).anchor(Align2::CENTER_BOTTOM, vec2(0.0, -40.0)).show(ctx, |ui| {
                egui::Frame::new().fill(pal.bg_menu).stroke(Stroke::new(1.0, pal.border_input)).corner_radius(8).inner_margin(egui::Margin::symmetric(12, 7)).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(what).color(pal.fg_strong));
                        ui.add_space(10.0);
                        if ui.add(egui::Button::new(egui::RichText::new("Undo").color(pal.accent)).min_size(vec2(56.0, 24.0))).clicked() {
                            acts.push(Act::Undo);
                        }
                    });
                });
            });
            ctx.request_repaint_after(std::time::Duration::from_millis(300));
        } else {
            self.v.undo = None;
        }
        if let Some((msg, t)) = &self.v.toast {
            if now - t < 4.0 {
                let y = if undo_shown { -96.0 } else { -40.0 };
                egui::Area::new(egui::Id::unique("toast")).anchor(Align2::CENTER_BOTTOM, vec2(0.0, y)).show(ctx, |ui| {
                    egui::Frame::new().fill(pal.bg_menu).stroke(Stroke::new(1.0, pal.border_input)).corner_radius(8).inner_margin(10).show(ui, |ui| {
                        ui.label(egui::RichText::new(msg).color(pal.fg_strong));
                    });
                });
                ctx.request_repaint_after(std::time::Duration::from_millis(300));
            } else {
                self.v.toast = None;
            }
        }
    }
}
