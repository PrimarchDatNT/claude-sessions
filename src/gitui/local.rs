//! Local Changes: what changed on disk, ticked for a commit, and its message.
use crate::git::{Change, DiffOf, File, Local, Log, ToCommit};
use crate::gitui::{Ask, Cols, GitView, Look, WIDE, filter_path, fold, height, s, width};
use crate::gitui::files::{Hit, Node, Tick, file_rows, tree};
use crate::theme::{self, alpha};
use crate::toolwin::{self, Glyph, cut, empty, part};
use eframe::egui::{self, Align2, FontId, Key, Modifiers, Rect, Stroke, pos2, vec2};

pub(super) fn local(ui: &mut egui::Ui, area: Rect, l: &Look, log: &Log, v: &mut GitView, cols: &mut Cols) -> (Option<Ask>, bool) {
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
pub(super) fn message(ui: &mut egui::Ui, area: Rect, l: &Look, log: &Log, now: &Local, v: &mut GitView) -> (Option<Ask>, bool) {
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
    let commit = crate::widgets::cta(&b, pal, "Commit").min_size(vec2(78.0, 28.0));
    let tip = if now.merging { "Commit the merge".to_string() } else { format!("Commit {n} file{}", s(n)) };
    let key = if cfg!(target_os = "macos") { "⌘Enter" } else { "Ctrl+Enter" };
    let go = (enter && why.is_empty()) | b.add_enabled(why.is_empty(), commit).on_hover_text(format!("{tip} ({key})")).on_disabled_hover_text(why).clicked();
    let push = b.add_enabled(why.is_empty(), crate::widgets::plain(pal, "Commit and Push…").min_size(vec2(0.0, 28.0))).on_hover_text(format!("{tip}, then show what a push would send")).on_disabled_hover_text(why).clicked();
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
