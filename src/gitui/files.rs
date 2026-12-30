//! A commit's files, or the ones changed here, as a tree: folders that fold, ticks, each file's counts.
use crate::git::{Change, File};
use crate::gitui::{ROW, SELECTED, s};
use crate::theme::{Palette, alpha, hex};
use crate::toolwin::{self, Glyph, cut};
use eframe::egui::{self, Align2, Color32, FontId, Rect, Sense, Stroke, pos2, vec2};
use std::collections::{BTreeMap, HashSet};

pub(super) const MODIFIED: Color32 = hex(0x7ab4f5);

const ADDED: Color32 = hex(0x6fc98a);

const UNTRACKED: Color32 = hex(0xe0957a);

/// A part of the window, drawn in `rect` and cut there.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Tick {
    On,
    Some,
    Off,
    /// not to be ticked
    Never,
}

/// A row of a tree.
pub(super) struct Row<'a> {
    pub(super) depth: usize,
    /// folds: open or not
    pub(super) open: Option<bool>,
    pub(super) tick: Option<Tick>,
    pub(super) icon: Option<(Glyph, Color32)>,
    pub(super) label: &'a str,
    pub(super) colour: Color32,
    pub(super) strike: bool,
    /// at its right end
    pub(super) notes: Vec<(String, Color32)>,
    pub(super) on: bool,
}

/// Draws it in the next ROW of `ui`; whether its box was clicked.
pub(super) fn tree_row(ui: &mut egui::Ui, r: Row, pal: &Palette) -> (egui::Response, bool) {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
    let over = resp.hovered();
    if r.on || over {
        ui.painter().rect_filled(rect, 0.0, if r.on { SELECTED } else { alpha(pal.fg_strong, 0.04) });
    }
    let y = rect.center().y;
    let mut x = rect.left() + 8.0 + r.depth as f32 * 16.0;
    if let Some(open) = r.open {
        let c = pos2(x + 7.0, y);
        let p = if open { vec![c + vec2(-4.0, -2.5), c + vec2(4.0, -2.5), c + vec2(0.0, 3.5)] } else { vec![c + vec2(-2.5, -4.0), c + vec2(3.5, 0.0), c + vec2(-2.5, 4.0)] };
        ui.painter().add(egui::Shape::convex_polygon(p, pal.fg_dim, Stroke::NONE));
    }
    x += 20.0;
    let mut ticked = false;
    if let Some(t) = r.tick {
        let b = Rect::from_center_size(pos2(x + 7.0, y), vec2(14.0, 14.0));
        let br = ui.interact(b.expand(3.0), resp.id.with("tick"), if t == Tick::Never { Sense::hover() } else { Sense::click() });
        match t {
            Tick::On | Tick::Some => {
                ui.painter().rect_filled(b, 3.0, if br.hovered() { pal.cta_hover } else { pal.cta });
                toolwin::paint(ui.painter(), if t == Tick::On { Glyph::Check } else { Glyph::Minus }, b.center(), 11.0, Color32::WHITE);
            }
            Tick::Off | Tick::Never => {
                let c = if t == Tick::Never { pal.border_input } else { pal.guide };
                ui.painter().rect_stroke(b, 3.0, Stroke::new(1.0, if br.hovered() && t == Tick::Off { pal.fg_muted } else { c }), egui::StrokeKind::Inside);
            }
        }
        ticked = br.clicked();
        br.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, t != Tick::Never, t == Tick::On, r.label));
        x += 21.0;
    }
    if let Some((g, c)) = r.icon {
        toolwin::paint(ui.painter(), g, pos2(x + 6.0, y), 13.0, c);
        x += 18.0;
    }
    let small = FontId::proportional(11.5);
    let mut right = rect.right() - 8.0;
    for (n, c) in r.notes.iter().rev() {
        let g = ui.painter().layout_no_wrap(n.clone(), small.clone(), *c);
        right -= g.size().x;
        ui.painter().galley(pos2(right, y - g.size().y / 2.0), g, *c);
        right -= 4.0;
    }
    let c = if r.on && r.colour == pal.fg { pal.fg_strong } else { r.colour };
    let w = cut(ui.painter(), pos2(x, y), Align2::LEFT_CENTER, r.label, FontId::proportional(13.0), c, right - x - 6.0);
    if r.strike {
        ui.painter().hline(x..=x + w, y + 1.0, Stroke::new(1.0, c));
    }
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::TreeItem, true, r.on, r.label));
    (resp, ticked)
}

pub(super) enum Node<'a> {
    Dir { id: String, name: String, depth: usize, files: Vec<&'a File> },
    File { file: &'a File, name: &'a str, depth: usize },
}

#[derive(Default)]
struct Folder<'a> {
    dirs: BTreeMap<&'a str, Folder<'a>>,
    files: Vec<(&'a str, &'a File)>,
}

impl<'a> Folder<'a> {
    fn all(&self) -> Vec<&'a File> {
        self.dirs.values().flat_map(Folder::all).chain(self.files.iter().map(|f| f.1)).collect()
    }

    /// Its rows: folders first, one that holds only a folder joined with it (`a/b/c`); `closed`: by id, their rows left out.
    fn rows(&self, depth: usize, at: &str, closed: &HashSet<String>, out: &mut Vec<Node<'a>>) {
        let mut dirs: Vec<_> = self.dirs.iter().collect();
        dirs.sort_by_cached_key(|d| d.0.to_lowercase());
        for (name, mut dir) in dirs {
            let mut name = name.to_string();
            while let (true, Some((n, d))) = (dir.files.is_empty() && dir.dirs.len() == 1, dir.dirs.iter().next()) {
                name = format!("{name}/{n}");
                dir = d;
            }
            let id = format!("{at}{name}/");
            let open = !closed.contains(&id);
            out.push(Node::Dir { id: id.clone(), name, depth, files: dir.all() });
            if open {
                dir.rows(depth + 1, &id, closed, out);
            }
        }
        let mut files: Vec<_> = self.files.iter().collect();
        files.sort_by_cached_key(|f| f.0.to_lowercase());
        out.extend(files.into_iter().map(|&(name, file)| Node::File { file, name, depth }));
    }
}

/// `at`: before the ids of its folders ("changes:src/")
pub(super) fn tree<'a>(files: impl Iterator<Item = &'a File>, depth: usize, at: &str, closed: &HashSet<String>) -> Vec<Node<'a>> {
    let mut root = Folder::default();
    for f in files {
        let mut dir = &mut root;
        let mut name = f.path.as_str();
        while let Some((d, rest)) = name.split_once('/').filter(|(_, r)| !r.is_empty()) {
            dir = dir.dirs.entry(d).or_default();
            name = rest;
        }
        dir.files.push((name, f));
    }
    let mut out = vec![];
    root.rows(depth, at, closed, &mut out);
    out
}

pub(super) fn colour(c: Change, pal: &Palette) -> Color32 {
    match c {
        Change::Added => ADDED,
        Change::Modified => MODIFIED,
        Change::Deleted => pal.fg_dim,
        Change::Untracked => UNTRACKED,
        Change::Conflict => pal.danger,
    }
}

fn counts(f: &File, pal: &Palette) -> Vec<(String, Color32)> {
    match (f.change, f.lines) {
        (Change::Conflict, _) => vec![("conflict".into(), pal.danger)],
        (_, Some((a, d))) => vec![(format!("+{a}"), ADDED), (format!("−{d}"), pal.fg_dim)],
        // too large, or one row for a folder of very many
        (Change::Untracked, None) => vec![],
        (_, None) => vec![("binary".into(), pal.fg_dim)],
    }
}

/// A tree's rows drawn, the visible ones; `tick`: with boxes. What was clicked: a file, a folder folded, boxes.
pub(super) enum Hit<'a> {
    File(&'a File),
    Fold(String),
    Tick(Vec<&'a File>, bool),
    History(String),
    /// a patch of the files ticked
    Patch,
}

pub(super) fn file_rows<'a>(ui: &mut egui::Ui, id: &str, nodes: &[Node<'a>], closed: &HashSet<String>, open: Option<&str>, tick: Option<&dyn Fn(&File) -> Tick>, pal: &Palette) -> Option<Hit<'a>> {
    let mut hit = None;
    ui.spacing_mut().item_spacing.y = 0.0;
    egui::ScrollArea::vertical().id_salt(id).auto_shrink([false, false]).show_rows(ui, ROW, nodes.len(), |ui, range| {
        for n in &nodes[range] {
            match n {
                Node::Dir { id, name, depth, files } => {
                    let of = tick.map(|t| all(files.iter().map(|f| t(f))));
                    let root = id.ends_with(':');
                    let icon = (!root).then_some((Glyph::Folder, pal.fg_dim));
                    let notes = vec![(format!("{} file{}", files.len(), s(files.len())), pal.fg_dim)];
                    let row = Row { depth: *depth, open: Some(!closed.contains(id)), tick: of, icon, label: name, colour: pal.fg, strike: false, notes, on: false };
                    let (r, ticked) = ui.push_id(id, |ui| tree_row(ui, row, pal)).inner;
                    if ticked {
                        hit = Some(Hit::Tick(files.clone(), of != Some(Tick::On)));
                    } else if r.clicked() {
                        hit = Some(Hit::Fold(id.clone()));
                    }
                    if !root || tick.is_some() {
                        r.context_menu(|ui| {
                            if tick.is_none() && ui.button("Show history").clicked() {
                                hit = Some(Hit::History(id.rsplit(':').next().unwrap_or(id).to_string()));
                                ui.close();
                            }
                            if tick.is_some() && ui.button("Create Patch from Ticked Files…").clicked() {
                                hit = Some(Hit::Patch);
                                ui.close();
                            }
                        });
                    }
                }
                Node::File { file, name, depth } => {
                    let c = colour(file.change, pal);
                    let t = tick.map(|t| t(file));
                    let gone = file.change == Change::Deleted;
                    let icon = if name.ends_with('/') { Glyph::Folder } else { Glyph::File };
                    let row = Row { depth: *depth, open: None, tick: t, icon: Some((icon, c)), label: name, colour: c, strike: gone, notes: counts(file, pal), on: open == Some(&file.path) };
                    let (r, ticked) = ui.push_id(&file.path, |ui| tree_row(ui, row, pal)).inner;
                    if ticked {
                        hit = Some(Hit::Tick(vec![file], t != Some(Tick::On)));
                    } else if r.clicked() {
                        hit = Some(Hit::File(file));
                    }
                    let r = match &file.old {
                        Some(old) => r.on_hover_text(format!("{}\nwas {old}", file.path)),
                        None => r,
                    };
                    r.context_menu(|ui| {
                        if file.change != Change::Untracked && ui.button("Show history").clicked() {
                            hit = Some(Hit::History(file.path.clone()));
                            ui.close();
                        }
                        if ui.button("Copy path").clicked() {
                            ui.ctx().copy_text(file.path.clone());
                            ui.close();
                        }
                        if tick.is_some() && ui.button("Create Patch from Ticked Files…").clicked() {
                            hit = Some(Hit::Patch);
                            ui.close();
                        }
                    });
                }
            }
        }
    });
    hit
}

/// The box of a folder, for its files'.
pub(super) fn all(files: impl Iterator<Item = Tick>) -> Tick {
    let (mut on, mut off) = (false, false);
    for t in files {
        on |= t == Tick::On;
        off |= t == Tick::Off;
    }
    match (on, off) {
        (true, false) => Tick::On,
        (true, true) => Tick::Some,
        (false, true) => Tick::Off,
        (false, false) => Tick::Never,
    }
}
