//! A file's diff beside Claude: its two sides, or a .md file as it reads.
use crate::diff::{self, Diff, Kind, Lang, Line, Tint};
use crate::git::{Change, Data, DiffOf, File, Patch};
use crate::gitui::{listed, s, short};
use crate::gitui::files::{MODIFIED, colour};
use crate::md::{self, Md};
use crate::theme::{self, Palette, hex};
use crate::toolwin::{self, Glyph, cut, empty, head, part};
use eframe::egui::{self, Align2, Color32, FontId, Key, Modifiers, Rect, Stroke, pos2, vec2};
use std::ops::Range;
use std::sync::Arc;

const LINE: f32 = 20.0;

/// between the two sides, and the line numbers' part of it on each
const MID: f32 = 128.0;

const NUMBERS: f32 = 42.0;

/// A patch, and the two sides made of it.
pub(super) struct Read {
    patch: Arc<Result<Patch, String>>,
    pub(super) diff: Diff,
}

/// A file's diff in place of the session's terminal, until closed; `front`: it, not Claude's terminal, is shown.
pub struct DiffView {
    pub root: String,
    pub of: DiffOf,
    pub(super) read: Option<Read>,
    /// a .md file drawn, in place of its diff; and the text it is drawn from
    pub page: bool,
    drawn: Option<(Arc<Result<Patch, String>>, Md)>,
    /// scrolled sideways, px
    x: f32,
    y: f32,
    jump: Option<Jump>,
}

#[derive(Clone, Copy, PartialEq)]
enum Jump {
    First,
    Next,
    Previous,
}

/// the same file on the same sides, whatever its counts are now
pub(super) fn same(a: &DiffOf, b: &DiffOf) -> bool {
    match (a, b) {
        (DiffOf::Commit { hash: h, file: f }, DiffOf::Commit { hash, file }) => h == hash && f.path == file.path,
        (DiffOf::Local { file: f }, DiffOf::Local { file }) => f.path == file.path,
        _ => false,
    }
}

impl DiffView {
    pub fn new(root: String, of: DiffOf) -> DiffView {
        DiffView { root, of, read: None, page: false, drawn: None, x: 0.0, y: 0.0, jump: Some(Jump::First) }
    }

    /// The file is asked for whole: to be drawn.
    pub fn wants_page(&self) -> bool {
        self.page && md::is_page(&self.of.file().path)
    }

    /// Its tab beside Claude's: "app.rs (8873dd86)".
    pub fn name(&self) -> (String, String) {
        let name = self.of.file().path.rsplit('/').next().unwrap_or("").to_string();
        match &self.of {
            DiffOf::Commit { hash, .. } => (name, format!("({})", short(hash))),
            DiffOf::Local { .. } => (name, "(Local Changes)".into()),
        }
    }

    /// The files it steps through, as the window lists them.
    pub(super) fn files(&self, d: &Data) -> Vec<File> {
        if d.root.as_ref() != Some(&self.root) {
            return vec![]; // another repo is shown below it
        }
        let list = match &self.of {
            DiffOf::Commit { hash, .. } => d.files.as_ref().filter(|(h, _)| h == hash).map(|(_, f)| f.to_vec()),
            DiffOf::Local { .. } => d.local.as_ref().map(|l| l.files.clone()),
        };
        listed(&list.unwrap_or_default())
    }

    pub(super) fn step(&mut self, file: File) {
        let of = match &self.of {
            DiffOf::Commit { hash, .. } => DiffOf::Commit { hash: hash.clone(), file },
            DiffOf::Local { .. } => DiffOf::Local { file },
        };
        *self = DiffView { page: self.page, ..DiffView::new(std::mem::take(&mut self.root), of) };
    }

    /// Takes the newest patch of its file.
    pub(super) fn take(&mut self, d: &Data) {
        if d.root.as_ref() != Some(&self.root) {
            return;
        }
        // its file changed on, was staged…: read as it is now
        if let DiffOf::Local { file } = &mut self.of && let Some(f) = d.local.as_ref().and_then(|l| l.files.iter().find(|f| f.path == file.path)) && f != file {
            *file = f.clone();
        }
        if let Some((of, p)) = &d.patch && same(of, &self.of) && self.read.as_ref().is_none_or(|r| !Arc::ptr_eq(&r.patch, p)) {
            let diff = if let Ok(Patch::Text(t)) = &**p { diff::parse(t) } else { Diff::default() };
            self.read = Some(Read { patch: p.clone(), diff });
        }
        if let Some((of, p)) = &d.page && same(of, &self.of) && self.drawn.as_ref().is_none_or(|r| !Arc::ptr_eq(&r.0, p)) {
            self.drawn = Some((p.clone(), Md::default()));
        }
    }
}

/// The diff drawn, or its file as it reads.
pub fn diff_pane(ui: &mut egui::Ui, v: &mut DiffView, d: &Data, pal: &Palette) {
    v.take(d);
    let area = ui.max_rect();
    ui.painter().rect_filled(area, 0.0, pal.bg_main);
    let files = v.files(d);
    let at = files.iter().position(|f| f.path == v.of.file().path);
    let (mut next, mut jump, mut turn) = (None, v.jump, false);
    ui.input_mut(|i| {
        if i.consume_key(Modifiers::SHIFT, Key::F7) {
            jump = Some(Jump::Previous);
        } else if i.consume_key(Modifiers::NONE, Key::F7) {
            jump = Some(Jump::Next);
        }
    });
    let n = v.read.as_ref().map_or(0, |r| r.diff.blocks.len());
    let body = head(ui, pal, |ui| {
        ui.spacing_mut().item_spacing.x = 3.0;
        if toolwin::button(ui, Glyph::Up, "Previous difference (⇧F7)", n > 0, false, pal).clicked() {
            jump = Some(Jump::Previous);
        }
        if toolwin::button(ui, Glyph::Down, "Next difference (F7)", n > 0, false, pal).clicked() {
            jump = Some(Jump::Next);
        }
        toolwin::gap(ui, pal);
        let go = |k: isize| at.and_then(|a| a.checked_add_signed(k)).and_then(|a| files.get(a));
        if toolwin::button(ui, Glyph::Left, "Previous file", go(-1).is_some(), false, pal).clicked() {
            next = go(-1).cloned();
        }
        if let Some(a) = at {
            ui.label(egui::RichText::new(format!("{}/{}", a + 1, files.len())).color(pal.fg_muted));
        }
        if toolwin::button(ui, Glyph::Right, "Next file", go(1).is_some(), false, pal).clicked() {
            next = go(1).cloned();
        }
        toolwin::gap(ui, pal);
        let r = ui.available_rect_before_wrap();
        let c = pos2(r.right(), r.center().y);
        let w = cut(ui.painter(), c, Align2::RIGHT_CENTER, &if n > 0 { format!("{n} difference{}", s(n)) } else { String::new() }, FontId::proportional(13.0), pal.fg_muted, 140.0);
        let f = v.of.file();
        let path = f.old.as_ref().map_or(f.path.clone(), |o| format!("{o} → {}", f.path));
        let mut left = r.left() + 4.0;
        if md::is_page(&f.path) {
            let tip = if v.page { "Show its differences" } else { "Show it as it reads" };
            if toolwin::switch(ui, Glyph::File, "Preview", tip, v.page, pal).clicked() {
                turn = true;
            }
            left = ui.min_rect().right() + 10.0;
        }
        cut(ui.painter(), pos2(left, r.center().y), Align2::LEFT_CENTER, &path, FontId::proportional(13.0), colour(f.change, pal), r.right() - left - w - 12.0);
    });
    if turn {
        v.page = !v.page;
    }
    if v.wants_page() {
        let r = Rect::from_min_max(pos2(body.left(), body.top()), body.max);
        let mut p = part(ui, r.shrink2(vec2(24.0, 0.0)), "page");
        let at = std::path::Path::new(&v.root).join(&v.of.file().path);
        let dir = at.parent().unwrap_or(&at).to_path_buf();
        match &mut v.drawn {
            Some((t, md)) => crate::page::draw(&mut p, "page", Some(&**t), md, &dir, pal),
            None => empty(&mut p, "Reading…", pal),
        }
        if let Some(f) = next {
            v.step(f);
            ui.ctx().request_repaint();
        }
        return;
    }
    // what each side is
    let commit = |h: &str| d.log.as_ref().and_then(|l| l.commits.iter().find(|c| c.hash == h));
    let f = v.of.file();
    let new_file = matches!(f.change, Change::Added | Change::Untracked);
    let (old, new) = match &v.of {
        DiffOf::Commit { hash, .. } => (commit(hash).and_then(|c| c.parents.first()).map_or("", |p| short(p)).to_string(), format!("{} {}", short(hash), commit(hash).map_or("", |c| &c.subject))),
        DiffOf::Local { .. } => ("HEAD".into(), "Your version".into()),
    };
    let titles = Rect::from_min_size(body.min, vec2(body.width(), 26.0));
    let side = ((body.width() - MID) / 2.0).max(0.0);
    ui.painter().hline(titles.x_range(), titles.bottom() - 0.5, Stroke::new(1.0, pal.border));
    for (x, t) in [(body.left(), if new_file { "New file".into() } else { old }), (body.right() - side, if f.change == Change::Deleted { "Deleted".into() } else { new })] {
        cut(ui.painter(), pos2(x + 10.0, titles.center().y), Align2::LEFT_CENTER, &t, FontId::proportional(12.0), pal.fg_muted, side - 20.0);
    }
    let body = Rect::from_min_max(pos2(body.left(), titles.bottom()), body.max);
    let mut b = part(ui, body, "diff body");
    v.jump = None;
    match &v.read {
        None => v.jump = jump, // when it is in
        Some(Read { patch: p, diff }) => {
            let say = match &**p {
                Err(e) => Some(e.as_str()),
                Ok(Patch::Binary) => Some("A binary file: nothing to compare here"),
                Ok(Patch::Large) => Some("Too large to show (over 4 MB)"),
                Ok(Patch::Text(_)) if diff.blocks.is_empty() => Some(if f.old.is_some() { "Renamed, nothing else changed" } else if new_file { "An empty file" } else { "No difference in its text" }),
                Ok(Patch::Text(_)) => None,
            };
            if let Some(t) = say {
                empty(&mut b, t, pal);
            } else {
                (v.x, v.y) = sides(&mut b, body, diff, (v.x, v.y), jump, Lang::of(&v.of.file().path), pal);
            }
        }
    }
    if let Some(f) = next {
        v.step(f);
        ui.ctx().request_repaint();
    }
}

/// Both sides, scrolled together: the line a third down the view is at the same place in both, and a ribbon joins each
/// change. Returns where it is scrolled to.
fn sides(ui: &mut egui::Ui, area: Rect, d: &Diff, (mut x, y): (f32, f32), jump: Option<Jump>, lang: Lang, pal: &Palette) -> (f32, f32) {
    let h = area.height();
    let side = ((area.width() - MID) / 2.0).max(0.0);
    let mut scroll = egui::ScrollArea::vertical().id_salt("diff").auto_shrink([false, false]);
    if let Some(j) = jump {
        let tops: Vec<f32> = d.blocks.iter().map(|b| (d.top(b) as f32 * LINE - h / 3.0).max(0.0)).collect();
        let to = match j {
            Jump::First => tops.first(),
            Jump::Next => tops.iter().find(|t| **t > y + 4.0),
            Jump::Previous => tops.iter().rev().find(|t| **t < y - 4.0),
        };
        if let Some(t) = to {
            scroll = scroll.vertical_scroll_offset(*t);
        }
    }
    let font = theme::mono(13.0);
    let cw = ui.fonts_mut(|f| f.glyph_width(&font, 'M'));
    if ui.rect_contains_pointer(area) {
        x -= ui.input(|i| i.smooth_scroll_delta.x);
    }
    let widest = d.left.iter().chain(&d.right).map(|l| l.text.len()).max().unwrap_or(0) as f32 * cw; // bytes: never less than it is
    x = x.clamp(0.0, (widest - side + 40.0).max(0.0));
    let out = scroll.show_viewport(ui, |ui, view| {
        ui.set_height((d.height() as f32 * LINE + 40.0).max(h));
        let top = view.top();
        let anchor = (h / 3.0).min(top);
        let (l, r) = d.at((top + anchor) / LINE);
        let start = |line: f32| area.top() + anchor - line * LINE;
        let (yl, yr) = (start(l), start(r));
        let shown = |y0: f32, n: usize| {
            let first = (((area.top() - y0) / LINE).floor().max(0.0) as usize).min(n);
            first..(((area.bottom() - y0) / LINE).ceil().max(0.0) as usize).min(n)
        };
        let columns = [(&d.left, yl, area.left(), area.left() + side + NUMBERS - 6.0, Align2::RIGHT_CENTER), (&d.right, yr, area.right() - side, area.right() - side - NUMBERS + 6.0, Align2::LEFT_CENTER)];
        let full = ui.painter().with_clip_rect(area.intersect(ui.clip_rect()));
        for b in &d.blocks {
            ribbon(&full, area, side, (b.left.start as f32 * LINE + yl, b.left.end as f32 * LINE + yl), (b.right.start as f32 * LINE + yr, b.right.end as f32 * LINE + yr), fill(b.kind));
        }
        for (n, (lines, y0, x0, numbers, align)) in columns.into_iter().enumerate() {
            let cell = Rect::from_min_size(pos2(x0, area.top()), vec2(side, h));
            let mut ui = part(ui, cell, if n == 0 { "left" } else { "right" });
            for i in shown(y0, lines.len()) {
                let line = &lines[i];
                let r = Rect::from_min_size(pos2(x0, y0 + i as f32 * LINE), vec2(side, LINE));
                if line.kind != Kind::Same {
                    ui.painter().rect_filled(r, 0.0, fill(line.kind));
                }
                if let Some(no) = line.no {
                    full.text(pos2(numbers, r.center().y), align, no.to_string(), theme::mono(12.0), pal.fg_dim);
                }
                let place = Rect::from_min_size(pos2(x0 + 10.0 - x, r.top()), vec2(f32::INFINITY, LINE));
                let mut t = ui.new_child(egui::UiBuilder::new().max_rect(place).id_salt(i).layout(egui::Layout::left_to_right(egui::Align::Center)));
                t.add(egui::Label::new(job(line, lang, &font, pal)).selectable(true).extend());
            }
        }
    });
    (x, out.state.clamped_offset().y)
}

fn fill(k: Kind) -> Color32 {
    match k {
        Kind::Modified => hex(0x22344c),
        Kind::Added => hex(0x1f3b2a),
        Kind::Deleted => hex(0x38383b),
        Kind::Gap => hex(0x262628),
        Kind::Same => Color32::TRANSPARENT,
    }
}

/// What joins a change's lines on the left (top, bottom) with those on the right.
fn ribbon(p: &egui::Painter, area: Rect, side: f32, (a0, a1): (f32, f32), (b0, b1): (f32, f32), c: Color32) {
    if a1.max(b1) < area.top() || a0.min(b0) > area.bottom() {
        return;
    }
    // a side with nothing: a line there
    let (a1, b1) = (a1.max(a0 + 1.5), b1.max(b0 + 1.5));
    let (left, right) = (area.left() + side, area.right() - side);
    let (from, to) = (left + NUMBERS, right - NUMBERS);
    p.rect_filled(Rect::from_min_max(pos2(left, a0), pos2(from, a1)), 0.0, c);
    p.rect_filled(Rect::from_min_max(pos2(to, b0), pos2(right, b1)), 0.0, c);
    const STEPS: u32 = 16;
    let mut mesh = egui::Mesh::default();
    for k in 0..=STEPS {
        let t = k as f32 / STEPS as f32;
        let ease = t * t * (3.0 - 2.0 * t);
        let x = from + (to - from) * t;
        mesh.colored_vertex(pos2(x, a0 + (b0 - a0) * ease), c);
        mesh.colored_vertex(pos2(x, a1 + (b1 - a1) * ease), c);
        if k > 0 {
            let n = k * 2;
            mesh.add_triangle(n - 2, n - 1, n);
            mesh.add_triangle(n - 1, n, n + 1);
        }
    }
    p.add(egui::Shape::mesh(mesh));
}

/// A line's text, coloured, its changed part marked.
pub(super) fn job(l: &Line, lang: Lang, font: &FontId, pal: &Palette) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob { wrap: egui::text::TextWrapping::no_max_width(), break_on_newline: false, ..Default::default() };
    let plain = if l.kind == Kind::Gap { pal.fg_dim } else { pal.fg };
    let mut put = |r: Range<usize>, c: Color32| {
        // cut where the mark begins and ends
        let m = l.mark.clone().unwrap_or(0..0);
        let mut at = r.start;
        for end in [m.start.clamp(r.start, r.end), m.end.clamp(r.start, r.end), r.end] {
            if end > at {
                let marked = at >= m.start && end <= m.end;
                let background = if marked { hex(0x2f5383) } else { Color32::TRANSPARENT };
                job.append(&l.text[at..end], 0.0, egui::TextFormat { font_id: font.clone(), color: c, background, ..Default::default() });
                at = end;
            }
        }
    };
    let mut at = 0;
    for (r, t) in if l.kind == Kind::Gap { vec![] } else { diff::colours(&l.text, lang) } {
        put(at..r.start, plain);
        at = r.end;
        put(
            r,
            match t {
                Tint::Comment => hex(0x7f8389),
                Tint::Text => hex(0x8fc27a),
                Tint::Number => hex(0x5fb8c4),
                Tint::Keyword => hex(0xd99a6c),
                Tint::Call => MODIFIED,
            },
        );
    }
    put(at..l.text.len(), plain);
    job
}
