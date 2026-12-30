//! Small parts the window's views share: a dialog's buttons, a log row's dot, and when an Esc closes a view.
use crate::theme::Palette;
use eframe::egui::{self, Color32, Key, Rect, Stroke};

/// a log row's height: two lines (the request, the reply's first line). Every row is as tall, so only the rows on
/// screen are laid out: the log costs the same with 20 requests or 2000.
pub const LOG_ROW_H: f32 = 40.0;

pub fn log_dot(ui: &mut egui::Ui, rect: Rect, c: Color32, filled: bool) {
    if filled {
        ui.painter().circle_filled(rect.center(), 4.0, c);
    } else {
        ui.painter().circle_stroke(rect.center(), 3.5, Stroke::new(1.2, c));
    }
}

/// Esc for a view in place of the terminal (the log, a task): it closes on an Esc pressed and released with nothing else
/// holding Esc in between (`free`: no popup of its own, and nothing else held Esc as the last frame ended), and the
/// window focused throughout. A popup, a menu or a dialog that came during the hold, and took its repeats, keeps it; a
/// release after the window lost focus (lost, faked by X11 as it leaves, or another app's key) closes nothing. On the
/// release, never the press: a held Esc's repeats would reach the terminal back in its place, and interrupt Claude.
pub fn esc_release(ui: &egui::Ui, armed: &mut bool, free: bool) -> bool {
    if !free {
        *armed = false;
    }
    // in order: a frame can hold one Esc's release and the next one's press, and closes only with Esc up
    let mut close = false;
    ui.input(|i| {
        for e in &i.events {
            match e {
                egui::Event::Key { key: Key::Escape, pressed: true, repeat: false, .. } => (*armed, close) = (free, false),
                egui::Event::Key { key: Key::Escape, pressed: false, .. } => close = std::mem::take(armed),
                egui::Event::WindowFocused(false) => *armed = false,
                _ => {}
            }
        }
    });
    close
}

/// A dialog's action button (Quit, Delete, Add, Open…): white text on a solid green, darker under the pointer.
/// Add it to `ui` right away: the pointer is read from the last frame's response of the next widget there, as egui
/// itself styles a button (a set fill replaces egui's hover look).
pub fn cta(ui: &egui::Ui, pal: &Palette, text: impl Into<String>) -> egui::Button<'static> {
    let over = ui.ctx().read_response(ui.next_auto_id()).is_some_and(|r| r.hovered());
    let fill = if over { pal.cta_hover } else { pal.cta };
    egui::Button::new(egui::RichText::new(text).color(Color32::WHITE)).fill(fill).stroke(Stroke::new(1.0, fill))
}

/// A dialog's other buttons beside cta() (Cancel, Close, Browse…), and the Close of the icon picker, the log and a sub
/// task's view: the usual look with a grey border.
pub fn plain(pal: &Palette, text: impl Into<String>) -> egui::Button<'static> {
    egui::Button::new(text.into()).stroke(Stroke::new(1.0, pal.guide))
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::vec2;

    /// cta() reads the pointer through the id the button gets next: a wrong id would leave it the same under the pointer
    #[test]
    fn a_dialog_button_lightens_under_the_pointer() {
        let (ctx, pal) = (egui::Context::default(), Palette::default());
        let fills = |pointer: Option<egui::Pos2>| {
            let events = pointer.map(egui::Event::PointerMoved).into_iter().collect();
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(400.0, 200.0))), events, ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| {
                ui.add_space(40.0);
                ui.add(cta(ui, &pal, "Add").min_size(vec2(72.0, 26.0)));
            });
            out.textures_delta.clear();
            let mut fills = vec![];
            for s in &out.shapes {
                if let egui::epaint::Shape::Rect(r) = &s.shape {
                    fills.push(r.fill);
                }
            }
            fills
        };
        for _ in 0..2 {
            assert!(fills(None).contains(&pal.cta), "the button isn't the solid green");
        }
        let over = Some(egui::pos2(20.0, 53.0));
        for _ in 0..2 {
            fills(over);
        }
        let now = fills(over);
        assert!(now.contains(&pal.cta_hover) && !now.contains(&pal.cta), "no darker green under the pointer: {now:?}");
        let gone = Some(egui::pos2(300.0, 180.0));
        fills(gone);
        let away = fills(gone);
        assert!(away.contains(&pal.cta) && !away.contains(&pal.cta_hover), "still darker with the pointer gone: {away:?}");
    }
}
