//! The tool windows at the right of a session's terminal, as Android Studio's: the status bar's buttons that open them,
//! their headers' tabs and buttons, and the line icons they and the Git window (src/gitui.rs) use. What it shows is the app's: the session's shells
//! (App::shells_panel) or Git.
use crate::theme::{Palette, alpha};
use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, Sense, Shape, Stroke, pos2, vec2};

/// the header's height, px
pub const HEADER: f32 = 38.0;
/// the least of its width, and of what is beside it
const LEAST: f32 = 300.0;

/// The tool window's width in an area this wide, for the width kept (0: never dragged).
pub fn width(kept: f32, area: f32) -> f32 {
    let least = LEAST.min(area / 2.0);
    (if kept > 0.0 { kept } else { (area * 0.42).min(720.0) }).clamp(least, (area - least).max(least))
}

/// Git's height in a column this high with the shells under it, for the share of it kept (0: never dragged).
pub fn upper(kept: f32, area: f32) -> f32 {
    let least = 140.0_f32.min(area * 0.3);
    (area * if kept > 0.0 { kept } else { 0.58 }).round().clamp(least, (area - least).max(least))
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Glyph {
    Terminal,
    Branch,
    SplitRight,
    SplitDown,
    Maximize,
    Restore,
    Minus,
    Plus,
    Close,
    File,
    Folder,
    Tag,
    Up,
    Down,
    Left,
    Right,
    Check,
    /// a file of changes
    Patch,
    /// a commit on its line: the Git window
    Commit,
}

/// lines through these points
type Lines = &'static [&'static [(f32, f32)]];

/// The icon as lines and circles (centre, radius) on a 24 × 24 grid.
fn lines(g: Glyph) -> (Lines, &'static [(f32, f32, f32)]) {
    const BOX: &[(f32, f32)] = &[(5.0, 3.0), (19.0, 3.0), (21.0, 5.0), (21.0, 19.0), (19.0, 21.0), (5.0, 21.0), (3.0, 19.0), (3.0, 5.0), (5.0, 3.0)];
    match g {
        Glyph::Commit => (&[&[(2.0, 12.0), (8.0, 12.0)], &[(16.0, 12.0), (22.0, 12.0)]], &[(12.0, 12.0, 4.0)]),
        Glyph::Patch => (&[&[(15.0, 2.5), (6.0, 2.5), (4.0, 4.5), (4.0, 19.5), (6.0, 21.5), (18.0, 21.5), (20.0, 19.5), (20.0, 7.5), (15.0, 2.5)], &[(9.0, 10.0), (15.0, 10.0)], &[(12.0, 7.0), (12.0, 13.0)], &[(9.0, 17.0), (15.0, 17.0)]], &[]),
        Glyph::Terminal => (&[&[(4.0, 17.0), (10.0, 11.0), (4.0, 5.0)], &[(12.0, 19.0), (20.0, 19.0)]], &[]),
        Glyph::Branch => (&[&[(6.0, 3.0), (6.0, 15.0)], &[(18.0, 9.0), (17.3, 12.4), (15.4, 15.4), (12.4, 17.3), (9.0, 18.0)]], &[(18.0, 6.0, 3.0), (6.0, 18.0, 3.0)]),
        Glyph::SplitRight => (&[BOX, &[(12.0, 3.0), (12.0, 21.0)]], &[]),
        Glyph::SplitDown => (&[BOX, &[(3.0, 12.0), (21.0, 12.0)]], &[]),
        Glyph::Maximize => (&[&[(15.0, 3.0), (21.0, 3.0), (21.0, 9.0)], &[(9.0, 21.0), (3.0, 21.0), (3.0, 15.0)], &[(21.0, 3.0), (14.0, 10.0)], &[(3.0, 21.0), (10.0, 14.0)]], &[]),
        Glyph::Restore => (&[&[(4.0, 14.0), (10.0, 14.0), (10.0, 20.0)], &[(20.0, 10.0), (14.0, 10.0), (14.0, 4.0)], &[(14.0, 10.0), (21.0, 3.0)], &[(3.0, 21.0), (10.0, 14.0)]], &[]),
        Glyph::Minus => (&[&[(5.0, 12.0), (19.0, 12.0)]], &[]),
        Glyph::Plus => (&[&[(5.0, 12.0), (19.0, 12.0)], &[(12.0, 5.0), (12.0, 19.0)]], &[]),
        Glyph::Close => (&[&[(18.0, 6.0), (6.0, 18.0)], &[(6.0, 6.0), (18.0, 18.0)]], &[]),
        Glyph::File => (&[&[(14.0, 2.0), (6.0, 2.0), (4.0, 4.0), (4.0, 20.0), (6.0, 22.0), (18.0, 22.0), (20.0, 20.0), (20.0, 8.0), (14.0, 2.0)], &[(14.0, 2.0), (14.0, 8.0), (20.0, 8.0)]], &[]),
        Glyph::Folder => (&[&[(4.0, 20.0), (2.0, 18.0), (2.0, 5.0), (4.0, 3.0), (8.5, 3.0), (11.0, 6.0), (20.0, 6.0), (22.0, 8.0), (22.0, 18.0), (20.0, 20.0), (4.0, 20.0)]], &[]),
        Glyph::Tag => (&[&[(12.0, 2.5), (4.0, 2.5), (2.5, 4.0), (2.5, 12.0), (12.0, 21.5), (14.0, 21.5), (21.5, 14.0), (21.5, 12.0), (12.0, 2.5)]], &[(7.5, 7.5, 1.0)]),
        Glyph::Up => (&[&[(5.0, 12.0), (12.0, 5.0), (19.0, 12.0)], &[(12.0, 5.0), (12.0, 19.0)]], &[]),
        Glyph::Down => (&[&[(5.0, 12.0), (12.0, 19.0), (19.0, 12.0)], &[(12.0, 5.0), (12.0, 19.0)]], &[]),
        Glyph::Left => (&[&[(15.0, 6.0), (9.0, 12.0), (15.0, 18.0)]], &[]),
        Glyph::Right => (&[&[(9.0, 6.0), (15.0, 12.0), (9.0, 18.0)]], &[]),
        Glyph::Check => (&[&[(20.0, 6.0), (9.0, 17.0), (4.0, 12.0)]], &[]),
    }
}

/// The icon, `size` px wide, around `center`.
pub fn paint(p: &egui::Painter, g: Glyph, center: Pos2, size: f32, c: Color32) {
    let at = |(x, y): (f32, f32)| pos2(center.x + (x - 12.0) * size / 24.0, center.y + (y - 12.0) * size / 24.0);
    let stroke = Stroke::new(1.3, c);
    let (lines, circles) = lines(g);
    for l in lines {
        p.add(Shape::line(l.iter().map(|&q| at(q)).collect(), stroke));
    }
    for &(x, y, r) in circles {
        p.circle_stroke(at((x, y)), r * size / 24.0, stroke);
    }
}

/// A square button with an icon; `on`: pressed in.
pub fn button(ui: &mut egui::Ui, g: Glyph, tip: &str, enabled: bool, on: bool, pal: &Palette) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(vec2(26.0, 26.0), if enabled { Sense::click() } else { Sense::hover() });
    let hot = enabled && r.hovered();
    if on || hot {
        ui.painter().rect_filled(rect, 6.0, if on { pal.sel_off } else { alpha(pal.fg_strong, 0.07) });
    }
    let c = match (enabled, on || hot) {
        (false, _) => alpha(pal.fg_dim, 0.45),
        (_, true) => pal.fg_strong,
        _ => pal.fg_muted,
    };
    paint(ui.painter(), g, rect.center(), 14.0, c);
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, tip));
    r.on_hover_text(tip)
}

/// A tool's button in the status bar: icon and name, filled while it is open.
pub fn chip(ui: &mut egui::Ui, g: Glyph, name: &str, tip: &str, on: bool, pal: &Palette) -> egui::Response {
    pill(ui, g, name, tip, on, (20.0, 11.5), pal)
}

/// A button with its name: icon and text in a pill.
pub fn switch(ui: &mut egui::Ui, g: Glyph, name: &str, tip: &str, on: bool, pal: &Palette) -> egui::Response {
    pill(ui, g, name, tip, on, (26.0, 13.0), pal)
}

fn pill(ui: &mut egui::Ui, g: Glyph, name: &str, tip: &str, on: bool, (height, size): (f32, f32), pal: &Palette) -> egui::Response {
    let font = FontId::proportional(size);
    let w = ui.painter().layout_no_wrap(name.into(), font.clone(), pal.fg).size().x;
    let (rect, r) = ui.allocate_exact_size(vec2(w + 38.0, height), Sense::click());
    if on || r.hovered() {
        ui.painter().rect_filled(rect, 5.0, if on { pal.bg_input } else { alpha(pal.fg_strong, 0.05) });
    }
    let c = if on { pal.fg_strong } else { pal.fg_muted };
    paint(ui.painter(), g, pos2(rect.left() + 15.0, rect.center().y), size.min(12.5), c);
    ui.painter().text(pos2(rect.left() + 28.0, rect.center().y), Align2::LEFT_CENTER, name, font, c);
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, name));
    r.on_hover_text(tip)
}

/// A tab of the tool window: underlined while shown. `closes`: with a × (drawn under the pointer or on the shown one).
/// Returns (clicked, × clicked).
pub fn tab(ui: &mut egui::Ui, name: &str, icon: Option<Glyph>, note: &str, on: bool, closes: bool, pal: &Palette) -> (egui::Response, bool) {
    let font = FontId::proportional(13.0);
    let (lead, tail) = (if icon.is_some() { 18.0 } else { 0.0 }, if closes { 20.0 } else { 0.0 });
    let c = if on { pal.fg_strong } else { pal.fg_muted };
    let g = ui.painter().layout_no_wrap(name.into(), font.clone(), c);
    let n = (!note.is_empty()).then(|| ui.painter().layout_no_wrap(note.into(), font, pal.fg_dim));
    let note_w = n.as_ref().map_or(0.0, |n| n.size().x + 6.0);
    let (rect, r) = ui.allocate_exact_size(vec2(g.size().x + note_w + lead + tail + 20.0, ui.max_rect().height()), Sense::click());
    let y = rect.center().y;
    let mut x = rect.left() + 10.0;
    if let Some(i) = icon {
        paint(ui.painter(), i, pos2(x + 6.0, y), 13.0, c);
        x += lead;
    }
    let w = g.size().x;
    let c = if r.hovered() { pal.fg_strong } else { c };
    ui.painter().galley_with_override_text_color(pos2(x, y - g.size().y / 2.0), g, c);
    if let Some(n) = n {
        ui.painter().galley(pos2(x + w + 6.0, y - n.size().y / 2.0), n, pal.fg_dim);
    }
    if on {
        ui.painter().rect_filled(Rect::from_min_max(pos2(rect.left(), rect.bottom() - 2.0), rect.right_bottom()), 0.0, pal.accent);
    }
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, name));
    let mut close = false;
    if closes {
        let x = Rect::from_center_size(pos2(rect.right() - 14.0, y), vec2(16.0, 16.0));
        let xr = ui.interact(x, r.id.with("x"), Sense::click());
        if on || r.hovered() || xr.hovered() {
            if xr.hovered() {
                ui.painter().rect_filled(x, 4.0, alpha(pal.fg_strong, 0.1));
            }
            paint(ui.painter(), Glyph::Close, x.center(), 11.0, if xr.hovered() { pal.fg_strong } else { pal.fg_dim });
        }
        close = xr.clicked() || r.middle_clicked();
    }
    (r, close)
}

/// A thin line between the groups of a header, or of the status bar.
pub fn gap(ui: &mut egui::Ui, pal: &Palette) {
    let (r, _) = ui.allocate_exact_size(vec2(13.0, 18.0), Sense::hover());
    ui.painter().vline(r.center().x, r.y_range(), Stroke::new(1.0, pal.border_input));
}

/// A line to drag (between panes, columns, the tool window's edge): a hairline, green under the pointer. Where the
/// pointer has dragged it, along its axis; and whether the drag ended.
pub fn bar(ui: &mut egui::Ui, id: egui::Id, line: Rect, down: bool, pal: &Palette) -> (Option<f32>, bool) {
    let r = ui.interact(line.expand2(if down { vec2(0.0, 3.0) } else { vec2(3.0, 0.0) }), id, Sense::drag());
    let hot = r.hovered() || r.dragged();
    if hot {
        ui.ctx().set_cursor_icon(if down { egui::CursorIcon::ResizeVertical } else { egui::CursorIcon::ResizeHorizontal });
    }
    ui.painter().rect_filled(line, 0.0, if hot { pal.accent } else { pal.border });
    let at = r.dragged().then(|| r.interact_pointer_pos()).flatten().map(|p| if down { p.y } else { p.x });
    (at, r.drag_stopped())
}

const BAR: f32 = 36.0;

pub fn part(ui: &mut egui::Ui, rect: Rect, id: &str) -> egui::Ui {
    let mut c = ui.new_child(egui::UiBuilder::new().max_rect(rect).id_salt(id));
    c.set_clip_rect(rect.intersect(ui.clip_rect()));
    c
}

/// Text on one line, cut with … at `width`; its width.
pub fn cut(p: &egui::Painter, at: Pos2, align: Align2, text: &str, font: FontId, c: Color32, width: f32) -> f32 {
    let mut job = egui::text::LayoutJob::simple_singleline(text.into(), font, c);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(0.0));
    let g = p.layout_job(job);
    let w = g.size().x;
    p.galley(align.anchor_size(at, g.size()).min, g, c);
    w
}

pub fn empty(ui: &mut egui::Ui, text: &str, pal: &Palette) {
    ui.add_space(18.0);
    ui.vertical_centered(|ui| ui.label(egui::RichText::new(text).color(pal.fg_dim)));
}

/// The bar over a column, and the rest of it.
pub fn head<R>(ui: &mut egui::Ui, pal: &Palette, add: impl FnOnce(&mut egui::Ui) -> R) -> Rect {
    let r = ui.max_rect();
    let bar = Rect::from_min_size(r.min, vec2(r.width(), BAR));
    ui.painter().hline(bar.x_range(), bar.bottom() - 0.5, Stroke::new(1.0, pal.border));
    let mut c = ui.new_child(egui::UiBuilder::new().max_rect(bar.shrink2(vec2(8.0, 4.0))).layout(egui::Layout::left_to_right(egui::Align::Center)));
    c.spacing_mut().item_spacing.x = 6.0;
    add(&mut c);
    Rect::from_min_max(pos2(r.left(), bar.bottom()), r.max)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_width_leaves_room_for_claude() {
        assert_eq!(width(0.0, 1000.0), 420.0);
        assert_eq!(width(0.0, 2400.0), 720.0, "a wide screen: Claude has the rest");
        assert_eq!(width(960.0, 1000.0), 700.0, "300 px left for Claude");
        assert_eq!(width(20.0, 1000.0), 300.0);
        assert_eq!(width(500.0, 400.0), 200.0, "a tiny window: half each");
        assert_eq!(width(500.0, 0.0), 0.0);
    }

    #[test]
    fn git_and_the_shells_share_the_column() {
        assert_eq!(upper(0.0, 1000.0), 580.0);
        assert_eq!((upper(0.3, 1000.0), upper(0.99, 1000.0), upper(0.01, 1000.0)), (300.0, 860.0, 140.0), "neither is squeezed out");
        assert_eq!((upper(0.9, 200.0), upper(0.5, 0.0)), (140.0, 0.0));
    }
}
