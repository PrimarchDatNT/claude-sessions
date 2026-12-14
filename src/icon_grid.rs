//! The icon picker's All icons tab: every installed Papirus icon, one cell per file (its other names, symlinks
//! in the theme, fold into it), drawn only while on screen.
//!
//! Lazy: the grid lays out only the visible rows (ScrollArea::show_rows). A cell with no picture yet asks for
//! one; two worker threads read and rasterize the SVGs, the ones on screen now first, and a request scrolled
//! out of view before a worker took it is dropped. At most UPLOADS pictures become textures per frame, and past
//! KEEP textures the least recently drawn go: scrolling all ~7000 icons never holds them all.

use crate::theme::{Palette, alpha};
use eframe::egui::{self, Color32, Rect, Sense, pos2, vec2};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, mpsc};

/// textures kept; past it the least recently drawn are dropped
const KEEP: usize = 1500;
/// pictures turned into textures per frame (the rest wait for the next one)
const UPLOADS: usize = 48;
const CELL: f32 = 52.0;
const ICON: f32 = 32.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Cat {
    Apps,
    Folders,
    Devices,
    Files,
    Status,
}

impl Cat {
    pub const ALL: [Cat; 5] = [Cat::Apps, Cat::Folders, Cat::Devices, Cat::Files, Cat::Status];

    pub fn label(self) -> &'static str {
        match self {
            Cat::Apps => "Apps",
            Cat::Folders => "Folders",
            Cat::Devices => "Devices",
            Cat::Files => "File types",
            Cat::Status => "Status",
        }
    }

    fn of_dir(d: &str) -> Option<Cat> {
        Some(match d {
            "apps" | "categories" => Cat::Apps,
            "places" => Cat::Folders,
            "devices" => Cat::Devices,
            "mimetypes" => Cat::Files,
            "status" => Cat::Status,
            _ => return None,
        })
    }
}

/// Papirus' folder colors (papirus-folders): `folder-<color>-…` and `user-<color>-…` repeat every folder icon.
const COLORS: [&str; 25] = [
    "adwaita", "black", "blue", "bluegrey", "breeze", "brown", "carmine", "cyan", "darkcyan", "deeporange", "green", "grey", "indigo", "magenta", "nordic",
    "orange", "palebrown", "paleorange", "pink", "red", "teal", "violet", "white", "yaru", "yellow",
];

fn color_variant(name: &str) -> bool {
    ["folder-", "user-"].iter().any(|pre| name.strip_prefix(pre).and_then(|r| r.split('-').next()).is_some_and(|c| COLORS.contains(&c)))
}

pub struct Entry {
    /// the name to pin: the file's own name when it is one of them
    pub name: String,
    /// the other names of the same picture
    pub aliases: Vec<String>,
    pub cat: Cat,
    pub path: PathBuf,
    pub color_variant: bool,
    /// name and aliases, folded, for the search
    search: String,
}

/// Every installed icon, one entry per picture, sorted by name. Reads the theme folders: run it on a thread.
pub fn catalog(themes: &[PathBuf]) -> Vec<Entry> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut by_file: HashMap<PathBuf, usize> = HashMap::new();
    let mut out: Vec<Entry> = vec![];
    // in the order Icons::uri looks: a name means the picture it finds first
    for t in themes {
        for s in crate::icons::SIZES {
            for d in crate::icons::DIRS {
                let Ok(rd) = std::fs::read_dir(t.join(s).join(d)) else { continue };
                let mut files: Vec<(String, PathBuf)> =
                    rd.flatten().filter_map(|e| e.file_name().to_string_lossy().strip_suffix(".svg").map(|n| (n.to_string(), e.path()))).collect();
                files.sort();
                for (name, path) in files {
                    if !seen.insert(name.clone()) {
                        continue;
                    }
                    let Ok(file) = path.canonicalize() else { continue }; // a broken link
                    match by_file.get(&file) {
                        Some(&i) => out[i].aliases.push(name),
                        None => {
                            let dir = file.parent().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                            let cat = Cat::of_dir(&dir).or(Cat::of_dir(d)).unwrap_or(Cat::Apps);
                            by_file.insert(file.clone(), out.len());
                            out.push(Entry { name, aliases: vec![], cat, path: file, color_variant: false, search: String::new() });
                        }
                    }
                }
            }
        }
    }
    for e in &mut out {
        // the file's own name reads better than an alias like "08B4_ThisIsAGame", but a color's folder
        // (folder-green-music, which papirus-folders links folder-music to) goes by its plain name
        let stem = e.path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        let plain = e.aliases.iter().filter(|a| !color_variant(a)).min_by_key(|a| a.len()).cloned();
        let want = match plain {
            Some(p) if color_variant(&stem) || color_variant(&e.name) => p,
            _ => stem,
        };
        if let Some(i) = e.aliases.iter().position(|a| *a == want) {
            std::mem::swap(&mut e.name, &mut e.aliases[i]);
        }
        e.aliases.sort();
        // only a picture no plain name points to is hidden with the colors
        e.color_variant = color_variant(&e.name);
        e.search = cs::fold(&format!("{} {}", e.name, e.aliases.join(" ")));
    }
    out.sort_by_cached_key(|e| e.name.to_lowercase());
    out
}

/// The catalog, read once on a thread and kept for every later picker.
#[derive(Default)]
pub struct Catalog {
    rx: Option<mpsc::Receiver<Vec<Entry>>>,
    entries: Option<Arc<Vec<Entry>>>,
}

impl Catalog {
    /// The entries once read; the first call starts the reading.
    pub fn get(&mut self, themes: &[PathBuf], ctx: &egui::Context) -> Option<Arc<Vec<Entry>>> {
        if self.entries.is_none() && self.rx.is_none() {
            let (tx, rx) = mpsc::channel();
            let themes = themes.to_vec();
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(catalog(&themes));
                ctx.request_repaint();
            });
            self.rx = Some(rx);
        }
        if let Some(rx) = &self.rx
            && let Ok(v) = rx.try_recv()
        {
            self.entries = Some(Arc::new(v));
            self.rx = None;
        }
        self.entries.clone()
    }
}

struct Queue {
    /// what is on screen without a picture, in reading order
    want: VecDeque<(usize, PathBuf)>,
    /// taken by a worker
    busy: HashSet<usize>,
    px: u32,
    closed: bool,
}

struct Shared {
    q: Mutex<Queue>,
    cv: Condvar,
}

/// Pictures for the grid's cells, made on worker threads; dropping it stops them.
pub struct Thumbs {
    shared: Arc<Shared>,
    rx: mpsc::Receiver<(usize, u32, egui::ColorImage)>,
    tex: HashMap<usize, (egui::TextureHandle, u64)>,
    want: Vec<(usize, PathBuf)>,
    frame: u64,
    px: u32,
}

fn render(path: &Path, px: u32) -> Option<egui::ColorImage> {
    let bytes = std::fs::read(path).ok()?;
    let hint = egui::SizeHint::Size { width: px, height: px, maintain_aspect_ratio: true };
    egui_extras::image::load_svg_bytes_with_size(&bytes, hint, &resvg::usvg::Options::default()).ok()
}

impl Thumbs {
    pub fn new(ctx: &egui::Context) -> Self {
        let shared = Arc::new(Shared { q: Mutex::new(Queue { want: VecDeque::new(), busy: HashSet::new(), px: 0, closed: false }), cv: Condvar::new() });
        let (tx, rx) = mpsc::channel();
        for n in 0..2 {
            let (shared, tx, ctx) = (shared.clone(), tx.clone(), ctx.clone());
            let _ = std::thread::Builder::new().name(format!("icon-thumbs-{n}")).spawn(move || {
                loop {
                    let (i, path, px) = {
                        let mut q = shared.q.lock().unwrap();
                        loop {
                            if q.closed {
                                return;
                            }
                            if let Some((i, p)) = q.want.pop_front() {
                                q.busy.insert(i);
                                break (i, p, q.px);
                            }
                            q = shared.cv.wait(q).unwrap();
                        }
                    };
                    let img = render(&path, px);
                    shared.q.lock().unwrap().busy.remove(&i);
                    // a file that doesn't draw sends a blank picture, so it isn't asked for again
                    let img = img.unwrap_or_else(|| egui::ColorImage::filled([1, 1], Color32::TRANSPARENT));
                    if tx.send((i, px, img)).is_err() {
                        return;
                    }
                    ctx.request_repaint();
                }
            });
        }
        Self { shared, rx, tex: HashMap::new(), want: vec![], frame: 0, px: 0 }
    }

    /// Before drawing: the pictures made since, as textures (UPLOADS a frame).
    fn begin(&mut self, ctx: &egui::Context, px: u32) {
        self.frame += 1;
        if px != self.px {
            // another display scale: the pictures are remade at the new size
            self.px = px;
            self.tex.clear();
            self.shared.q.lock().unwrap().px = px;
        }
        for _ in 0..UPLOADS {
            let Ok((i, at, img)) = self.rx.try_recv() else { return };
            if at == self.px {
                let t = ctx.load_texture(format!("icon-grid-{i}"), img, egui::TextureOptions::LINEAR);
                self.tex.insert(i, (t, self.frame));
            }
        }
        ctx.request_repaint(); // more may be waiting
    }

    /// The picture of entry `i`, or None: then it is asked for.
    fn get(&mut self, i: usize, path: &Path) -> Option<egui::TextureId> {
        match self.tex.get_mut(&i) {
            Some((t, used)) => {
                *used = self.frame;
                Some(t.id())
            }
            None => {
                self.want.push((i, path.to_path_buf()));
                None
            }
        }
    }

    /// After drawing: what is on screen without a picture replaces the queue; past KEEP the oldest textures go.
    fn end(&mut self) {
        {
            let mut q = self.shared.q.lock().unwrap();
            let busy = q.busy.clone();
            q.want = self.want.drain(..).filter(|(i, _)| !busy.contains(i)).collect();
        }
        self.shared.cv.notify_all();
        if self.tex.len() > KEEP {
            let mut by_age: Vec<(u64, usize)> = self.tex.iter().map(|(i, (_, used))| (*used, *i)).collect();
            by_age.sort();
            for (_, i) in by_age.into_iter().take(self.tex.len() - KEEP + KEEP / 8) {
                self.tex.remove(&i);
            }
        }
    }

    pub fn loaded(&self) -> usize {
        self.tex.len()
    }
}

impl Drop for Thumbs {
    fn drop(&mut self) {
        self.shared.q.lock().unwrap().closed = true;
        self.shared.cv.notify_all();
    }
}

/// The All icons tab of one picker: its filters and pictures (dropped with the picker).
pub struct AllTab {
    pub cat: Option<Cat>,
    /// show the folder color variants too
    pub colors: bool,
    thumbs: Thumbs,
    /// indices into the catalog matching the search and filters, for `shown_for`
    shown: Vec<usize>,
    counts: HashMap<Cat, usize>,
    total: usize,
    shown_for: Option<(String, Option<Cat>, bool, usize)>,
}

impl AllTab {
    pub fn new(ctx: &egui::Context) -> Self {
        Self { cat: None, colors: false, thumbs: Thumbs::new(ctx), shown: vec![], counts: HashMap::new(), total: 0, shown_for: None }
    }

    fn filter(&mut self, all: &[Entry], query: &str) {
        let key = (query.to_string(), self.cat, self.colors, all.len());
        if self.shown_for.as_ref() == Some(&key) {
            return;
        }
        let matching: Vec<usize> = (0..all.len()).filter(|&i| (self.colors || !all[i].color_variant) && (query.is_empty() || all[i].search.contains(query))).collect();
        self.counts.clear();
        for &i in &matching {
            *self.counts.entry(all[i].cat).or_default() += 1;
        }
        self.total = matching.len();
        self.shown = matching.into_iter().filter(|&i| self.cat.is_none_or(|c| all[i].cat == c)).collect();
        self.shown_for = Some(key);
    }

    /// Draws the filters and the grid; returns the name of the icon clicked. `query` is folded; `selected` = the
    /// icon to mark (pinned or automatic).
    pub fn ui(&mut self, ui: &mut egui::Ui, pal: &Palette, all: &[Entry], query: &str, selected: Option<&str>) -> Option<String> {
        self.filter(all, query);
        let mut chosen = None;
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.cat, None, format!("All · {}", self.total));
            for c in Cat::ALL {
                let n = self.counts.get(&c).copied().unwrap_or(0);
                if n > 0 || self.cat == Some(c) {
                    ui.selectable_value(&mut self.cat, Some(c), format!("{} · {n}", c.label()));
                }
            }
            ui.add_space(8.0);
            ui.checkbox(&mut self.colors, "Folder colors").on_hover_text("Papirus' folder icons in every color (folder-blue-music, …)");
        });
        self.filter(all, query);
        ui.add_space(4.0);
        let ppp = ui.ctx().pixels_per_point();
        self.thumbs.begin(ui.ctx(), (ICON * ppp).round() as u32);
        let width = ui.available_width();
        let cols = ((width / CELL).floor() as usize).max(1);
        let rows = self.shown.len().div_ceil(cols);
        let pad = (width - cols as f32 * CELL) / 2.0;
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            egui::ScrollArea::vertical().max_height(380.0).min_scrolled_height(380.0).auto_shrink([false, false]).show_rows(ui, CELL, rows, |ui, range| {
                for r in range {
                    let (row, _) = ui.allocate_exact_size(vec2(width, CELL), Sense::hover());
                    for c in 0..cols {
                        let Some(&i) = self.shown.get(r * cols + c) else { break };
                        let e = &all[i];
                        let cell = Rect::from_min_size(pos2(row.left() + pad + c as f32 * CELL, row.top()), vec2(CELL, CELL)).shrink(2.0);
                        let resp = ui.interact(cell, egui::Id::unique(("icon-grid", i)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                        let mark = selected.is_some_and(|s| s == e.name || e.aliases.iter().any(|a| a == s));
                        let p = ui.painter();
                        if mark {
                            p.rect_filled(cell, 8.0, alpha(pal.accent, 0.25));
                        } else if resp.hovered() {
                            p.rect_filled(cell, 8.0, Color32::from_white_alpha(14));
                        }
                        let icon = Rect::from_center_size(cell.center(), vec2(ICON, ICON));
                        match self.thumbs.get(i, &e.path) {
                            Some(t) => {
                                ui.painter().image(t, icon, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                            }
                            None => {
                                ui.painter().rect_filled(icon.shrink(5.0), 6.0, Color32::from_white_alpha(8));
                            }
                        }
                        let resp = resp.on_hover_ui(|ui| {
                            ui.label(egui::RichText::new(&e.name).color(pal.fg_strong));
                            if !e.aliases.is_empty() {
                                let shown: Vec<&str> = e.aliases.iter().take(6).map(|s| s.as_str()).collect();
                                let more = if e.aliases.len() > 6 { format!(" +{}", e.aliases.len() - 6) } else { String::new() };
                                ui.label(egui::RichText::new(format!("also {}{more}", shown.join(", "))).size(11.5).color(pal.fg_muted));
                            }
                            ui.label(egui::RichText::new(e.cat.label()).size(11.5).color(pal.fg_dim));
                        });
                        if resp.clicked() {
                            chosen = Some(e.name.clone());
                        }
                    }
                }
            });
        });
        self.thumbs.end();
        if self.shown.is_empty() {
            ui.label(egui::RichText::new("No matching icons").color(pal.fg_dim));
        }
        chosen
    }

    /// For the footer: how many pictures are in memory.
    pub fn loaded(&self) -> usize {
        self.thumbs.loaded()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_colors() {
        assert!(color_variant("folder-blue-music"));
        assert!(color_variant("folder-green"));
        assert!(color_variant("user-red-home"));
        assert!(!color_variant("folder-music"));
        assert!(!color_variant("folder"));
        assert!(!color_variant("user-home"));
        assert!(!color_variant("bluetooth"));
    }

    /// The installed theme: one entry per picture, aliases folded in. Prints how long reading takes.
    #[test]
    #[ignore]
    fn installed_catalog() {
        let icons = crate::icons::Icons::new(false);
        let t = std::time::Instant::now();
        let all = catalog(icons.themes());
        let names: usize = all.iter().map(|e| 1 + e.aliases.len()).sum();
        println!("{} pictures, {names} names, in {:?}", all.len(), t.elapsed());
        for c in Cat::ALL {
            println!("{:?}: {} ({} color variants)", c, all.iter().filter(|e| e.cat == c).count(), all.iter().filter(|e| e.cat == c && e.color_variant).count());
        }
        let t = std::time::Instant::now();
        let px = all.iter().take(200).filter_map(|e| render(&e.path, 64)).count();
        println!("rendered {px} of 200 at 64 px in {:?}", t.elapsed());
        assert!(all.iter().any(|e| e.name == "bluetooth"));
    }
}
