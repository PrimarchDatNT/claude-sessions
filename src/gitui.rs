//! The Git window drawn, as Android Studio's: the log (branches, the commit graph, a commit's files and details), the
//! local changes with a commit message, and a file's diff in place of the session's terminal. It draws what the reader
//! left (git::Data) and says what the person asked for (`Ask`); the app does it.
use crate::diff::{self, Diff, Kind, Lang, Line, Tint};
use crate::git::{Change, Commit, Data, DiffOf, File, Local, Log, Patch, PatchOf, RefKind, ToCommit};
use crate::graph;
use crate::md::{self, Md};
use crate::theme::{self, Palette, alpha, hex};
use crate::toolwin::{self, Glyph};
use eframe::egui::{self, Align2, Color32, CornerRadius, FontId, Key, Modifiers, Pos2, Rect, Sense, Stroke, pos2, vec2};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

/// a row of a list or a tree, and the bars over them, px
const ROW: f32 = 24.0;
const BAR: f32 = 36.0;
/// a lane of the graph
const LANE: f32 = 13.0;
const LANES: [Color32; graph::COLOURS] = [hex(0x41c77c), hex(0x6aaef0), hex(0xe8b33c), hex(0xc79bea), hex(0xe8926f), hex(0x5fc7c4), hex(0xe77fa6), hex(0xa8bd5a)];
const MODIFIED: Color32 = hex(0x7ab4f5);
const ADDED: Color32 = hex(0x6fc98a);
const UNTRACKED: Color32 = hex(0xe0957a);
const REMOTE: Color32 = hex(0xc79bea);
/// the row selected
const SELECTED: Color32 = hex(0x1f3a2b);

/// What the person asked for.
#[derive(Clone, PartialEq, Debug)]
pub enum Ask {
    /// a file's diff
    Open(DiffOf),
    /// and whether a push follows
    Commit(ToCommit, bool),
    Push,
    /// a patch file of this, named after these words
    Patch(PatchOf, String),
    /// another repo picked
    Repo(String),
}

/// The widths of the window's columns, and in a narrow window the heights of its lower part, px (0: never dragged).
#[derive(Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Cols {
    branches: f32,
    files: f32,
    message: f32,
    files_h: f32,
    message_h: f32,
}

/// From this width on the window has its parts side by side; under it, one above the other.
const WIDE: f32 = 860.0;
/// Under this one the list of branches is left out (the Branch filter has them), and the repo's row is under the tabs.
pub const SLIM: f32 = 600.0;

/// The commits of one branch only.
#[derive(Clone, PartialEq, Debug)]
enum Only {
    Head,
    Ref(RefKind, String),
}

/// The log's filters.
#[derive(Clone, PartialEq, Debug, Default)]
struct Filter {
    /// in the message, or the start of a hash
    text: String,
    branch: Option<Only>,
    user: Option<String>,
    days: Option<i64>,
    /// a file or a folder, from the repo's root
    path: String,
}

/// The commits that pass the filters, worked out once for a log and its filters.
struct Shown {
    log: Arc<Log>,
    filter: Filter,
    paths: Option<Arc<HashSet<String>>>,
    list: Vec<usize>,
    /// the graph's rows; None: commits are left out, so no line leads from one to the next
    rows: Option<Vec<graph::Row>>,
    /// the labels of each commit
    labels: HashMap<usize, Vec<(String, Color32)>>,
    /// who wrote them, for the filter
    users: Vec<(String, String)>,
    /// the branches a commit is in: the last one asked for
    held: Option<(usize, Vec<String>)>,
}

/// What a repo's window shows: which part, the filters, what is folded, selected and ticked, and the message typed.
#[derive(Default)]
pub struct GitView {
    /// Local Changes, not the log
    pub local: bool,
    filter: Filter,
    /// the path as typed: it filters once Enter is pressed (git reads the log again)
    path_typed: String,
    branch_query: String,
    /// typed in the status bar's list of branches
    menu_query: String,
    closed: HashSet<String>,
    commit: Option<String>,
    /// the other commits picked with it (⌘ or ⇧ click), and where a ⇧ click goes from
    picked: HashSet<String>,
    anchor: Option<String>,
    /// the log was the last thing clicked: ↑ and ↓ are its
    keys: bool,
    scroll_to: bool,
    /// a commit double-clicked: its first file's diff opens once its files are in
    open_first: bool,
    shown: Option<Shown>,
    /// ticked or not by hand; else what git knows is, and what it doesn't isn't
    ticks: HashMap<String, bool>,
    message: String,
    /// the merge's message that was put in it
    merge_message: Option<String>,
    /// why the last commit or push didn't work
    pub failed: Option<String>,
}

impl GitView {
    /// Opened on its Local Changes or on the log, and on the first file's diff (screenshots).
    pub fn on(local: bool, open_first: bool) -> GitView {
        GitView { local, open_first, ..Default::default() }
    }

    /// With these commits picked, the first one shown.
    pub fn picking(hashes: &[String]) -> GitView {
        GitView { commit: hashes.first().cloned(), picked: hashes.iter().cloned().collect(), ..Default::default() }
    }

    /// With a commit message begun earlier, before the app was restarted.
    pub fn with(message: String) -> GitView {
        GitView { message, ..Default::default() }
    }

    /// The commit message being written, if there is one (a merge's own isn't).
    pub fn draft(&self) -> Option<&str> {
        Some(self.message.as_str()).filter(|m| !m.trim().is_empty() && Some(*m) != self.merge_message.as_deref())
    }

    /// The commit whose files are shown.
    pub fn wants_commit(&self) -> Option<String> {
        if self.local { None } else { self.commit.clone() }
    }

    /// What a patch would be made of now, and what it is called after: the commits picked, or the files ticked.
    pub fn patch_of(&self, d: &Data) -> Option<(PatchOf, String)> {
        if self.local {
            let files: Vec<File> = d.local.as_ref()?.files.iter().filter(|f| self.ticked(f)).cloned().collect();
            let repo = d.root.as_deref()?.rsplit('/').next()?;
            return (!files.is_empty()).then(|| (PatchOf::Local(files), format!("{repo} changes")));
        }
        // a merge has no patch of its own: its commits have
        let commits: Vec<&Commit> = d.log.as_ref()?.commits.iter().filter(|c| c.parents.len() < 2 && (self.commit.as_ref() == Some(&c.hash) || self.picked.contains(&c.hash))).collect();
        let name = match commits[..] {
            [] => return None,
            [c] => c.subject.clone(),
            [c, ..] => format!("{} commits {}", commits.len(), c.subject),
        };
        Some((PatchOf::Commits(commits.iter().map(|c| c.hash.clone()).collect()), name))
    }

    /// Commit `n` of `list` clicked in the log: it alone, with those picked (`more`), or all from the last one clicked
    /// (`to`).
    fn pick(&mut self, list: &[&str], n: usize, more: bool, to: bool) {
        let hash = list[n].to_string();
        let place = |h: &Option<String>| h.as_ref().and_then(|h| list.iter().position(|x| x == h));
        if to && let Some(from) = place(&self.anchor).or(place(&self.commit)) {
            self.anchor = Some(list[from].to_string());
            self.picked = list[from.min(n)..=from.max(n)].iter().map(|h| h.to_string()).collect();
        } else if more {
            self.picked.extend(self.commit.take());
            if self.picked.len() > 1 && self.picked.remove(&hash) {
                // let go: another one is shown
                self.anchor = None;
                self.commit = list.iter().find(|h| self.picked.contains(**h)).map(|h| h.to_string());
                return;
            }
            self.picked.insert(hash.clone());
            self.anchor = Some(hash.clone());
        } else {
            self.picked.clear();
            self.anchor = Some(hash.clone());
        }
        self.commit = Some(hash);
    }

    /// The path the log is filtered by.
    pub fn wants_path(&self) -> &str {
        &self.filter.path
    }

    /// It was made: a message typed meanwhile stays, and so does what was left out; a file of it changed again later
    /// starts over.
    pub fn committed(&mut self, what: &ToCommit) {
        if self.message == what.message {
            self.message.clear();
        }
        self.ticks.retain(|p, _| !what.files.iter().any(|f| f.path == *p));
        self.failed = None;
    }

    /// A commit or a push that didn't work: why, where it is read.
    pub fn failed(&mut self, why: String) {
        self.failed = Some(why);
        self.local = true;
    }

    /// The first file listed: the commit's, or a local change.
    fn first(&self, d: &Data) -> Option<DiffOf> {
        if self.local {
            return Some(DiffOf::Local { file: listed(&d.local.as_ref()?.files).into_iter().next()? });
        }
        let (hash, files) = d.files.as_ref().filter(|(h, _)| Some(h) == self.commit.as_ref())?;
        Some(DiffOf::Commit { hash: hash.clone(), file: listed(files).into_iter().next()? })
    }

    fn ticked(&self, f: &File) -> bool {
        f.change != Change::Conflict && self.ticks.get(&f.path).copied().unwrap_or(f.change != Change::Untracked)
    }

    /// The filters or the log changed: works out again what is shown.
    fn show(&mut self, log: &Arc<Log>, d: &Data) {
        let paths = d.paths.as_ref().filter(|(p, _)| *p == self.filter.path).map(|(_, s)| s.clone());
        let same = |s: &Shown| Arc::ptr_eq(&s.log, log) && s.filter == self.filter && s.paths.as_ref().map(Arc::as_ptr) == paths.as_ref().map(Arc::as_ptr);
        if self.shown.as_ref().is_some_and(same) {
            return;
        }
        if self.shown.as_ref().is_some_and(|s| s.filter != self.filter) {
            self.picked.clear(); // nothing out of sight goes into a patch
            self.anchor = None;
        }
        let f = &self.filter;
        let by = graph::index(&log.commits);
        let from = f.branch.as_ref().and_then(|b| match b {
            Only::Head => log.head.clone(),
            Only::Ref(k, n) => log.refs.iter().find(|r| r.kind == *k && r.name == *n).map(|r| r.hash.clone()),
        });
        let held = f.branch.as_ref().map(|_| graph::reach(&log.commits, &by, from.as_deref().unwrap_or("")));
        let text = f.text.trim().to_lowercase();
        let since = f.days.map(|d| jiff::Timestamp::now().as_second() - d * 86400);
        let passes = |c: &Commit| {
            (text.is_empty() || c.hash.starts_with(&text) || c.subject.to_lowercase().contains(&text) || c.body.to_lowercase().contains(&text))
                && f.user.as_ref().is_none_or(|u| c.author == *u)
                && since.is_none_or(|s| c.time >= s)
                && (f.path.is_empty() || paths.as_ref().is_some_and(|p| p.contains(&c.hash)))
        };
        let list: Vec<usize> = (0..log.commits.len()).filter(|&i| held.as_ref().is_none_or(|h| h[i]) && passes(&log.commits[i])).collect();
        let whole = text.is_empty() && f.user.is_none() && since.is_none() && f.path.is_empty();
        let rows = whole.then(|| graph::lanes(list.iter().map(|&i| &log.commits[i])));
        let labels = labels(log, &by);
        let mut users: Vec<&str> = log.commits.iter().map(|c| c.author.as_str()).collect::<HashSet<_>>().into_iter().collect();
        users.sort_by_cached_key(|u| u.to_lowercase());
        let users = users.into_iter().map(|u| (u.to_string(), u.to_string())).collect();
        self.shown = Some(Shown { log: log.clone(), filter: self.filter.clone(), paths, list, rows, labels, users, held: None });
    }
}

/// Each commit's branches and tags; a branch and the one it follows, both here: "origin & main".
fn labels(log: &Log, by: &HashMap<&str, usize>) -> HashMap<usize, Vec<(String, Color32)>> {
    let mut out: HashMap<usize, Vec<(String, Color32)>> = HashMap::new();
    if let Some(&i) = log.head.as_deref().and_then(|h| by.get(h)) {
        out.entry(i).or_default().push(("HEAD".into(), hex(0xe8b33c)));
    }
    let mut paired: HashSet<&str> = HashSet::new();
    for kind in [RefKind::Local, RefKind::Remote, RefKind::Tag] {
        for r in log.refs.iter().filter(|r| r.kind == kind) {
            let Some(&i) = by.get(r.hash.as_str()) else { continue };
            let label = match kind {
                RefKind::Local => {
                    let up = r.upstream.as_deref().filter(|u| log.refs.iter().any(|x| x.kind == RefKind::Remote && x.name == **u && x.hash == r.hash));
                    paired.extend(up);
                    // the remote alone when the branch there has the same name
                    let up = up.map(|u| u.strip_suffix(&r.name).and_then(|u| u.strip_suffix('/')).unwrap_or(u));
                    (up.map_or(r.name.clone(), |u| format!("{u} & {}", r.name)), hex(0x41c77c))
                }
                RefKind::Remote if paired.contains(r.name.as_str()) => continue,
                RefKind::Remote => (r.name.clone(), REMOTE),
                RefKind::Tag => (r.name.clone(), hex(0xa0a0a0)),
            };
            out.entry(i).or_default().push(label);
        }
    }
    out
}

/// "Today 22:54", "Yesterday 09:12", "24/12/26, 13:29"
fn when(secs: i64, now: &jiff::ZonedDateTime) -> String {
    let Ok(t) = jiff::Timestamp::from_second(secs) else { return String::new() };
    let t = t.to_zoned_datetime(now.time_zone().clone());
    let day = |d: i64| now.date().checked_sub(jiff::Span::new().days(d)).ok();
    if t.date() == now.date() {
        t.strftime("Today %H:%M").to_string()
    } else if Some(t.date()) == day(1) {
        t.strftime("Yesterday %H:%M").to_string()
    } else {
        t.strftime("%d/%m/%y, %H:%M").to_string()
    }
}

fn s(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

// ---------------------------------------------------------------- pieces

/// A part of the window, drawn in `rect` and cut there.
fn part(ui: &mut egui::Ui, rect: Rect, id: &str) -> egui::Ui {
    let mut c = ui.new_child(egui::UiBuilder::new().max_rect(rect).id_salt(id));
    c.set_clip_rect(rect.intersect(ui.clip_rect()));
    c
}

/// Text on one line, cut with … at `width`; its width.
fn cut(p: &egui::Painter, at: Pos2, align: Align2, text: &str, font: FontId, c: Color32, width: f32) -> f32 {
    let mut job = egui::text::LayoutJob::simple_singleline(text.into(), font, c);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(0.0));
    let g = p.layout_job(job);
    let w = g.size().x;
    p.galley(align.anchor_size(at, g.size()).min, g, c);
    w
}

fn empty(ui: &mut egui::Ui, text: &str, pal: &Palette) {
    ui.add_space(18.0);
    ui.vertical_centered(|ui| ui.label(egui::RichText::new(text).color(pal.fg_dim)));
}

#[derive(Clone, Copy, PartialEq)]
enum Tick {
    On,
    Some,
    Off,
    /// not to be ticked
    Never,
}

/// A row of a tree.
struct Row<'a> {
    depth: usize,
    /// folds: open or not
    open: Option<bool>,
    tick: Option<Tick>,
    icon: Option<(Glyph, Color32)>,
    label: &'a str,
    colour: Color32,
    strike: bool,
    /// at its right end
    notes: Vec<(String, Color32)>,
    on: bool,
}

/// Draws it in the next ROW of `ui`; whether its box was clicked.
fn tree_row(ui: &mut egui::Ui, r: Row, pal: &Palette) -> (egui::Response, bool) {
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

// ---------------------------------------------------------------- files as a tree

enum Node<'a> {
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
fn tree<'a>(files: impl Iterator<Item = &'a File>, depth: usize, at: &str, closed: &HashSet<String>) -> Vec<Node<'a>> {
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

fn colour(c: Change, pal: &Palette) -> Color32 {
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
enum Hit<'a> {
    File(&'a File),
    Fold(String),
    Tick(Vec<&'a File>, bool),
    History(String),
    /// a patch of the files ticked
    Patch,
}

fn file_rows<'a>(ui: &mut egui::Ui, id: &str, nodes: &[Node<'a>], closed: &HashSet<String>, open: Option<&str>, tick: Option<&dyn Fn(&File) -> Tick>, pal: &Palette) -> Option<Hit<'a>> {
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
fn all(files: impl Iterator<Item = Tick>) -> Tick {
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

// ---------------------------------------------------------------- the window

/// The window's own tabs, in the tool window's header.
pub fn tabs(ui: &mut egui::Ui, d: &Data, v: &mut GitView, pal: &Palette) {
    let n = d.local.as_ref().map_or(0, |l| l.files.len());
    for (local, name, note) in [(false, "Log", String::new()), (true, "Local Changes", if n > 0 { n.to_string() } else { String::new() })] {
        if toolwin::tab(ui, name, None, &note, v.local == local, false, pal).0.clicked() {
            v.local = local;
        }
    }
}

/// "3 commits", "1 changed file"
pub fn what(of: &PatchOf) -> String {
    match of {
        PatchOf::Commits(c) => format!("{} commit{}", c.len(), s(c.len())),
        PatchOf::Local(f) => format!("{} changed file{}", f.len(), s(f.len())),
    }
}

/// The repo shown, to pick another; Push; and a patch file. At the right end of the header, drawn from right to left; in
/// a narrow window in a row of their own, from the left.
pub fn repo(ui: &mut egui::Ui, d: &Data, v: Option<&GitView>, busy: Option<&str>, pal: &Palette) -> Option<Ask> {
    let name = |r: &str| r.rsplit('/').next().unwrap_or(r).to_string();
    let mut ask = None;
    let root = d.root.clone().unwrap_or_default();
    // two repos of the same name: with the folder they are in
    let twice = |r: &str| d.repos.iter().chain(&d.others).filter(|x| name(x) == name(r)).count() > 1;
    let label = |r: &str| if twice(r) { cs::tilde(r) } else { name(r) };
    let combo = egui::ComboBox::from_id_salt("repo").selected_text(if root.is_empty() { "No repo".into() } else { label(&root) }).width(134.0);
    let r = combo.show_ui(ui, |ui| {
        for (n, r) in d.repos.iter().chain(&d.others).enumerate() {
            if n == d.repos.len() && n > 0 {
                ui.separator();
                ui.label(egui::RichText::new("Other sessions").size(11.5).color(pal.fg_dim));
            }
            if ui.selectable_label(*r == root, label(r)).on_hover_text(cs::tilde(r)).clicked() {
                ask = Some(Ask::Repo(r.clone()));
            }
        }
    });
    if !root.is_empty() {
        r.response.on_hover_text(cs::tilde(&root));
    }
    let ahead = d.log.as_ref().and_then(|l| l.refs.iter().find(|r| r.kind == RefKind::Local && Some(&r.name) == l.branch.as_ref())).map_or(0, |r| r.ahead);
    let can = busy.is_none() && d.log.as_ref().is_some_and(|l| l.head.is_some());
    let push = match ahead {
        0 => toolwin::button(ui, Glyph::Up, "Push…", can, false, pal),
        n => ui.add_enabled_ui(can, |ui| toolwin::switch(ui, Glyph::Up, &format!("Push {n}"), &format!("Push {n} commit{}…", s(n as usize)), false, pal)).inner,
    };
    if push.clicked() {
        ask = Some(Ask::Push);
    }
    let of = v.and_then(|v| v.patch_of(d));
    let tip = match &of {
        Some((of, _)) => format!("Create patch file of {}…", what(of)),
        None => "Create patch file: pick commits (⌘ or ⇧ click for several), or tick files".replace('⌘', if cfg!(target_os = "macos") { "⌘" } else { "Ctrl" }),
    };
    if toolwin::button(ui, Glyph::Patch, &tip, busy.is_none() && of.is_some(), false, pal).clicked() {
        ask = of.map(|(of, name)| Ask::Patch(of, name));
    }
    if let Some(b) = busy {
        ui.add(egui::Spinner::new().size(13.0).color(pal.accent));
        ui.label(egui::RichText::new(b).size(12.0).color(pal.fg_muted));
    }
    ask
}

/// A column's width: as dragged, within what the window has.
fn width(kept: f32, usual: f32, area: f32) -> f32 {
    (if kept > 0.0 { kept } else { usual }).clamp(90.0_f32.min(area * 0.2), (area * 0.42).max(1.0))
}

/// The height of a lower part: as dragged, within what the window has.
fn height(kept: f32, usual: f32, area: f32) -> f32 {
    (if kept > 0.0 { kept } else { usual }).clamp(120.0_f32.min(area * 0.3), (area * 0.75).max(1.0))
}

/// What the window draws with beside its view.
pub struct Look<'a> {
    pub d: &'a Data,
    /// the file whose diff is shown
    pub open: Option<&'a DiffOf>,
    /// "Committing…"
    pub busy: Option<&'a str>,
    pub pal: &'a Palette,
    /// nothing else has the keyboard
    pub keys: bool,
}

/// The window under its header; `cols` change as they are dragged (true: the drag ended).
pub fn window(ui: &mut egui::Ui, area: Rect, l: &Look, v: &mut GitView, cols: &mut Cols) -> (Option<Ask>, bool) {
    let note = match (&l.d.root, &l.d.err) {
        (_, Some(e)) if l.d.log.is_none() => e.as_str(),
        (None, _) => "No git repo here: neither the session's folder nor what Claude worked on is in one",
        (_, None) if l.d.log.is_none() => "Reading…",
        _ => "",
    };
    let Some(log) = l.d.log.as_ref().filter(|_| note.is_empty()) else {
        empty(&mut part(ui, area, "note"), note, l.pal);
        return (None, false);
    };
    let (mut ask, dragged) = if v.local { local(ui, area, l, log, v, cols) } else { history(ui, area, l, log, v, cols) };
    if v.open_first && let Some(of) = v.first(l.d) {
        v.open_first = false;
        ask = ask.or(Some(Ask::Open(of)));
    }
    (ask, dragged)
}

fn history(ui: &mut egui::Ui, area: Rect, l: &Look, log: &Arc<Log>, v: &mut GitView, cols: &mut Cols) -> (Option<Ask>, bool) {
    let pal = l.pal;
    v.show(log, l.d);
    let wide = area.width() >= WIDE;
    // the commits' part, with the branches at its left; the commit's own part is right of it, or under it
    let mut upper = area;
    let lower = if wide {
        upper.max.x -= width(cols.files, 350.0, area.width());
        Rect::from_min_max(pos2(upper.right() + 1.0, area.top()), area.max)
    } else {
        upper.max.y -= height(cols.files_h, area.height() * 0.42, area.height());
        Rect::from_min_max(pos2(area.left(), upper.bottom() + 1.0), area.max)
    };
    let mut done = false;
    let mut list = upper;
    if area.width() >= SLIM {
        list.min.x += width(cols.branches, if wide { 210.0 } else { 170.0 }, area.width()) + 1.0;
        let edge = list.left() - 1.0;
        branches(&mut part(ui, Rect::from_min_max(upper.min, pos2(edge, upper.bottom())), "branches"), log, v, pal);
        let (x, dropped) = toolwin::bar(ui, egui::Id::unique("git branches"), Rect::from_min_max(pos2(edge, upper.top()), pos2(edge + 1.0, upper.bottom())), false, pal);
        if let Some(x) = x {
            cols.branches = width((x - area.left()).max(1.0), 0.0, area.width());
        }
        done |= dropped;
    }
    let made = commits(&mut part(ui, list, "commits"), l, v);
    let ask = details(&mut part(ui, lower, "details"), l, v).or(made);
    if wide {
        let (x, dropped) = toolwin::bar(ui, egui::Id::unique("git files"), Rect::from_min_max(pos2(upper.right(), area.top()), pos2(upper.right() + 1.0, area.bottom())), false, pal);
        if let Some(x) = x {
            cols.files = width((area.right() - x).max(1.0), 0.0, area.width());
        }
        done |= dropped;
    } else {
        let (y, dropped) = toolwin::bar(ui, egui::Id::unique("git files under"), Rect::from_min_max(pos2(area.left(), upper.bottom()), pos2(area.right(), upper.bottom() + 1.0)), true, pal);
        if let Some(y) = y {
            cols.files_h = height((area.bottom() - y).max(1.0), 0.0, area.height());
        }
        done |= dropped;
    }
    (ask, done)
}

/// The bar over a column, and the rest of it.
fn head<R>(ui: &mut egui::Ui, pal: &Palette, add: impl FnOnce(&mut egui::Ui) -> R) -> Rect {
    let r = ui.max_rect();
    let bar = Rect::from_min_size(r.min, vec2(r.width(), BAR));
    ui.painter().hline(bar.x_range(), bar.bottom() - 0.5, Stroke::new(1.0, pal.border));
    let mut c = ui.new_child(egui::UiBuilder::new().max_rect(bar.shrink2(vec2(8.0, 4.0))).layout(egui::Layout::left_to_right(egui::Align::Center)));
    c.spacing_mut().item_spacing.x = 6.0;
    add(&mut c);
    Rect::from_min_max(pos2(r.left(), bar.bottom()), r.max)
}

fn branches(ui: &mut egui::Ui, log: &Log, v: &mut GitView, pal: &Palette) {
    let body = head(ui, pal, |ui| {
        ui.add(egui::TextEdit::singleline(&mut v.branch_query).hint_text("Branches").desired_width(f32::INFINITY));
    });
    let q = v.branch_query.clone();
    branch_rows(&mut part(ui, body, "list"), log, v, &q, None, pal);
}

/// The id of the field in the status bar's list of branches.
pub fn menu_field() -> egui::Id {
    egui::Id::unique("branch menu field")
}

/// What the branch in the status bar opens: the repo's branches, the one checked out first. A click on one, or Enter for
/// the first that matches, filters the log by it: true, to be shown.
pub fn branch_menu(ui: &mut egui::Ui, d: &Data, v: &mut GitView, fresh: bool, pal: &Palette) -> bool {
    ui.set_width(300.0);
    let r = ui.add(egui::TextEdit::singleline(&mut v.menu_query).id(menu_field()).hint_text("Search branches").desired_width(f32::INFINITY));
    let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
    // typed in from the start, and again after a click on a folder
    if fresh || ui.memory(|m| m.focused().is_none()) {
        r.request_focus();
    }
    ui.add_space(2.0);
    let Some(log) = d.log.clone() else {
        ui.label(egui::RichText::new(d.err.as_deref().unwrap_or("Reading…")).size(12.5).color(pal.fg_dim));
        return false;
    };
    let q = v.menu_query.clone();
    branch_rows(ui, &log, v, &q, Some(enter), pal)
}

/// Its state is dropped as it closes.
pub fn branch_menu_closed(v: &mut GitView) {
    v.menu_query.clear();
}

/// The branches as a tree, those `q` is in; a click shows only one's commits, or all again. In the status bar's list
/// (`menu`: Enter was pressed there) without HEAD and the tags, as high as it needs. True: one was clicked.
fn branch_rows(ui: &mut egui::Ui, log: &Log, v: &mut GitView, q: &str, menu: Option<bool>, pal: &Palette) -> bool {
    enum B<'a> {
        Group { id: String, name: &'a str, depth: usize },
        One { only: Only, name: &'a str, depth: usize, note: String, current: bool },
    }
    let q = q.trim().to_lowercase();
    let mut rows = vec![];
    if q.is_empty() && menu.is_none() {
        rows.push(B::One { only: Only::Head, name: "HEAD (Current Branch)", depth: 0, note: String::new(), current: false });
    }
    for (kind, title) in [(RefKind::Local, "Local"), (RefKind::Remote, "Remote"), (RefKind::Tag, "Tags")] {
        let list: Vec<_> = log.refs.iter().filter(|r| r.kind == kind && r.name.to_lowercase().contains(&q)).collect();
        if list.is_empty() || (kind == RefKind::Tag && menu.is_some()) {
            continue;
        }
        let id = format!("ref:{title}");
        // what is searched for is in sight, folded or not
        let open = !q.is_empty() || !v.closed.contains(&id);
        rows.push(B::Group { id: id.clone(), name: title, depth: 0 });
        if !open {
            continue;
        }
        let one = |r: &'_ crate::git::Ref, name, depth| {
            let current = kind == RefKind::Local && log.branch.as_ref() == Some(&r.name);
            let arrows = [(r.ahead, '↑'), (r.behind, '↓')].into_iter().filter(|a| a.0 > 0).map(|(n, a)| format!("{a}{n}")).collect::<Vec<_>>();
            B::One { only: Only::Ref(kind, r.name.clone()), name, depth, note: arrows.join(" "), current }
        };
        // the current one first, then those in no folder, then the folders ("feature/")
        let current = |r: &crate::git::Ref| kind == RefKind::Local && log.branch.as_ref() == Some(&r.name);
        rows.extend(list.iter().filter(|r| current(r)).map(|r| one(r, r.name.as_str(), 1)));
        let mut dirs: BTreeMap<&str, Vec<_>> = BTreeMap::new();
        for r in list.iter().filter(|r| !current(r)) {
            match r.name.split_once('/') {
                Some((d, rest)) => dirs.entry(d).or_default().push((*r, rest)),
                None => rows.push(one(r, r.name.as_str(), 1)),
            }
        }
        for (d, refs) in dirs {
            let id = format!("{id}/{d}");
            let open = !q.is_empty() || !v.closed.contains(&id);
            rows.push(B::Group { id, name: d, depth: 1 });
            if open {
                rows.extend(refs.into_iter().map(|(r, name)| one(r, name, 2)));
            }
        }
    }
    if rows.is_empty() {
        match menu {
            Some(_) => _ = ui.label(egui::RichText::new("No branch matches").size(12.5).color(pal.fg_dim)),
            None => empty(ui, "No branch matches", pal),
        }
        return false;
    }
    let mut hit = None;
    if menu == Some(true) {
        hit = rows.iter().find_map(|b| if let B::One { only, .. } = b { Some(Some(only.clone())) } else { None });
    }
    ui.spacing_mut().item_spacing.y = 0.0;
    // a popup keeps the height it had, "Reading…" or a search's: the list asks for its own
    let area = egui::ScrollArea::vertical().id_salt("branches").auto_shrink([false, menu.is_some()]);
    let area = if menu.is_some() { area.max_height(ROW * 16.0).min_scrolled_height(ROW * 16.0) } else { area };
    area.show_rows(ui, ROW, rows.len(), |ui, range| {
        for b in &rows[range] {
            match b {
                B::Group { id, name, depth } => {
                    let icon = (*depth > 0).then_some((Glyph::Folder, pal.fg_dim));
                    let row = Row { depth: *depth, open: Some(!q.is_empty() || !v.closed.contains(id)), tick: None, icon, label: name, colour: pal.fg, strike: false, notes: vec![], on: false };
                    if ui.push_id(id, |ui| tree_row(ui, row, pal)).inner.0.clicked() && q.is_empty() && !v.closed.remove(id) {
                        v.closed.insert(id.clone());
                    }
                }
                B::One { only, name, depth, note, current } => {
                    let on = v.filter.branch.as_ref() == Some(only);
                    let notes = if note.is_empty() { vec![] } else { vec![(note.clone(), pal.fg_dim)] };
                    let row = Row { depth: *depth, open: None, tick: None, icon: Some((Glyph::Branch, pal.fg_dim)), label: name, colour: if *current { pal.wait } else { pal.fg }, strike: false, notes, on };
                    let r = ui.push_id(format!("{only:?}"), |ui| tree_row(ui, row, pal)).inner.0;
                    let full = if let Only::Ref(_, n) = only { n } else { "HEAD" };
                    if r.on_hover_text(format!("{full}\n{}", if on { "Click to show every branch again" } else { "Click to show only its commits" })).clicked() {
                        hit = Some((!on).then(|| only.clone()));
                    }
                }
            }
        }
    });
    let Some(branch) = hit else { return false };
    if menu.is_some() {
        // its commits, whatever the log was filtered by
        v.local = false;
        v.filter = Filter::default();
        v.path_typed.clear();
    }
    v.filter.branch = branch;
    v.commit = None;
    v.scroll_to = true;
    true
}

/// A filter: a list to pick from, its name while nothing is.
fn pick<T: Clone + PartialEq>(ui: &mut egui::Ui, name: &str, now: &mut Option<T>, all: &[(T, String)], pal: &Palette) -> bool {
    let before = now.clone();
    let text = now.as_ref().and_then(|n| all.iter().find(|a| a.0 == *n)).map(|a| a.1.as_str());
    let shown = egui::RichText::new(text.unwrap_or(name)).color(if text.is_some() { pal.accent } else { pal.fg });
    let combo = egui::ComboBox::from_id_salt(name).selected_text(shown).width(76.0).truncate();
    combo.show_ui(ui, |ui| {
        ui.selectable_value(now, None, format!("Any {}", name.to_lowercase()));
        for (value, label) in all {
            ui.selectable_value(now, Some(value.clone()), label);
        }
    });
    *now != before
}

fn commits(ui: &mut egui::Ui, l: &Look, v: &mut GitView) -> Option<Ask> {
    let pal = l.pal;
    let log = l.d.log.as_ref()?;
    let mut changed = false;
    let body = head(ui, pal, |ui| egui::ScrollArea::horizontal().id_salt("filters").scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden).auto_shrink([false, false]).show(ui, |ui| {
        let w = ui.max_rect().width();
        changed |= ui.add(egui::TextEdit::singleline(&mut v.filter.text).hint_text("Text or hash").desired_width((w * 0.28).clamp(70.0, 190.0))).changed();
        let refs: Vec<(Only, String)> = [(Only::Head, "HEAD".to_string())].into_iter().chain(log.refs.iter().filter(|r| r.kind != RefKind::Tag).map(|r| (Only::Ref(r.kind, r.name.clone()), r.name.clone()))).collect();
        changed |= pick(ui, "Branch", &mut v.filter.branch, &refs, pal);
        changed |= pick(ui, "User", &mut v.filter.user, v.shown.as_ref().map_or(&[], |s| &s.users), pal);
        changed |= pick(ui, "Date", &mut v.filter.days, &[(1, "Last 24 hours".into()), (7, "Last 7 days".into()), (30, "Last 30 days".into())], pal);
        let r = ui.add(egui::TextEdit::singleline(&mut v.path_typed).hint_text("Path").desired_width(110.0)).on_hover_text("Only the commits that changed this file or folder: src/app.rs, docs/ (Enter)");
        if r.lost_focus() && v.path_typed.trim() != v.filter.path {
            v.filter.path = v.path_typed.trim().trim_start_matches("./").to_string();
            changed = true;
        }
    }).inner);
    if changed {
        v.commit = None;
        v.scroll_to = true;
        v.show(log, l.d);
    }
    let shown = v.shown.as_ref()?;
    // the selected one, else the first
    let mut sel = v.commit.as_ref().and_then(|h| shown.list.iter().position(|&i| log.commits[i].hash == *h)).unwrap_or(0);
    let mut ui = part(ui, body, "rows");
    if shown.list.is_empty() {
        v.commit = None;
        let reading = !v.filter.path.is_empty() && shown.paths.is_none();
        empty(&mut ui, if reading { "Reading…" } else if log.commits.is_empty() { "No commit yet" } else { "No commits match these filters" }, pal);
        return None;
    }
    let mut moved = false;
    if l.keys && v.keys {
        let page = ((body.height() / ROW) as usize).saturating_sub(1).max(1);
        let last = shown.list.len() - 1;
        let steps = [(Key::ArrowDown, 1), (Key::PageDown, page as isize), (Key::End, isize::MAX), (Key::ArrowUp, -1), (Key::PageUp, -(page as isize)), (Key::Home, isize::MIN)];
        ui.input_mut(|i| {
            for (key, by) in steps {
                for _ in 0..i.count_and_consume_key(Modifiers::NONE, key) {
                    sel = sel.saturating_add_signed(by).min(last);
                    moved = true;
                    v.open_first = false;
                }
            }
            v.open_first |= i.consume_key(Modifiers::NONE, Key::Enter);
        });
    }
    let now = jiff::ZonedDateTime::now();
    let mut area = egui::ScrollArea::vertical().id_salt("commits").auto_shrink([false, false]);
    if moved || std::mem::take(&mut v.scroll_to) {
        // brought into view, and no further than needed
        let id = ui.make_persistent_id(egui::Id::unique("commits at"));
        let at: f32 = ui.data(|d| d.get_temp(id)).unwrap_or(0.0);
        let y = sel as f32 * ROW;
        area = area.vertical_scroll_offset(at.clamp((y + ROW - body.height()).max(0.0), y));
    }
    ui.spacing_mut().item_spacing.y = 0.0;
    let w = body.width();
    // the columns, those there is room for
    let (hash_w, date_w, author_w) = (if w > 560.0 { 74.0 } else { 0.0 }, if w > 380.0 { 128.0 } else { 0.0 }, if w > 470.0 { 128.0 } else { 0.0 });
    let mut clicked = None;
    let mut ask = None;
    let of = v.patch_of(l.d);
    let out = area.show_rows(&mut ui, ROW, shown.list.len() + usize::from(log.more), |ui, range| {
        for n in range {
            let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
            let Some(&i) = shown.list.get(n) else {
                let t = format!("Only the newest {} commits are shown", crate::git::COMMITS);
                cut(ui.painter(), rect.center(), Align2::CENTER_CENTER, &t, FontId::proportional(12.0), pal.fg_dim, rect.width());
                continue;
            };
            let c = &log.commits[i];
            let on = n == sel || v.picked.contains(&c.hash);
            if on || r.hovered() {
                ui.painter().rect_filled(rect, 0.0, if on { SELECTED } else { alpha(pal.fg_strong, 0.04) });
            }
            let head = log.head.as_ref() == Some(&c.hash);
            let x = match shown.rows.as_ref().map(|r| &r[n]) {
                Some(row) => lanes(ui.painter(), rect, row, head),
                None => {
                    ui.painter().circle_filled(pos2(rect.left() + 11.0, rect.center().y), 4.0, pal.fg_dim);
                    rect.left() + 22.0
                }
            };
            let y = rect.center().y;
            let text = rect.right() - hash_w - date_w - author_w;
            // the labels end where the author starts, and leave the subject half of the row
            let mut left = text;
            if let Some(labels) = shown.labels.get(&i) {
                let room = (text - x) * 0.65;
                let small = FontId::proportional(11.5);
                let mut fit = vec![];
                let mut used = 0.0;
                for (k, (name, c)) in labels.iter().enumerate() {
                    let mut job = egui::text::LayoutJob::simple_singleline(name.clone(), small.clone(), *c);
                    job.wrap = egui::text::TextWrapping::truncate_at_width((room - used - 24.0).max(0.0));
                    let g = ui.painter().layout_job(job);
                    let w = g.size().x + 26.0;
                    if (used + w > room && k > 0) || k == 3 {
                        let more = ui.painter().layout_no_wrap(format!("+{}", labels.len() - k), small.clone(), pal.fg_muted);
                        used += more.size().x + 12.0;
                        fit.push((more, pal.fg_muted, false));
                        break;
                    }
                    used += w + 4.0;
                    fit.push((g, *c, true));
                }
                left = text - used - 4.0;
                let mut x = left + 4.0;
                for (g, c, tag) in fit {
                    let w = g.size().x + if tag { 26.0 } else { 12.0 };
                    let pill = Rect::from_min_size(pos2(x, y - 9.0), vec2(w, 18.0));
                    ui.painter().rect_filled(pill, 5.0, pal.sel_off.gamma_multiply(0.75));
                    if tag {
                        toolwin::paint(ui.painter(), Glyph::Tag, pos2(x + 11.0, y), 10.0, c);
                    }
                    ui.painter().galley(pos2(x + if tag { 20.0 } else { 6.0 }, y - g.size().y / 2.0), g, c);
                    x += w + 4.0;
                }
            }
            let merge = c.parents.len() > 1;
            let tc = if on { pal.fg_strong } else if merge { pal.fg_dim } else { pal.fg };
            cut(ui.painter(), pos2(x + 4.0, y), Align2::LEFT_CENTER, &c.subject, FontId::proportional(13.0), tc, left - x - 10.0);
            let small = FontId::proportional(12.5);
            if author_w > 0.0 {
                cut(ui.painter(), pos2(text + 10.0, y), Align2::LEFT_CENTER, &c.author, small.clone(), pal.fg_muted, author_w - 14.0);
            }
            if date_w > 0.0 {
                cut(ui.painter(), pos2(text + author_w + 10.0, y), Align2::LEFT_CENTER, &when(c.time, &now), small, pal.fg_muted, date_w - 12.0);
            }
            if hash_w > 0.0 {
                cut(ui.painter(), pos2(rect.right() - hash_w + 6.0, y), Align2::LEFT_CENTER, short(&c.hash), theme::mono(12.0), pal.fg_dim, hash_w);
            }
            r.widget_info(|| egui::WidgetInfo::selected(egui::Role::ListItem, true, on, &c.subject));
            // a right click on one of those picked is about them all
            if r.clicked() || (r.secondary_clicked() && !on) {
                clicked = Some((n, r.clicked()));
                v.open_first = r.double_clicked();
            }
            r.context_menu(|ui| {
                if ui.button("Copy hash").clicked() {
                    ui.ctx().copy_text(c.hash.clone());
                    ui.close();
                }
                if ui.button("Copy message").clicked() {
                    ui.ctx().copy_text(format!("{}\n\n{}", c.subject, c.body).trim_end().to_string());
                    ui.close();
                }
                let label = match &of {
                    Some((of @ PatchOf::Commits(list), _)) if list.len() > 1 => format!("Create Patch from {}…", what(of)),
                    _ => "Create Patch…".into(),
                };
                if ui.add_enabled(of.is_some() && l.busy.is_none(), egui::Button::new(label)).on_disabled_hover_text("A merge has no patch of its own: pick its commits").clicked() {
                    ask = of.clone().map(|(of, name)| Ask::Patch(of, name));
                    ui.close();
                }
            });
        }
    });
    let id = ui.make_persistent_id(egui::Id::unique("commits at"));
    ui.data_mut(|d| d.insert_temp(id, out.state.clamped_offset().y));
    if moved {
        v.picked.clear();
        v.anchor = None;
    }
    let list: Vec<&str> = shown.list.iter().map(|&i| log.commits[i].hash.as_str()).collect();
    let first = list[sel].to_string();
    if let Some((n, left)) = clicked {
        let m = ui.input(|i| i.modifiers);
        v.commit = Some(first);
        v.pick(&list, n, left && m.command, left && m.shift);
        ui.ctx().request_repaint(); // the reader is told by the next frame's tick
        v.keys = true;
        ui.memory_mut(|m| m.stop_text_input()); // the terminal lets the arrows go
    } else if ui.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| !body.contains(p))) {
        v.keys = false;
    }
    if clicked.is_none() && v.commit.as_deref() != Some(list[sel]) {
        v.commit = Some(list[sel].to_string());
        ui.ctx().request_repaint();
    }
    ask
}

fn short(hash: &str) -> &str {
    hash.get(..8).unwrap_or(hash)
}

/// A commit's part of the graph; where its text starts.
fn lanes(p: &egui::Painter, rect: Rect, row: &graph::Row, head: bool) -> f32 {
    /// lanes drawn; the rest is cut
    const MOST: usize = 14;
    let x = |k: usize| rect.left() + 11.0 + k as f32 * LANE;
    let end = x(row.width.min(MOST)) - 2.0;
    let p = p.with_clip_rect(p.clip_rect().intersect(Rect::from_min_max(rect.min, pos2(end, rect.bottom()))));
    let mid = pos2(x(row.at), rect.center().y);
    let line = |a: Pos2, b: Pos2, c: usize| {
        p.line_segment([a, b], Stroke::new(1.8, LANES[c % LANES.len()]));
    };
    for (k, l) in row.before.iter().enumerate() {
        if let Some((ends, c)) = *l {
            line(pos2(x(k), rect.top()), if ends { mid } else { pos2(x(k), rect.bottom()) }, c);
        }
    }
    for &(k, c) in &row.to {
        line(mid, pos2(x(k), rect.bottom()), c);
    }
    let c = LANES[row.colour % LANES.len()];
    if head {
        p.circle(mid, 5.5, SELECTED, Stroke::new(1.6, c));
        p.circle_filled(mid, 2.6, c);
    } else {
        p.circle_filled(mid, 4.0, c);
    }
    end
}

fn details(ui: &mut egui::Ui, l: &Look, v: &mut GitView) -> Option<Ask> {
    let pal = l.pal;
    let log = l.d.log.as_ref()?;
    let i = log.commits.iter().position(|c| Some(&c.hash) == v.commit.as_ref())?;
    let c = &log.commits[i];
    let r = ui.max_rect();
    // the files over the message, or beside it where it is low
    let (files_at, about_at) = if r.width() >= 400.0 && r.width() > r.height() * 1.5 {
        let mid = r.left() + (r.width() * 0.5).round();
        ui.painter().vline(mid, r.y_range(), Stroke::new(1.0, pal.border));
        (Rect::from_min_max(r.min, pos2(mid, r.bottom())), Rect::from_min_max(pos2(mid + 1.0, r.top()), r.max))
    } else {
        let mid = r.top() + (r.height() * 0.55).round();
        ui.painter().hline(r.x_range(), mid, Stroke::new(1.0, pal.border));
        (Rect::from_min_max(r.min, pos2(r.right(), mid)), Rect::from_min_max(pos2(r.left(), mid + 1.0), r.max))
    };
    let mut ask = None;
    let mut top = part(ui, files_at, "files");
    if let Some((_, files)) = l.d.files.as_ref().filter(|(h, _)| *h == c.hash) {
        let (head, _) = top.allocate_exact_size(vec2(files_at.width(), 28.0), Sense::hover());
        let n = files.len();
        cut(top.painter(), pos2(head.left() + 10.0, head.center().y + 2.0), Align2::LEFT_CENTER, &format!("{n} file{} changed", s(n)), FontId::proportional(13.0), pal.fg_muted, files_at.width() - 20.0);
        let open = l.open.and_then(|o| matches!(o, DiffOf::Commit { hash, .. } if *hash == c.hash).then(|| o.file().path.as_str()));
        let nodes = tree(files.iter(), 0, "", &v.closed);
        match file_rows(&mut top, "commit files", &nodes, &v.closed, open, None, pal) {
            Some(Hit::File(f)) => ask = Some(Ask::Open(DiffOf::Commit { hash: c.hash.clone(), file: f.clone() })),
            Some(Hit::Fold(id)) => fold(&mut v.closed, id),
            Some(Hit::History(p)) => filter_path(v, p),
            _ => {}
        }
    }
    let mut low = part(ui, about_at, "about");
    egui::ScrollArea::vertical().id_salt(("about", &c.hash)).auto_shrink([false, false]).show(&mut low, |ui| {
        egui::Frame::new().inner_margin(egui::Margin::symmetric(14, 12)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 5.0;
            let say = |ui: &mut egui::Ui, t: String, size: f32, c: Color32| ui.add(egui::Label::new(egui::RichText::new(t).size(size).color(c)).wrap().selectable(true));
            say(ui, c.subject.clone(), 14.0, pal.fg_strong);
            if !c.body.is_empty() {
                say(ui, reflow(&c.body), 12.5, pal.fg);
            }
            ui.add_space(2.0);
            say(ui, format!("{} {} <{}>", short(&c.hash), c.author, c.email), 12.5, pal.fg_muted);
            say(ui, when(c.time, &jiff::ZonedDateTime::now()), 12.5, pal.fg_muted);
            if c.parents.len() > 1 {
                say(ui, format!("Merge of {}", c.parents.iter().map(|p| short(p)).collect::<Vec<_>>().join(" and ")), 12.5, pal.fg_muted);
            }
            let Some(shown) = &mut v.shown else { return };
            if shown.held.as_ref().is_none_or(|h| h.0 != i) {
                let by = graph::index(&log.commits);
                let held = graph::holders(&log.commits, &by, i);
                let on = log.refs.iter().filter(|r| r.kind != RefKind::Tag && by.get(r.hash.as_str()).is_some_and(|&k| held[k]));
                shown.held = Some((i, on.map(|r| r.name.clone()).collect()));
            }
            let on = shown.held.as_ref().map_or(&[][..], |h| &h.1);
            let more = if on.len() > 6 { "…" } else { "" };
            if !on.is_empty() {
                say(ui, format!("In {} branch{}: {}{more}", on.len(), if on.len() == 1 { "" } else { "es" }, on[..on.len().min(6)].join(", ")), 12.5, pal.fg_muted);
            }
        });
    });
    ask
}

/// A message wrapped by hand at some column, its paragraphs whole again: a narrow column wraps them itself. Lists, code
/// and lines that end early by choice stay as they are.
fn reflow(body: &str) -> String {
    let mut out = String::new();
    let mut before = 0;
    for line in body.lines() {
        let text = line.trim_start();
        let word = text.split(' ').next().unwrap_or("");
        let item = ["-", "*", "•", "#", ">", "|", "```"].contains(&word) || word.strip_suffix(['.', ')']).is_some_and(|n| n.parse::<u32>().is_ok());
        let code = line.starts_with("    ") || line.starts_with('\t');
        // it didn't fit on the line before
        if before > 0 && !text.is_empty() && !item && !code && before + 1 + word.chars().count() > 64 {
            out.push(' ');
            out.push_str(text);
        } else {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(line);
        }
        before = line.chars().count();
    }
    out
}

/// The files in the order the tree lists them (folders first, the unversioned ones last).
fn listed(files: &[File]) -> Vec<File> {
    let none = HashSet::new();
    let part = |new: bool| files.iter().filter(move |f| (f.change == Change::Untracked) == new);
    let nodes = tree(part(false), 0, "", &none).into_iter().chain(tree(part(true), 0, "", &none));
    nodes.filter_map(|n| if let Node::File { file, .. } = n { Some(file.clone()) } else { None }).collect()
}

fn fold(closed: &mut HashSet<String>, id: String) {
    if !closed.remove(&id) {
        closed.insert(id);
    }
}

/// The log of one file or folder.
fn filter_path(v: &mut GitView, path: String) {
    v.local = false;
    v.filter = Filter { path: path.clone(), ..Filter::default() };
    v.path_typed = path;
    v.commit = None;
}

// ---------------------------------------------------------------- local changes

fn local(ui: &mut egui::Ui, area: Rect, l: &Look, log: &Log, v: &mut GitView, cols: &mut Cols) -> (Option<Ask>, bool) {
    let pal = l.pal;
    let Some(now) = &l.d.local else {
        empty(&mut part(ui, area, "note"), l.d.err.as_deref().unwrap_or("Reading…"), pal);
        return (None, false);
    };
    match (now.merging, &v.merge_message) {
        (true, None) => {
            if v.message.is_empty() {
                v.message = now.message.clone();
            }
            v.merge_message = Some(now.message.clone());
        }
        // over, committed or aborted elsewhere: its message isn't the next commit's
        (false, Some(m)) => {
            if v.message == *m {
                v.message.clear();
            }
            v.merge_message = None;
        }
        _ => {}
    }
    // the message is right of the files, or under them
    let wide = area.width() >= WIDE;
    let (list, edge, side) = if wide {
        let x = area.right() - width(cols.message, (area.width() * 0.38).max(320.0), area.width());
        (Rect::from_min_max(area.min, pos2(x, area.bottom())), Rect::from_min_max(pos2(x, area.top()), pos2(x + 1.0, area.bottom())), Rect::from_min_max(pos2(x + 1.0, area.top()), area.max))
    } else {
        // room for what git said, when a commit failed
        let y = area.bottom() - height(cols.message_h, if v.failed.is_some() { 300.0 } else { 200.0 }, area.height());
        (Rect::from_min_max(area.min, pos2(area.right(), y)), Rect::from_min_max(pos2(area.left(), y), pos2(area.right(), y + 1.0)), Rect::from_min_max(pos2(area.left(), y + 1.0), area.max))
    };
    let mut ask = None;
    let mut files = part(ui, list, "local files");
    if now.files.is_empty() {
        empty(&mut files, "Nothing has changed since the last commit", pal);
    } else {
        let mut nodes = vec![];
        for (id, name, new) in [("changes:", "Changes", false), ("new:", "Unversioned Files", true)] {
            let of: Vec<&File> = now.files.iter().filter(|f| (f.change == Change::Untracked) == new).collect();
            if of.is_empty() {
                continue;
            }
            nodes.push(Node::Dir { id: id.into(), name: name.into(), depth: 0, files: of.clone() });
            if !v.closed.contains(id) {
                nodes.extend(tree(of.into_iter(), 1, id, &v.closed));
            }
        }
        let open = l.open.and_then(|o| matches!(o, DiffOf::Local { .. }).then(|| o.file().path.as_str()));
        let tick = |f: &File| match (f.change, v.ticked(f)) {
            (Change::Conflict, _) => Tick::Never,
            (_, true) => Tick::On,
            (_, false) => Tick::Off,
        };
        files.add_space(4.0);
        match file_rows(&mut files, "local files", &nodes, &v.closed, open, Some(&tick), pal) {
            Some(Hit::File(f)) => ask = Some(Ask::Open(DiffOf::Local { file: f.clone() })),
            Some(Hit::Fold(id)) => fold(&mut v.closed, id),
            Some(Hit::Tick(files, on)) => v.ticks.extend(files.into_iter().filter(|f| f.change != Change::Conflict).map(|f| (f.path.clone(), on))),
            Some(Hit::History(p)) => filter_path(v, p),
            Some(Hit::Patch) => ask = v.patch_of(l.d).map(|(of, name)| Ask::Patch(of, name)),
            None => {}
        }
    }
    let side = side.shrink2(vec2(12.0, 10.0));
    let mut m = part(ui, side.expand(2.0), "message");
    let (commit, written) = message(&mut m, side, l, log, now, v);
    ask = commit.or(ask);
    let (at, done) = toolwin::bar(ui, egui::Id::unique(("git message", wide)), edge, !wide, pal);
    match at {
        Some(x) if wide => cols.message = width((area.right() - x).max(1.0), 0.0, area.width()),
        Some(y) => cols.message_h = height((area.bottom() - y).max(1.0), 0.0, area.height()),
        None => {}
    }
    (ask, done || written)
}

/// The commit message and its buttons; whether a message was just written (the field was left), to be kept.
fn message(ui: &mut egui::Ui, area: Rect, l: &Look, log: &Log, now: &Local, v: &mut GitView) -> (Option<Ask>, bool) {
    let pal = l.pal;
    let files: Vec<File> = now.files.iter().filter(|f| v.ticked(f)).cloned().collect();
    let conflicts = now.files.iter().any(|f| f.change == Change::Conflict);
    let low = Rect::from_min_max(pos2(area.left(), area.bottom() - 28.0), area.max);
    let mut top = low.top() - 10.0;
    // what is in the way, or what happens beyond the files ticked
    let note = if conflicts {
        Some("Resolve the conflicts first: ask Claude, or in the Terminal")
    } else if now.merging {
        Some("A merge is being made: all of its changes are committed")
    } else {
        None
    };
    if let Some(n) = note {
        let h = cut(ui.painter(), pos2(area.left(), top - 8.0), Align2::LEFT_CENTER, n, FontId::proportional(12.0), pal.wait, area.width());
        top -= if h > 0.0 { 24.0 } else { 0.0 };
    }
    if let Some(why) = v.failed.clone() {
        let h = (area.height() * 0.45).min(150.0);
        let r = Rect::from_min_max(pos2(area.left(), top - h), pos2(area.right(), top));
        ui.painter().rect(r, 6.0, alpha(pal.danger, 0.08), Stroke::new(1.0, alpha(pal.danger, 0.4)), egui::StrokeKind::Inside);
        let mut c = part(ui, r.shrink2(vec2(10.0, 8.0)), "failed");
        egui::ScrollArea::vertical().id_salt("failed").auto_shrink([false, false]).show(&mut c, |ui| {
            ui.set_width(ui.available_width() - 24.0);
            ui.add(egui::Label::new(egui::RichText::new(&why).font(theme::mono(12.0)).color(pal.fg)).wrap().selectable(true));
        });
        let mut x = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_size(pos2(r.right() - 30.0, r.top() + 4.0), vec2(26.0, 26.0))).id_salt("failed x"));
        if toolwin::button(&mut x, Glyph::Close, "Dismiss", true, false, pal).clicked() {
            v.failed = None;
        }
        top = r.top() - 8.0;
    }
    let box_ = Rect::from_min_max(area.min, pos2(area.right(), top.max(area.top() + 30.0)));
    let mut m = part(ui, box_, "text");
    // each repo's its own: what ⌘Z undoes goes by the id
    let id = ui.make_persistent_id(("commit message", &l.d.root));
    let enter = ui.memory(|m| m.has_focus(id)) && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Enter));
    let te = egui::TextEdit::multiline(&mut v.message).id(id).hint_text("Commit Message").desired_width(f32::INFINITY).desired_rows(1).margin(egui::Margin::symmetric(10, 8));
    let out = egui::ScrollArea::vertical().id_salt("message").auto_shrink([false, false]).show(&mut m, |ui| ui.add_sized(vec2(ui.available_width(), box_.height()), te));
    let written = out.inner.lost_focus();

    let why = if l.busy.is_some() {
        "Git is busy"
    } else if conflicts {
        "There are conflicts left to resolve"
    } else if files.is_empty() && !now.merging {
        "Tick the files to commit"
    } else if v.message.trim().is_empty() {
        "Write a message first"
    } else {
        ""
    };
    let mut ask = None;
    let mut b = ui.new_child(egui::UiBuilder::new().max_rect(low).id_salt("buttons").layout(egui::Layout::left_to_right(egui::Align::Center)));
    b.spacing_mut().item_spacing.x = 8.0;
    let n = files.len();
    let commit = crate::app::cta(&b, pal, "Commit").min_size(vec2(78.0, 28.0));
    let tip = if now.merging { "Commit the merge".to_string() } else { format!("Commit {n} file{}", s(n)) };
    let key = if cfg!(target_os = "macos") { "⌘Enter" } else { "Ctrl+Enter" };
    let go = (enter && why.is_empty()) | b.add_enabled(why.is_empty(), commit).on_hover_text(format!("{tip} ({key})")).on_disabled_hover_text(why).clicked();
    let push = b.add_enabled(why.is_empty(), crate::app::plain(pal, "Commit and Push…").min_size(vec2(0.0, 28.0))).on_hover_text(format!("{tip}, then show what a push would send")).on_disabled_hover_text(why).clicked();
    if go || push {
        ask = Some(Ask::Commit(ToCommit { files, merging: now.merging, message: v.message.clone() }, push));
    }
    let to = log.branch.as_deref().map_or("no branch (detached HEAD)".into(), |b| format!("to {b}"));
    let left = b.min_rect().right() + 10.0;
    if low.right() - left > 40.0 {
        cut(ui.painter(), low.right_center(), Align2::RIGHT_CENTER, &to, FontId::proportional(12.5), pal.fg_dim, low.right() - left);
    }
    (ask, written)
}

// ---------------------------------------------------------------- a file's diff

/// A patch, and the two sides made of it.
struct Read {
    patch: Arc<Result<Patch, String>>,
    diff: Diff,
}

/// A file's diff in place of the session's terminal, until closed; `front`: it, not Claude's terminal, is shown.
pub struct DiffView {
    pub root: String,
    pub of: DiffOf,
    pub front: bool,
    read: Option<Read>,
    /// a .md file drawn, in place of its diff; and the text it is drawn from
    pub page: bool,
    drawn: Option<(Arc<Result<Patch, String>>, Md)>,
    /// scrolled sideways, px
    x: f32,
    y: f32,
    jump: Option<Jump>,
    armed: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Jump {
    First,
    Next,
    Previous,
}

/// the same file on the same sides, whatever its counts are now
fn same(a: &DiffOf, b: &DiffOf) -> bool {
    match (a, b) {
        (DiffOf::Commit { hash: h, file: f }, DiffOf::Commit { hash, file }) => h == hash && f.path == file.path,
        (DiffOf::Local { file: f }, DiffOf::Local { file }) => f.path == file.path,
        _ => false,
    }
}

const LINE: f32 = 20.0;
/// between the two sides, and the line numbers' part of it on each
const MID: f32 = 128.0;
const NUMBERS: f32 = 42.0;

impl DiffView {
    pub fn new(root: String, of: DiffOf) -> DiffView {
        DiffView { root, of, front: true, read: None, page: false, drawn: None, x: 0.0, y: 0.0, jump: Some(Jump::First), armed: false }
    }

    /// The file is asked for whole: to be drawn.
    pub fn wants_page(&self) -> bool {
        self.page && md::is_page(&self.of.file().path)
    }

    /// Its tab beside Claude's: "app.rs (8873dd86)".
    fn name(&self) -> (String, String) {
        let name = self.of.file().path.rsplit('/').next().unwrap_or("").to_string();
        match &self.of {
            DiffOf::Commit { hash, .. } => (name, format!("({})", short(hash))),
            DiffOf::Local { .. } => (name, "(Local Changes)".into()),
        }
    }

    /// The files it steps through, as the window lists them.
    fn files(&self, d: &Data) -> Vec<File> {
        if d.root.as_ref() != Some(&self.root) {
            return vec![]; // another repo is shown below it
        }
        let list = match &self.of {
            DiffOf::Commit { hash, .. } => d.files.as_ref().filter(|(h, _)| h == hash).map(|(_, f)| f.to_vec()),
            DiffOf::Local { .. } => d.local.as_ref().map(|l| l.files.clone()),
        };
        listed(&list.unwrap_or_default())
    }

    fn step(&mut self, file: File) {
        let of = match &self.of {
            DiffOf::Commit { hash, .. } => DiffOf::Commit { hash: hash.clone(), file },
            DiffOf::Local { .. } => DiffOf::Local { file },
        };
        *self = DiffView { front: self.front, page: self.page, ..DiffView::new(std::mem::take(&mut self.root), of) };
    }

    /// Takes the newest patch of its file.
    fn take(&mut self, d: &Data) {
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

/// The tabs over the session's terminal while a diff is open; true: the diff is closed.
pub fn strip(ui: &mut egui::Ui, v: &mut DiffView, pal: &Palette) -> bool {
    ui.spacing_mut().item_spacing.x = 0.0;
    let mut close = false;
    ui.horizontal_centered(|ui| {
        if toolwin::tab(ui, "Claude", Some(Glyph::Terminal), "", !v.front, false, pal).0.clicked() {
            v.front = false;
        }
        let (name, of) = v.name();
        let (r, x) = toolwin::tab(ui, &name, Some(Glyph::File), &of, v.front, true, pal);
        if r.clicked() {
            v.front = true;
        }
        close = x;
    });
    close
}

/// The diff drawn; true: Esc closed it.
pub fn diff_pane(ui: &mut egui::Ui, v: &mut DiffView, d: &Data, pal: &Palette, free: bool) -> bool {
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
        match v.drawn.as_mut().map(|(t, md)| (&**t, md)) {
            None => empty(&mut p, "Reading…", pal),
            Some((Ok(Patch::Text(t)), md)) => md.page(&mut p, "page", t, &dir, 14.0, pal),
            Some((Ok(Patch::Binary), _)) => empty(&mut p, "A binary file", pal),
            Some((Ok(Patch::Large), _)) => empty(&mut p, "Too large to show (over 4 MB)", pal),
            Some((Err(e), _)) => empty(&mut p, e, pal),
        }
        if let Some(f) = next {
            v.step(f);
            ui.ctx().request_repaint();
        }
        return crate::app::esc_release(ui, &mut v.armed, free);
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
    crate::app::esc_release(ui, &mut v.armed, free)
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
fn job(l: &Line, lang: Lang, font: &FontId, pal: &Palette) -> egui::text::LayoutJob {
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

/// The repo and its branch, for the status bar; true: clicked.
pub fn status(ui: &mut egui::Ui, d: &Data, on: bool, pal: &Palette) -> Option<egui::Response> {
    let root = d.root.as_ref()?;
    let name = root.rsplit('/').next().unwrap_or(root);
    let t = d.branch.as_ref().map_or(name.to_string(), |b| format!("{name} · {b}"));
    let g = ui.painter().layout_no_wrap(t, FontId::proportional(11.5), pal.fg_muted);
    let (rect, r) = ui.allocate_exact_size(vec2(g.size().x + 26.0, 20.0), Sense::click());
    if on || r.hovered() {
        ui.painter().rect_filled(rect, CornerRadius::same(5), if on { pal.bg_input } else { alpha(pal.fg_strong, 0.05) });
    }
    toolwin::paint(ui.painter(), Glyph::Branch, pos2(rect.left() + 11.0, rect.center().y), 12.0, pal.fg_muted);
    ui.painter().galley(pos2(rect.left() + 21.0, rect.center().y - g.size().y / 2.0), g, pal.fg_muted);
    let tip = format!("{}: its branches", cs::tilde(root));
    Some(if on { r } else { r.on_hover_text(tip) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::Ref;
    use crate::git::tests::file;
    use egui::{Event, Modifiers as M, PointerButton};

    fn commit(hash: &str, parents: &[&str], author: &str, time: i64, subject: &str) -> Commit {
        let parents = parents.iter().map(|p| p.to_string()).collect();
        Commit { hash: hash.into(), parents, author: author.into(), email: "a@b".into(), time, subject: subject.into(), body: String::new() }
    }

    fn at(kind: RefKind, name: &str, hash: &str, upstream: Option<&str>) -> Ref {
        Ref { kind, name: name.into(), hash: hash.into(), upstream: upstream.map(String::from), ahead: 0, behind: 0 }
    }

    /// main: a merge of `side` (cccc) on dddd
    fn data() -> Data {
        let now = jiff::Timestamp::now().as_second();
        let commits = vec![
            commit("aaaa1111", &["bbbb1111", "cccc1111"], "Ann", now - 60, "Merge side"),
            commit("cccc1111", &["dddd1111"], "Bob", now - 120, "Fix the parser"),
            commit("bbbb1111", &["dddd1111"], "Ann", now - 3 * 86400, "Add a test"),
            commit("dddd1111", &[], "Ann", now - 40 * 86400, "First"),
        ];
        let refs = vec![at(RefKind::Local, "main", "aaaa1111", Some("origin/main")), at(RefKind::Local, "side/x", "cccc1111", None), at(RefKind::Remote, "origin/main", "aaaa1111", None), at(RefKind::Tag, "v1", "dddd1111", None)];
        let log = Log { head: Some("aaaa1111".into()), branch: Some("main".into()), refs, commits, more: false };
        let files = vec![file("src/app.rs", Change::Modified), file("src/new.rs", Change::Added), file("README.md", Change::Modified)];
        Data { tab: 1, repos: vec!["/r/app".into()], root: Some("/r/app".into()), branch: Some("main".into()), log: Some(Arc::new(log)), files: Some(("aaaa1111".into(), Arc::new(files))), ..Default::default() }
    }

    fn changes(files: Vec<File>, merging: bool, message: &str) -> Option<Arc<Local>> {
        Some(Arc::new(Local { files, merging, message: message.into() }))
    }

    /// The window on a context of its own.
    struct Screen {
        ctx: egui::Context,
        d: Data,
        v: GitView,
        cols: Cols,
        texts: Vec<(String, Rect)>,
        time: f64,
        size: egui::Vec2,
    }

    impl Screen {
        fn new(d: Data) -> Screen {
            let ctx = egui::Context::default();
            theme::install_fonts(&ctx, None);
            let mut s = Screen { ctx, d, v: GitView::default(), cols: Cols::default(), texts: vec![], time: 0.0, size: vec2(1400.0, 600.0) };
            s.frame(vec![]);
            s.frame(vec![]);
            s
        }

        fn draw(&mut self, events: Vec<Event>, f: &mut dyn FnMut(&mut egui::Ui, &Data, &mut GitView, &mut Cols)) {
            let screen = Rect::from_min_size(Pos2::ZERO, self.size);
            self.time += 1.0 / 60.0;
            let input = egui::RawInput { screen_rect: Some(screen), time: Some(self.time), events, focused: true, ..Default::default() };
            let mut out = self.ctx.clone().run_ui(input, |ui| f(ui, &self.d, &mut self.v, &mut self.cols));
            out.textures_delta.clear();
            self.texts.clear();
            fn texts(s: &egui::Shape, clip: Rect, to: &mut Vec<(String, Rect)>) {
                match s {
                    egui::Shape::Text(t) if clip.intersects(t.visual_bounding_rect()) => to.push((t.galley.job.text.to_string(), t.visual_bounding_rect())),
                    egui::Shape::Vec(v) => v.iter().for_each(|s| texts(s, clip, to)),
                    _ => {}
                }
            }
            for s in &out.shapes {
                texts(&s.shape, s.clip_rect, &mut self.texts);
            }
        }

        fn frame(&mut self, events: Vec<Event>) -> Option<Ask> {
            let mut ask = None;
            let pal = Palette::default();
            self.draw(events, &mut |ui, d, v, cols| {
                let keys = ui.memory(|m| m.focused().is_none());
                ask = window(ui, ui.max_rect(), &Look { d, open: None, busy: None, pal: &pal, keys }, v, cols).0;
            });
            ask
        }

        fn has(&self, text: &str) -> bool {
            self.texts.iter().any(|t| t.0 == text)
        }

        fn at(&self, text: &str) -> Pos2 {
            self.texts.iter().find(|t| t.0 == text).unwrap_or_else(|| panic!("{text:?} isn't drawn: {:?}", self.texts.iter().map(|t| &t.0).collect::<Vec<_>>())).1.center()
        }

        fn click(&mut self, pos: Pos2) -> Option<Ask> {
            let button = |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: M::NONE };
            let a = self.frame(vec![Event::PointerMoved(pos), button(true)]);
            let b = self.frame(vec![button(false)]);
            let c = self.frame(vec![]);
            a.or(b).or(c)
        }

        fn key(&mut self, modifiers: M, key: Key) -> Option<Ask> {
            self.frame(vec![Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }])
        }
    }

    #[test]
    fn a_click_on_a_file_opens_its_diff() {
        let mut s = Screen::new(data());
        assert_eq!(s.v.wants_commit().as_deref(), Some("aaaa1111"), "the newest one is picked");
        let at = s.at("new.rs");
        assert_eq!(s.click(at), Some(Ask::Open(DiffOf::Commit { hash: "aaaa1111".into(), file: file("src/new.rs", Change::Added) })));
        // another commit: its files are asked for, and those of the first one aren't shown as its
        let at = s.at("Fix the parser");
        assert_eq!(s.click(at), None);
        assert_eq!(s.v.wants_commit().as_deref(), Some("cccc1111"));
        assert!(!s.has("new.rs"));
        // ↓ goes on from it, Enter opens its first file once they are in
        s.key(M::NONE, Key::ArrowDown);
        assert_eq!(s.v.wants_commit().as_deref(), Some("bbbb1111"));
        assert_eq!(s.key(M::NONE, Key::Enter), None);
        s.d.files = Some(("bbbb1111".into(), Arc::new(vec![file("t.rs", Change::Added)])));
        assert_eq!(s.frame(vec![]), Some(Ask::Open(DiffOf::Commit { hash: "bbbb1111".into(), file: file("t.rs", Change::Added) })));
        assert_eq!(s.frame(vec![]), None, "once");
        // a folder folds
        s.d.files = Some(("bbbb1111".into(), Arc::new(vec![file("a/b/t.rs", Change::Added), file("a/b/u.rs", Change::Added)])));
        s.frame(vec![]);
        let at = s.at("a/b");
        s.click(at);
        assert!(s.has("a/b") && !s.has("t.rs"));
        // a local change
        s.d.local = changes(vec![file("x.rs", Change::Modified)], false, "");
        s.v.local = true;
        s.frame(vec![]);
        let at = s.at("x.rs");
        assert_eq!(s.click(at), Some(Ask::Open(DiffOf::Local { file: file("x.rs", Change::Modified) })));
    }

    #[test]
    fn commits_what_is_ticked() {
        let mut d = data();
        d.local = changes(vec![file("a.rs", Change::Modified), file("b.rs", Change::Deleted), file("new.rs", Change::Untracked)], false, "");
        let mut s = Screen::new(d);
        s.v.local = true;
        s.frame(vec![]);
        s.frame(vec![]);
        let button = s.at("Commit");
        assert_eq!(s.click(button), None, "no message yet");
        // b.rs left out, the new one taken: a click on the box, left of the icon
        for f in ["b.rs", "new.rs"] {
            let r = s.texts.iter().find(|t| t.0 == f).unwrap().1;
            assert_eq!(s.click(pos2(r.left() - 32.0, r.center().y)), None);
        }
        s.v.message = "Two files".into();
        s.frame(vec![]);
        let ask = |push| Ask::Commit(ToCommit { files: vec![file("a.rs", Change::Modified), file("new.rs", Change::Untracked)], merging: false, message: "Two files".into() }, push);
        assert_eq!(s.click(button), Some(ask(false)));
        let push = s.at("Commit and Push…");
        assert_eq!(s.click(push), Some(ask(true)));
        // from the message with the keyboard; Enter alone is a line of it
        let field = s.at("Two files");
        s.click(field);
        assert_eq!(s.key(M::COMMAND, Key::Enter), Some(ask(false)));
        assert_eq!(s.v.message, "Two files");
        assert_eq!(s.key(M::NONE, Key::Enter), None);
        assert!(s.v.message.contains('\n'));
        // the message stays until its commit is made, the next one typed meanwhile too
        s.v.committed(&ToCommit { message: "Two files".into(), ..Default::default() });
        assert!(!s.v.message.is_empty());
        let what = ToCommit { files: vec![file("a.rs", Change::Modified)], merging: false, message: s.v.message.clone() };
        s.v.committed(&what);
        assert_eq!(s.v.message, "");
        // b.rs is still left out, after the list was empty for a while too (a stash, and back)
        for files in [vec![], vec![file("a.rs", Change::Modified), file("b.rs", Change::Deleted)]] {
            s.d.local = changes(files, false, "");
            s.frame(vec![]);
        }
        assert!(!s.v.ticked(&file("b.rs", Change::Deleted)));
        // what was committed starts over
        s.v.ticks.insert("a.rs".into(), true);
        s.v.committed(&what);
        assert!(!s.v.ticks.contains_key("a.rs") && s.v.ticks.contains_key("b.rs"), "{:?}", s.v.ticks);
    }

    #[test]
    fn a_merge_ended_elsewhere_takes_its_message_along() {
        let mut s = Screen::new(data());
        s.v.local = true;
        s.d.local = changes(vec![file("a.rs", Change::Modified)], true, "Merge branch 'x'");
        s.frame(vec![]);
        assert_eq!((s.v.message.as_str(), s.v.draft()), ("Merge branch 'x'", None));
        s.d.local = changes(vec![], false, "");
        s.frame(vec![]);
        assert_eq!(s.v.message, "", "it isn't the next commit's");
        // one written by hand stays
        s.d.local = changes(vec![], true, "Merge branch 'x'");
        s.frame(vec![]);
        s.v.message.push_str(" by hand");
        s.d.local = changes(vec![], false, "");
        s.frame(vec![]);
        assert_eq!((s.v.message.as_str(), s.v.draft()), ("Merge branch 'x' by hand", Some("Merge branch 'x' by hand")));
    }

    #[test]
    fn local_changes_that_cannot_be_read_say_why() {
        let mut s = Screen::new(data());
        s.v.local = true;
        s.d.err = Some("fatal: index file corrupt".into());
        s.frame(vec![]);
        assert!(s.has("fatal: index file corrupt"), "{:?}", s.texts);
    }

    #[test]
    fn the_message_is_undone_in_its_own_repo_only() {
        let undo = Event::Key { key: Key::Z, physical_key: None, pressed: true, repeat: false, modifiers: M::COMMAND };
        let mut s = Screen::new(data());
        s.v.local = true;
        s.d.local = changes(vec![file("a.rs", Change::Modified)], false, "");
        s.frame(vec![]);
        let at = s.at("Commit Message");
        s.click(at);
        for t in ["fix", " the", " parser"] {
            s.frame(vec![Event::Text(t.into())]);
            s.time += 3.0;
            s.frame(vec![]);
        }
        assert_eq!(s.v.message, "fix the parser");
        // another repo's window, and an undo in it
        s.v = GitView { local: true, ..Default::default() };
        s.d.root = Some("/r/other".into());
        s.frame(vec![]);
        let at = s.at("Commit Message");
        s.click(at);
        s.frame(vec![undo]);
        assert_eq!(s.v.message, "", "the other repo's text came back");
    }

    #[test]
    fn enter_opens_the_file_listed_first() {
        let mut s = Screen::new(data());
        // as git lists them, and as the tree shows them: folders first
        assert_eq!(s.d.files.as_ref().unwrap().1[0].path, "src/app.rs");
        let files = vec![file("README.md", Change::Modified), file("src/app.rs", Change::Modified)];
        s.d.files = Some(("aaaa1111".into(), Arc::new(files.clone())));
        s.v.commit = Some("aaaa1111".into());
        assert_eq!(s.v.first(&s.d).unwrap().file().path, "src/app.rs");
        s.v.local = true;
        s.d.local = changes(vec![file("a new one", Change::Untracked), files[0].clone(), files[1].clone()], false, "");
        assert_eq!(s.v.first(&s.d).unwrap().file().path, "src/app.rs", "the unversioned ones are listed last");
    }

    #[test]
    fn a_merge_is_committed_whole_and_only_without_conflicts() {
        let mut d = data();
        d.local = changes(vec![file("a.rs", Change::Conflict), file("b.rs", Change::Modified)], true, "Merge branch 'x'");
        let mut s = Screen::new(d);
        s.v.local = true;
        s.frame(vec![]);
        s.frame(vec![]);
        assert_eq!(s.v.message, "Merge branch 'x'", "git's own message to start from");
        let button = s.at("Commit");
        assert_eq!(s.click(button), None, "a conflict is left");
        s.d.local = changes(vec![], true, "Merge branch 'x'");
        s.frame(vec![]);
        assert_eq!(s.click(button), Some(Ask::Commit(ToCommit { files: vec![], merging: true, message: "Merge branch 'x'".into() }, false)));
        // cleared by hand it stays so
        s.v.message.clear();
        s.d.local = changes(vec![file("b.rs", Change::Modified)], true, "Merge branch 'x'");
        s.frame(vec![]);
        assert_eq!(s.v.message, "");
    }

    /// The status bar's list: the branches alone, searched, and one picked by a click or Enter.
    #[test]
    fn the_branch_menu_picks_a_branch() {
        let mut s = Screen::new(data());
        let draw = |s: &mut Screen, events: Vec<Event>, fresh: bool| {
            let mut picked = false;
            s.draw(events, &mut |ui, d, v, _| picked = branch_menu(ui, d, v, fresh, &Palette::default()));
            picked
        };
        let click = |s: &mut Screen, text: &str| {
            let pos = s.at(text);
            let button = |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: M::NONE };
            draw(s, vec![Event::PointerMoved(pos), button(true)], false) | draw(s, vec![button(false)], false)
        };
        let enter = || vec![Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: M::NONE }];
        draw(&mut s, vec![], true);
        draw(&mut s, vec![], false);
        assert!(s.has("main") && s.has("side") && s.has("x") && s.has("Remote") && !s.has("v1") && !s.has("HEAD (Current Branch)"));
        assert!(s.at("main").y < s.at("x").y, "the one checked out first");
        // a folder folds; what is searched for is shown all the same
        assert!(!click(&mut s, "side"));
        draw(&mut s, vec![], false);
        assert!(!s.has("x"));
        draw(&mut s, vec![Event::Text("SIDE".into())], false);
        draw(&mut s, vec![], false);
        assert!(s.has("x") && !s.has("main"), "typed without a click in the field");
        // picked: the log, by it alone
        s.v.local = true;
        s.v.filter = Filter { text: "zzz".into(), path: "src".into(), ..Filter::default() };
        assert!(click(&mut s, "x"));
        assert_eq!((s.v.local, &s.v.filter), (false, &Filter { branch: Some(Only::Ref(RefKind::Local, "side/x".into())), ..Filter::default() }));
        branch_menu_closed(&mut s.v);
        s.frame(vec![]);
        s.frame(vec![]);
        assert!(s.has("Fix the parser") && !s.has("Merge side"));
        // Enter: the first one that matches; none, nothing
        draw(&mut s, vec![], true);
        draw(&mut s, vec![Event::Text("origin".into())], false);
        assert!(draw(&mut s, enter(), false));
        assert_eq!(s.v.filter.branch, Some(Only::Ref(RefKind::Remote, "origin/main".into())));
        draw(&mut s, vec![], true);
        draw(&mut s, vec![Event::Text("nope".into())], false);
        assert!(!draw(&mut s, enter(), false) && s.has("No branch matches"));
        // before git has answered
        s.d.log = None;
        draw(&mut s, vec![], false);
        assert!(s.has("Reading…"));
    }

    /// The column at the right of Claude: one part above the other, everything still there to click.
    #[test]
    fn a_narrow_window_has_its_parts_one_above_the_other() {
        let mut s = Screen::new(data());
        let resize = |s: &mut Screen, w: f32| {
            s.size = vec2(w, 800.0);
            for _ in 0..3 {
                s.frame(vec![]);
            }
        };
        let (commit, file_) = (s.at("First"), s.at("new.rs"));
        assert!(s.has("Remote") && file_.x > commit.x && file_.y < 300.0, "wide: side by side");
        resize(&mut s, 440.0);
        let (commit, file_) = (s.at("First"), s.at("new.rs"));
        assert!(!s.has("Remote") && commit.x < 220.0 && file_.x < 220.0 && file_.y > 400.0, "{commit} {file_}");
        assert_eq!(s.click(file_), Some(Ask::Open(DiffOf::Commit { hash: "aaaa1111".into(), file: file("src/new.rs", Change::Added) })));
        resize(&mut s, 700.0);
        assert!(s.has("Remote") && s.at("new.rs").y > 400.0, "room for the branches too");
        // the line between them drags, and is kept
        let y = 800.0 - 800.0 * 0.42;
        let button = |y: f32, pressed| Event::PointerButton { pos: pos2(300.0, y), button: PointerButton::Primary, pressed, modifiers: M::NONE };
        s.frame(vec![Event::PointerMoved(pos2(300.0, y))]);
        s.frame(vec![button(y, true)]);
        s.frame(vec![Event::PointerMoved(pos2(300.0, 600.0))]);
        s.frame(vec![button(600.0, false)]);
        assert_eq!((s.cols.files_h, s.cols.files), (200.0, 0.0));
        // local changes: the message is under the files
        s.v.local = true;
        s.d.local = changes(vec![file("a.rs", Change::Modified)], false, "");
        resize(&mut s, 440.0);
        let (file_, button) = (s.at("a.rs"), s.at("Commit"));
        assert!(file_.y < 200.0 && button.y > 760.0 && button.x < 100.0, "{file_} {button}");
        assert!(s.has("Commit and Push…"));
    }

    #[test]
    fn picks_commits_for_a_patch() {
        let mut s = Screen::new(data());
        let of = |s: &Screen| match s.v.patch_of(&s.d) {
            Some((PatchOf::Commits(c), name)) => (c.iter().map(|h| h[..4].to_string()).collect::<Vec<_>>().join(" "), name),
            other => panic!("{other:?}"),
        };
        assert_eq!(s.v.patch_of(&s.d), None, "a merge has no patch of its own");
        let click = |s: &mut Screen, text: &str, modifiers: M| {
            let pos = s.at(text);
            let button = |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers };
            for e in [vec![Event::PointerMoved(pos)], vec![Event::ModifiersChanged(modifiers), button(true)], vec![button(false)], vec![Event::ModifiersChanged(M::NONE)]] {
                s.frame(e);
            }
        };
        click(&mut s, "Fix the parser", M::NONE);
        assert_eq!(of(&s), ("cccc".into(), "Fix the parser".into()));
        click(&mut s, "First", M::COMMAND);
        assert_eq!(of(&s), ("cccc dddd".into(), "2 commits Fix the parser".into()), "newest first");
        assert_eq!(s.v.wants_commit().as_deref(), Some("dddd1111"), "the last one clicked is shown");
        click(&mut s, "First", M::COMMAND);
        assert_eq!(of(&s).0, "cccc", "let go");
        // ⇧: all of them from the last one clicked; the merge is left out
        click(&mut s, "Merge side", M::NONE);
        click(&mut s, "Add a test", M::SHIFT);
        assert_eq!(of(&s).0, "cccc bbbb");
        click(&mut s, "First", M::SHIFT);
        assert_eq!(of(&s).0, "cccc bbbb dddd", "from the same one");
        click(&mut s, "First", M::NONE);
        assert_eq!(of(&s).0, "dddd", "it alone");
        // local changes: what is ticked
        s.v.local = true;
        s.d.local = changes(vec![file("a.rs", Change::Modified), file("new.rs", Change::Untracked), file("clash", Change::Conflict)], false, "");
        assert_eq!(s.v.patch_of(&s.d), Some((PatchOf::Local(vec![file("a.rs", Change::Modified)]), "app changes".into())));
        s.v.ticks.insert("a.rs".into(), false);
        assert_eq!(s.v.patch_of(&s.d), None);
    }

    #[test]
    fn filters() {
        let d = data();
        let log = d.log.clone().unwrap();
        let mut v = GitView::default();
        let list = |v: &mut GitView, d: &Data| {
            v.show(&log, d);
            let s = v.shown.as_ref().unwrap();
            (s.list.clone(), s.rows.is_some())
        };
        assert_eq!(list(&mut v, &d), (vec![0, 1, 2, 3], true));
        v.filter.text = "PARSER".into();
        assert_eq!(list(&mut v, &d), (vec![1], false), "the graph's lines would lead nowhere");
        v.filter.text = "dddd".into();
        assert_eq!(list(&mut v, &d).0, [3], "a hash");
        v.filter = Filter { user: Some("Ann".into()), days: Some(7), ..Default::default() };
        assert_eq!(list(&mut v, &d).0, [0, 2]);
        v.filter = Filter { branch: Some(Only::Ref(RefKind::Local, "side/x".into())), ..Default::default() };
        assert_eq!(list(&mut v, &d), (vec![1, 3], true), "a branch keeps its graph");
        v.filter.branch = Some(Only::Ref(RefKind::Local, "gone".into()));
        assert!(list(&mut v, &d).0.is_empty(), "deleted meanwhile");
        // a path: once git said which commits touch it, and for that path only
        v.filter = Filter { path: "src/".into(), ..Default::default() };
        assert!(list(&mut v, &d).0.is_empty());
        let mut d = d.clone();
        d.paths = Some(("docs".into(), Arc::new(["aaaa1111".to_string()].into())));
        assert!(list(&mut v, &d).0.is_empty());
        d.paths = Some(("src/".into(), Arc::new(["bbbb1111".to_string()].into())));
        assert_eq!(list(&mut v, &d).0, [2]);
    }

    #[test]
    fn the_list_draws_only_its_visible_rows() {
        let mut d = data();
        let commits = (0..5000).map(|n| commit(&format!("{n:08}"), &[&format!("{:08}", n + 1)], "Ann", 1_700_000_000 - n, &format!("commit {n}"))).collect();
        d.log = Some(Arc::new(Log { head: Some("00000000".into()), branch: None, refs: vec![], commits, more: true }));
        let mut s = Screen::new(d);
        let drawn = |s: &Screen| s.texts.iter().filter(|t| t.0.starts_with("commit ")).count();
        assert!((10..40).contains(&drawn(&s)), "{}", drawn(&s));
        let at = s.at("commit 2");
        s.click(at);
        s.key(M::NONE, Key::End);
        s.frame(vec![]);
        assert_eq!(s.v.wants_commit().as_deref(), Some("00004999"));
        assert!(s.has("commit 4999") && drawn(&s) < 40, "scrolled to it");
        s.key(M::NONE, Key::ArrowUp);
        s.frame(vec![]);
        assert_eq!(s.v.wants_commit().as_deref(), Some("00004998"));
    }

    #[test]
    fn says_why_there_is_nothing() {
        let mut s = Screen::new(Data::default());
        assert!(s.texts.iter().any(|t| t.0.starts_with("No git repo here")));
        s.d = Data { root: Some("/r".into()), ..Default::default() };
        s.frame(vec![]);
        assert!(s.has("Reading…"));
        s.d.err = Some("fatal: bad object".into());
        s.frame(vec![]);
        assert!(s.has("fatal: bad object"));
        // a repo with no commit yet
        s.d = Data { root: Some("/r".into()), log: Some(Arc::new(Log { head: None, branch: Some("main".into()), refs: vec![], commits: vec![], more: false })), ..Default::default() };
        s.frame(vec![]);
        assert!(s.has("No commit yet"));
    }

    #[test]
    fn labels_name_a_branch_and_the_one_it_follows_once() {
        let d = data();
        let log = d.log.unwrap();
        let l = labels(&log, &graph::index(&log.commits));
        let names = |i: usize| l.get(&i).map(|v| v.iter().map(|x| x.0.as_str()).collect::<Vec<_>>()).unwrap_or_default();
        assert_eq!(names(0), ["HEAD", "origin & main"]);
        assert_eq!((names(1), names(2), names(3)), (vec!["side/x"], vec![], vec!["v1"]));
    }

    #[test]
    fn a_wrapped_message_is_whole_again() {
        let long = "Every line of this paragraph was wrapped by hand at some column so";
        assert_eq!(reflow(&format!("{long}\nit reads badly in a narrow one.\n\nShort\nlines\n- {long}\n  goes on\n- item\n    code {long}\n    more\n{long}\n10 m")), format!("{long} it reads badly in a narrow one.\n\nShort\nlines\n- {long} goes on\n- item\n    code {long}\n    more\n{long} 10 m"));
    }

    #[test]
    fn dates_say_today_and_yesterday() {
        let now: jiff::ZonedDateTime = "2026-12-30T10:00:00+07:00[Asia/Ho_Chi_Minh]".parse().unwrap();
        let t = |s: &str| when(s.parse::<jiff::Timestamp>().unwrap().as_second(), &now);
        assert_eq!((t("2026-12-30T00:05:00+07:00"), t("2026-12-29T23:59:00+07:00"), t("2026-12-28T09:01:00+07:00")), ("Today 00:05".into(), "Yesterday 23:59".into(), "28/12/26, 09:01".into()));
    }

    const PATCH: &str = "diff --git a/x.rs b/x.rs\n--- a/x.rs\n+++ b/x.rs\n@@ -1,3 +1,3 @@\n fn a() {}\n-let old = 1;\n+let new = 1;\n fn b() {}\n@@ -90,2 +90,3 @@\n fn y() {}\n+added\n fn z() {}\n";

    #[test]
    fn esc_closes_the_diff() {
        let mut d = data();
        let of = DiffOf::Commit { hash: "aaaa1111".into(), file: file("src/app.rs", Change::Modified) };
        d.patch = Some((of.clone(), Arc::new(Ok(Patch::Text(PATCH.into())))));
        let mut s = Screen::new(d);
        let mut v = DiffView::new("/r/app".into(), of);
        let draw = |s: &mut Screen, v: &mut DiffView, events: Vec<Event>| {
            let (mut closed, pal) = (false, Palette::default());
            s.draw(events, &mut |ui, d, _, _| closed = diff_pane(ui, v, d, &pal, true));
            closed
        };
        let esc = |pressed| Event::Key { key: Key::Escape, physical_key: None, pressed, repeat: false, modifiers: M::NONE };
        draw(&mut s, &mut v, vec![]);
        draw(&mut s, &mut v, vec![]);
        for t in ["let old = 1;", "let new = 1;", "added", "2 differences", "1/3", "src/app.rs", "bbbb1111", "aaaa1111 Merge side"] {
            assert!(s.has(t), "{t}: {:?}", s.texts.iter().map(|t| &t.0).collect::<Vec<_>>());
        }
        assert!(!draw(&mut s, &mut v, vec![esc(true)]), "not before it is released");
        assert!(draw(&mut s, &mut v, vec![esc(false)]));
        // the next file: shown once it is read, never the last one's text under its name
        let next = s.at("1/3") + vec2(30.0, 0.0);
        let button = |pressed| Event::PointerButton { pos: next, button: PointerButton::Primary, pressed, modifiers: M::NONE };
        draw(&mut s, &mut v, vec![Event::PointerMoved(next), button(true)]);
        draw(&mut s, &mut v, vec![button(false)]);
        draw(&mut s, &mut v, vec![]);
        assert_eq!(v.of.file().path, "src/new.rs");
        assert!(!s.has("added") && s.has("2/3"));
        // git's answer when there is no text to show
        for (p, says) in [(Ok(Patch::Binary), "A binary file"), (Ok(Patch::Large), "Too large"), (Ok(Patch::Text(String::new())), "An empty file"), (Err("fatal: x".to_string()), "fatal: x")] {
            s.d.patch = Some((v.of.clone(), Arc::new(p)));
            draw(&mut s, &mut v, vec![]);
            assert!(s.texts.iter().any(|t| t.0.starts_with(says)), "{says}");
        }
    }

    #[test]
    fn a_markdown_file_is_shown_as_it_reads() {
        let mut d = data();
        let of = |f| DiffOf::Commit { hash: "aaaa1111".into(), file: f };
        let (readme, code) = (of(file("README.md", Change::Modified)), of(file("src/app.rs", Change::Modified)));
        d.patch = Some((readme.clone(), Arc::new(Ok(Patch::Text(PATCH.into())))));
        let mut s = Screen::new(d);
        let mut v = DiffView::new("/r/app".into(), readme.clone());
        let draw = |s: &mut Screen, v: &mut DiffView, events: Vec<Event>| {
            let pal = Palette::default();
            s.draw(events, &mut |ui, d, _, _| {
                diff_pane(ui, v, d, &pal, true);
            });
        };
        for _ in 0..2 {
            draw(&mut s, &mut v, vec![]);
        }
        assert!(s.has("let new = 1;") && !v.wants_page(), "its differences first");
        let pos = s.at("Preview");
        for pressed in [true, false] {
            draw(&mut s, &mut v, vec![Event::PointerMoved(pos), Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: M::NONE }]);
        }
        draw(&mut s, &mut v, vec![]);
        assert!(v.wants_page() && s.has("Reading…"));
        s.d.page = Some((readme, Arc::new(Ok(Patch::Text("# The title\n\nSome **bold** words\n".into())))));
        for _ in 0..3 {
            draw(&mut s, &mut v, vec![]);
        }
        let all = s.texts.iter().map(|t| t.0.as_str()).collect::<Vec<_>>().join("|");
        assert!(all.contains("The title") && all.contains("bold") && !all.contains("**") && !all.contains("# The"), "{all}");
        // the next file isn't one: its diff; back on it, the page again
        v.step(file("src/app.rs", Change::Modified));
        s.d.patch = Some((code, Arc::new(Ok(Patch::Text(PATCH.into())))));
        for _ in 0..2 {
            draw(&mut s, &mut v, vec![]);
        }
        assert!(!v.wants_page() && !s.has("Preview") && s.has("let new = 1;"));
        v.step(file("README.md", Change::Modified));
        assert!(v.wants_page());
    }

    #[test]
    fn a_local_diff_follows_its_file() {
        let mut d = data();
        let mut f = file("x.rs", Change::Modified);
        f.lines = Some((1, 1));
        d.local = changes(vec![f.clone()], false, "");
        d.patch = Some((DiffOf::Local { file: f.clone() }, Arc::new(Ok(Patch::Text(PATCH.into())))));
        let mut v = DiffView::new("/r/app".into(), DiffOf::Local { file: f.clone() });
        v.take(&d);
        assert_eq!(v.read.as_ref().unwrap().diff.blocks.len(), 2);
        // changed again: asked for as it is now, the old text shown until it is in
        f.lines = Some((5, 1));
        d.local = changes(vec![f.clone()], false, "");
        v.take(&d);
        assert_eq!((v.of.file(), v.read.is_some()), (&f, true));
        // committed meanwhile: what is shown stays
        d.local = changes(vec![], false, "");
        v.take(&d);
        assert!(v.read.is_some());
        // another repo's data isn't its
        d.root = Some("/other".into());
        d.patch = Some((DiffOf::Local { file: f }, Arc::new(Ok(Patch::Binary))));
        d.local = changes(vec![file("y.rs", Change::Modified)], false, "");
        v.take(&d);
        assert_eq!((v.read.as_ref().unwrap().diff.blocks.len(), v.files(&d).len()), (2, 0));
    }
}
