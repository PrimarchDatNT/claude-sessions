//! The Git window drawn, as Android Studio's: the log (branches, the commit graph, a commit's files and details), the
//! local changes with a commit message, and a file's diff in place of the session's terminal. It draws what the reader
//! left (git::Data) and says what the person asked for (`Ask`); the app does it.
mod branches;
mod diff;
mod files;
mod history;
mod local;
#[cfg(test)]
mod tests;

use crate::git::{Change, Commit, Data, DiffOf, File, Log, PatchOf, RefKind, ToCommit};
use crate::gitui::files::{Node, tree};
use crate::gitui::history::{history, labels};
use crate::gitui::local::local;
use crate::graph;
use crate::theme::{Palette, alpha, hex};
use crate::toolwin::{self, Glyph, empty, part};
use eframe::egui::{self, Color32, CornerRadius, FontId, Rect, Sense, pos2, vec2};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
pub use crate::gitui::branches::{branch_menu, branch_menu_closed, menu_field};
pub use crate::gitui::diff::{DiffView, diff_pane};

/// a row of a list or a tree, and the bars over them, px
const ROW: f32 = 24.0;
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

fn s(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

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

fn short(hash: &str) -> &str {
    hash.get(..8).unwrap_or(hash)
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
