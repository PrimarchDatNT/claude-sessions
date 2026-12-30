//! The branches: the column beside the log, and the list over the status bar.
use crate::git::{Data, Log, RefKind};
use crate::gitui::{Filter, GitView, Only, ROW};
use crate::gitui::files::{Row, tree_row};
use crate::theme::Palette;
use crate::toolwin::{Glyph, empty, head, part};
use eframe::egui::{self, Key};
use std::collections::BTreeMap;

pub(super) fn branches(ui: &mut egui::Ui, log: &Log, v: &mut GitView, pal: &Palette) {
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
