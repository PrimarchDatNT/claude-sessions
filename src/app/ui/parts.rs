//! Small parts the panels and dialogs share: rows to pick from, a dialog's buttons, texts cut to fit, icons.
use eframe::emath::GuiRounding as _;
use crate::app::tab::Kind;
use crate::app::ui::rows::ROW_X;
use crate::theme::{self, Palette};
use crate::widgets::{cta, plain};
use eframe::egui::{self, Color32, FontId, Rect, Sense, Stroke, pos2, vec2};
use std::sync::Arc;

/// used of total, %
pub(super) fn share(used: u64, total: u64) -> f32 {
    if total == 0 { 0.0 } else { (used as f64 / total as f64 * 100.0) as f32 }
}

/// a load's color: calm, getting busy (60%), near the limit (85%)
pub(super) fn load_color(pal: &Palette, pct: f32) -> Color32 {
    if pct >= 85.0 {
        pal.danger
    } else if pct >= 60.0 {
        pal.wait
    } else {
        pal.accent
    }
}

/// a temperature's color: normal, warm (80°C), hot (90°C)
pub(super) fn temp_color(pal: &Palette, c: f32) -> Color32 {
    if c >= 90.0 {
        pal.danger
    } else if c >= 80.0 {
        pal.wait
    } else {
        pal.fg_muted
    }
}

/// Bytes as "0.4 MB", "216 MB"
pub(super) fn mb(bytes: u64) -> String {
    let m = bytes as f64 / 1e6;
    if m < 10.0 { format!("{m:.1} MB") } else { format!("{m:.0} MB") }
}

pub(super) fn elided(ui: &egui::Ui, text: &str, font: FontId, color: Color32, max_w: f32) -> Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::single_section(text.to_string(), egui::TextFormat::simple(font, color));
    job.wrap.max_width = max_w.max(10.0);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    job.wrap.overflow_character = Some('…');
    ui.fonts_mut(|f| f.layout_job(job))
}

/// A row of the Clean up dialog: a check box (`on`; None: none, for a session that can't be picked or the trash's
/// rows), the title, under it `sub`, and `right` at its right. A click anywhere on it toggles the box.
pub(super) fn pick_row(ui: &mut egui::Ui, pal: &Palette, on: Option<bool>, title: &str, sub: &str, right: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 46.0), if on.is_some() { Sense::click() } else { Sense::hover() });
    let resp = resp.on_hover_cursor(if on.is_some() { egui::CursorIcon::PointingHand } else { egui::CursorIcon::Default });
    let p = ui.painter();
    if resp.hovered() {
        p.rect_filled(rect.shrink2(vec2(0.0, 2.0)), 6.0, Color32::from_white_alpha(8));
    }
    let mut x = rect.left() + 8.0;
    if let Some(on) = on {
        let b = Rect::from_center_size(pos2(x + 8.0, rect.center().y), vec2(16.0, 16.0));
        if on {
            p.rect_filled(b, 4.0, pal.accent);
            p.line(vec![b.left_center() + vec2(3.5, 0.5), b.center_bottom() + vec2(-1.0, -4.0), b.right_top() + vec2(-3.5, 4.0)], Stroke::new(2.0, Color32::WHITE));
        } else {
            p.rect_stroke(b, 4.0, Stroke::new(1.2, pal.fg_dim), egui::StrokeKind::Inside);
        }
        x += 28.0;
    }
    let rg = elided(ui, right, FontId::proportional(12.0), pal.fg_dim, 200.0);
    let rw = if right.is_empty() { 96.0 } else { rg.size().x + 16.0 };
    p.galley(pos2(rect.right() - 8.0 - rg.size().x, rect.center().y - rg.size().y / 2.0), rg, pal.fg_dim);
    let w = rect.right() - rw - x;
    let tcol = if on == Some(false) || on.is_none() { pal.fg } else { pal.fg_strong };
    let tg = elided(ui, title, FontId::proportional(13.5), tcol, w);
    p.galley(pos2(x, rect.top() + 6.0), tg, tcol);
    let sg = elided(ui, sub, FontId::proportional(12.0), pal.fg_dim, w);
    p.galley(pos2(x, rect.top() + 25.0), sg, pal.fg_dim);
    resp
}

/// What Enter (and Space) does in a `confirm`.
pub(super) enum Enter {
    Confirms,
    /// keeps things as they are
    Cancels,
    /// it comes up by itself, maybe while the person is typing to Claude
    Nothing,
}

/// A confirmation: title, body, a muted hint, then Cancel and the action. Some(true) = confirmed, Some(false) =
/// cancelled (Cancel, Esc, a click outside), None = still open.
#[allow(clippy::too_many_arguments)]
pub(super) fn confirm(ctx: &egui::Context, pal: &Palette, id: &str, title: &str, body: &str, hint: &str, action: &str, enter: Enter) -> Option<bool> {
    let mut answer = None;
    let resp = egui::Modal::new(egui::Id::unique(("confirm", id))).show(ctx, |ui| {
        ui.set_width(420.0);
        let head = ui.add(egui::Label::new(egui::RichText::new(title).size(15.0).color(pal.fg_strong)).sense(Sense::focusable_noninteractive()));
        ui.add_space(4.0);
        ui.label(egui::RichText::new(body).color(pal.fg));
        ui.label(egui::RichText::new(hint).size(12.0).color(pal.fg_muted));
        ui.add_space(10.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let go = ui.add(cta(ui, pal, action).min_size(vec2(72.0, 26.0)));
            let cancel = ui.add(plain(pal, "Cancel").min_size(vec2(72.0, 26.0)));
            // something in it holds the keyboard focus: the terminal under the dialog gets no keys
            match enter {
                Enter::Confirms => go.request_focus(),
                Enter::Cancels => cancel.request_focus(),
                // until Tab goes to a button
                Enter::Nothing if go.has_focus() || cancel.has_focus() || head.has_focus() => {}
                Enter::Nothing => head.request_focus(),
            }
            if go.clicked() {
                answer = Some(true);
            }
            if cancel.clicked() {
                answer = Some(false);
            }
        });
    });
    if answer.is_none() && resp.should_close() {
        answer = Some(false);
    }
    answer
}

/// "claude-opus-5-5" → "Opus 5.5", "claude-sonnet-5-20261101" → "Sonnet 5"
pub(super) fn model_name(id: &str) -> String {
    let parts: Vec<&str> = id.trim_start_matches("claude-").split('-').collect();
    let name: Vec<String> = parts.iter().take_while(|p| !p.chars().all(|c| c.is_ascii_digit())).map(|w| {
        let mut c = w.chars();
        c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
    }).collect();
    let ver: Vec<&str> = parts.iter().skip(name.len()).filter(|p| p.len() <= 2 && p.chars().all(|c| c.is_ascii_digit())).copied().collect();
    format!("{} {}", name.join(" "), ver.join(".")).trim().to_string()
}

fn kind_color(k: Kind) -> Color32 {
    match k {
        Kind::Rust => theme::hex(0xe0896b),
        Kind::Android => theme::hex(0x3fb27f),
        Kind::Web => theme::hex(0x3d8bfd),
        Kind::Home => theme::hex(0x8e9aa6),
        Kind::Folder => theme::hex(0x5294e2),
    }
}

pub(super) fn paint_icon(p: &egui::Painter, r: Rect, k: Kind, dim: bool) {
    let bg = kind_color(k);
    p.rect_filled(r, 7.0, if dim { bg.gamma_multiply(0.72) } else { bg });
    let s = Stroke::new(1.8, Color32::WHITE);
    let c = r.center();
    let u = r.width() / 24.0;
    let at = |x: f32, y: f32| pos2(r.left() + x * u, r.top() + y * u);
    match k {
        Kind::Home => {
            p.line(vec![at(5.0, 12.0), at(12.0, 5.5), at(19.0, 12.0)], s);
            p.line(vec![at(7.0, 10.5), at(7.0, 18.5), at(17.0, 18.5), at(17.0, 10.5)], s);
        }
        Kind::Rust => {
            p.circle_stroke(c, 3.2 * u, s);
            for k in 0..8 {
                let a = k as f32 * std::f32::consts::TAU / 8.0;
                let d = vec2(a.cos(), a.sin());
                p.line_segment([c + d * 5.6 * u, c + d * 8.4 * u], s);
            }
        }
        Kind::Android => {
            let pts: Vec<_> = (0..=16).map(|k| {
                let a = std::f32::consts::PI * (1.0 + k as f32 / 16.0);
                at(12.0 + 7.0 * a.cos(), 16.0 + 7.0 * a.sin())
            }).collect();
            let mut head = pts.clone();
            head.push(at(5.0, 16.0));
            p.line(head, s);
            p.line_segment([at(8.0, 9.0), at(6.4, 6.4)], s);
            p.line_segment([at(16.0, 9.0), at(17.6, 6.4)], s);
        }
        Kind::Web => {
            p.line(vec![at(9.0, 7.0), at(4.5, 12.0), at(9.0, 17.0)], s);
            p.line(vec![at(15.0, 7.0), at(19.5, 12.0), at(15.0, 17.0)], s);
        }
        Kind::Folder => {
            p.line(vec![at(4.5, 7.0), at(10.0, 7.0), at(11.5, 9.0), at(19.5, 9.0), at(19.5, 17.5), at(4.5, 17.5), at(4.5, 7.0)], s);
        }
    }
}

/// A trash can (the Delete button of a recent session), drawn in a 24-unit grid like paint_icon
pub(super) fn paint_trash(p: &egui::Painter, r: Rect, col: Color32) {
    let u = r.width() / 24.0;
    let at = |x: f32, y: f32| pos2(r.left() + x * u, r.top() + y * u);
    let s = Stroke::new(1.5, col);
    p.line_segment([at(6.0, 8.0), at(18.0, 8.0)], s);
    p.line(vec![at(10.0, 8.0), at(10.5, 6.0), at(13.5, 6.0), at(14.0, 8.0)], s);
    p.line(vec![at(7.5, 8.0), at(8.5, 18.5), at(15.5, 18.5), at(16.5, 8.0)], s);
    p.line_segment([at(10.6, 11.0), at(10.9, 16.0)], s);
    p.line_segment([at(13.4, 11.0), at(13.1, 16.0)], s);
}

/// A row's box (hover, selection) inside its allocated rect
pub(super) fn row_bg(rect: Rect) -> Rect {
    Rect::from_min_max(pos2(rect.left() + ROW_X - 7.0, rect.top() + 2.0), pos2(rect.right() - 8.0, rect.bottom() - 2.0))
}

/// The account in use in a token menu (the key menu's, a tab's): a green border across the menu's width. Called
/// after the menu's last item, so the width is the one those items give it.
pub(super) fn mark_in_use(ui: &egui::Ui, row: Option<Rect>, col: Color32) {
    if let Some(row) = row {
        let r = Rect::from_x_y_ranges(ui.min_rect().x_range(), row.y_range()).expand2(vec2(4.0, 3.0)).round_to_pixels(ui.pixels_per_point());
        ui.painter().rect_stroke(r, 5.0, Stroke::new(1.0, col), egui::StrokeKind::Inside);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn model_names() {
        assert_eq!(super::model_name("claude-opus-5-5"), "Opus 5.5");
        assert_eq!(super::model_name("claude-sonnet-5-20261101"), "Sonnet 5");
        assert_eq!(super::model_name("claude-haiku-5-5"), "Haiku 5.5");
    }
}
