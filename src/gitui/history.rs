//! The log: its filters, the commits with their graph, and the one shown with its files.
use crate::git::{DiffOf, Log, PatchOf, RefKind};
use crate::gitui::{Ask, Cols, GitView, Look, Only, ROW, SELECTED, SLIM, WIDE, filter_path, fold, height, s, short, what, width};
use crate::gitui::branches::branches;
use crate::gitui::files::{Hit, file_rows, tree};
use crate::graph;
use crate::theme::{self, Palette, alpha, hex};
use crate::toolwin::{self, Glyph, cut, empty, head, part};
use eframe::egui::{self, Align2, Color32, FontId, Key, Modifiers, Pos2, Rect, Sense, Stroke, pos2, vec2};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// a lane of the graph
const LANE: f32 = 13.0;

const LANES: [Color32; graph::COLOURS] = [hex(0x41c77c), hex(0x6aaef0), hex(0xe8b33c), hex(0xc79bea), hex(0xe8926f), hex(0x5fc7c4), hex(0xe77fa6), hex(0xa8bd5a)];

const REMOTE: Color32 = hex(0xc79bea);

pub(super) fn history(ui: &mut egui::Ui, area: Rect, l: &Look, log: &Arc<Log>, v: &mut GitView, cols: &mut Cols) -> (Option<Ask>, bool) {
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

/// Each commit's branches and tags; a branch and the one it follows, both here: "origin & main".
pub(super) fn labels(log: &Log, by: &HashMap<&str, usize>) -> HashMap<usize, Vec<(String, Color32)>> {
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
pub(super) fn when(secs: i64, now: &jiff::ZonedDateTime) -> String {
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

/// A filter: a list to pick from, its name while nothing is.
pub(super) fn pick<T: Clone + PartialEq>(ui: &mut egui::Ui, name: &str, now: &mut Option<T>, all: &[(T, String)], pal: &Palette) -> bool {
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

pub(super) fn commits(ui: &mut egui::Ui, l: &Look, v: &mut GitView) -> Option<Ask> {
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
pub(super) fn reflow(body: &str) -> String {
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
