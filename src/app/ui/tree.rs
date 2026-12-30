//! The left panel: open terminals and recent sessions with their connector lines, or the narrow rail.
use crate::app::act::Act;
use crate::app::keys::{MAC, k};
use crate::app::tab::State;
use crate::app::ui::Draw;
use crate::app::ui::parts::{elided, paint_icon, row_bg};
use crate::app::ui::rows::{ICON, ROW_X, RowData, Tag};
use crate::term;
use crate::theme::alpha;
use cs::Info;
use eframe::egui::{self, Align2, Color32, FontId, Key, Rect, Sense, Stroke, pos2, vec2};

pub(super) const ROW_GAP: f32 = 3.0;

pub(super) const LINE_X: f32 = 18.0; // vertical connector, under the section caret

/// height of the gap between two sidebar sections, its hairline in the middle
const DIVIDER_H: f32 = 13.0;

/// room left of the tree title / above the rail for the traffic lights
const LIGHTS_W: f32 = 78.0;

const LIGHTS_H: f32 = 28.0;

impl Draw<'_> {
    fn connectors(&self, ui: &egui::Ui, top: f32, mids: &[(f32, Color32)]) {
        let Some(&(last, _)) = mids.last() else { return };
        let x = ui.max_rect().left() + LINE_X;
        let p = ui.painter();
        p.line_segment([pos2(x, top), pos2(x, last)], Stroke::new(1.5, self.m.pal.guide));
        // the branch leading to the selected tab, in the accent
        if let Some(&(y, _)) = mids.iter().find(|(_, c)| *c == self.m.pal.accent) {
            p.line_segment([pos2(x, top), pos2(x, y)], Stroke::new(2.0, self.m.pal.accent));
        }
        for (y, col) in mids {
            let w = if *col == self.m.pal.guide { 1.5 } else { 2.0 };
            p.line_segment([pos2(x, *y), pos2(ui.max_rect().left() + ROW_X - 3.0, *y)], Stroke::new(w, *col));
            if *col != self.m.pal.guide {
                p.circle_filled(pos2(x, *y), 2.5, *col);
            }
        }
    }

    /// The hairline between two sections (MACHINE, OPEN, RECENT), across the tree's full width, with the same
    /// room above and below it: the sections stay evenly apart, folded or not.
    fn divider(&self, ui: &mut egui::Ui) {
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), DIVIDER_H), Sense::hover());
        let ppp = ui.pixels_per_point();
        // on a pixel row's center, so the 1 px line stays sharp
        let y = ((r.center().y * ppp).floor() + 0.5) / ppp;
        ui.painter().hline(r.x_range(), y, Stroke::new(1.0 / ppp, self.m.pal.border_input));
    }

    /// Collapsed tree: a narrow rail with the open tabs' icons (status dot, selected bar), » to expand, + new.
    pub(in crate::app) fn rail(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
        let pal = self.m.pal;
        let w = ui.available_width();
        let lights = if MAC { LIGHTS_H } else { 0.0 };
        let (top, resp) = ui.allocate_exact_size(vec2(w, 40.0 + lights), Sense::click_and_drag());
        if resp.drag_started() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        let b = Rect::from_center_size(top.center() + vec2(0.0, lights / 2.0), vec2(30.0, 28.0));
        let br = ui.interact(b, egui::Id::unique("rail-expand"), Sense::click()).on_hover_text(k("Show tree (Ctrl+Shift+B)"));
        if br.hovered() {
            ui.painter().rect_filled(b, 6.0, Color32::from_white_alpha(18));
        }
        ui.painter().text(b.center(), Align2::CENTER_CENTER, "»", FontId::proportional(17.0), pal.fg_muted);
        if br.clicked() {
            acts.push(Act::ToggleTree);
        }
        ui.add_space(6.0);
        for i in 0..self.m.tabs.len() {
            let (rect, r) = ui.allocate_exact_size(vec2(w, 50.0), Sense::click());
            let selected = self.v.sel == Some(i);
            let title = self.m.tab_title(&self.m.tabs[i]);
            let cwd = self.m.tabs[i].cwd.clone();
            let key = self.m.tabs[i].session.clone().unwrap_or_else(|| format!("tab-{}", self.m.tabs[i].id));
            let icon = self.m.icons.for_session(&key, &cwd, &title);
            let kind = self.m.kind(&cwd);
            let cell = Rect::from_center_size(rect.center(), vec2(44.0, 44.0));
            if selected {
                ui.painter().rect_filled(cell, 8.0, alpha(pal.accent, 0.18));
                ui.painter().rect_filled(Rect::from_min_size(pos2(rect.left(), cell.top() + 6.0), vec2(3.0, cell.height() - 12.0)), 2.0, pal.accent);
            } else if r.hovered() {
                ui.painter().rect_filled(cell, 8.0, Color32::from_white_alpha(12));
            }
            let ir = Rect::from_center_size(rect.center(), vec2(ICON, ICON));
            match icon {
                Some(uri) => egui::Image::new(uri).paint_at(ui, ir),
                None => paint_icon(ui.painter(), ir, kind, false),
            }
            let dot = match self.m.tabs[i].state {
                State::Running => Some(pal.run),
                State::Waiting => Some(pal.wait),
                State::Background => Some(pal.bg_work),
                State::Idle => None,
            };
            if let Some(c) = dot {
                let at = ir.right_top() + vec2(-1.0, 1.0);
                ui.painter().circle_filled(at, 5.5, pal.bg_side);
                ui.painter().circle_filled(at, 4.0, c);
            }
            let tip = format!("{title}\n{} · {}", cs::tilde(&cwd), k(&format!("Alt+{}", i + 1)));
            let r = r.on_hover_text(tip);
            if r.clicked() {
                acts.push(Act::Select(i));
            }
            let pinned = self.m.icons.pinned(&key).is_some();
            r.context_menu(|ui| {
                if ui.button("Change icon…").clicked() {
                    acts.push(Act::PickIcon(key.clone(), title.clone(), cwd.clone()));
                }
                if pinned && ui.button("Remove custom icon").clicked() {
                    acts.push(Act::Unpin(key.clone()));
                }
                ui.separator();
                self.token_menu(ui, i, acts);
            });
        }
        let (rect, r) = ui.allocate_exact_size(vec2(w, 44.0), Sense::click());
        let b = Rect::from_center_size(rect.center(), vec2(30.0, 28.0));
        if r.hovered() {
            ui.painter().rect_filled(b, 6.0, Color32::from_white_alpha(18));
        }
        ui.painter().text(b.center(), Align2::CENTER_CENTER, "+", FontId::proportional(18.0), pal.fg_muted);
        if r.on_hover_text(k("New session (Ctrl+Shift+T)")).clicked() {
            acts.push(Act::NewDlg(None));
        }
    }

    /// Section header; clicking it folds the section. `action`: a link at its right (in place of the badge).
    /// Returns (bottom y, clicked, action clicked).
    pub(super) fn section(&self, ui: &mut egui::Ui, label: &str, badge: Option<(String, Color32)>, folded: bool, action: Option<&str>) -> (f32, bool, bool) {
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::click());
        let p = ui.painter();
        if resp.hovered() {
            p.rect_filled(rect.shrink2(vec2(6.0, 2.0)), 6.0, Color32::from_white_alpha(8));
        }
        let c = pos2(rect.left() + LINE_X, rect.center().y);
        let tri = if folded {
            vec![c + vec2(-2.5, -4.0), c + vec2(-2.5, 4.0), c + vec2(2.5, 0.0)]
        } else {
            vec![c + vec2(-4.0, -2.5), c + vec2(4.0, -2.5), c + vec2(0.0, 2.5)]
        };
        p.add(egui::Shape::convex_polygon(tri, self.m.pal.header, Stroke::NONE));
        p.text(pos2(rect.left() + LINE_X + 12.0, rect.center().y), Align2::LEFT_CENTER, label, FontId::proportional(11.5), self.m.pal.header);
        if let Some((t, col)) = badge {
            let g = elided(ui, &t, FontId::proportional(11.0), col, 120.0);
            let r = Rect::from_min_size(pos2(rect.right() - g.size().x - 22.0, rect.center().y - 9.0), vec2(g.size().x + 14.0, 18.0));
            p.rect_filled(r, 9.0, alpha(col, 0.16));
            p.galley(r.min + vec2(7.0, (18.0 - g.size().y) / 2.0), g, col);
        }
        let mut act = false;
        if let Some(a) = action {
            let g = elided(ui, a, FontId::proportional(11.5), self.m.pal.fg_dim, 120.0);
            let r = Rect::from_min_size(pos2(rect.right() - g.size().x - 22.0, rect.center().y - 10.0), vec2(g.size().x + 14.0, 20.0));
            let b = ui.interact(r, egui::Id::unique(("section-action", label)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
            let col = if b.hovered() { self.m.pal.fg_strong } else { self.m.pal.fg_dim };
            if b.hovered() {
                ui.painter().rect_filled(r, 6.0, Color32::from_white_alpha(14));
            }
            ui.painter().galley(r.min + vec2(7.0, (20.0 - g.size().y) / 2.0), g, col);
            act = b.clicked();
        }
        ui.add_space(2.0);
        (rect.bottom() - 6.0, resp.clicked(), act)
    }

    pub(in crate::app) fn tree(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
        let pal = self.m.pal;
        // header: title + buttons; empty space drags the window (no title bar)
        let (hrect, hresp) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::click_and_drag());
        if hresp.drag_started() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        let title_x = if MAC { LIGHTS_W } else { 14.0 };
        ui.painter().text(pos2(hrect.left() + title_x, hrect.center().y), Align2::LEFT_CENTER, "CLAUDE SESSIONS", FontId::proportional(12.0), pal.header);
        let btn = |ui: &mut egui::Ui, r: Rect, label: &str, tip: &str| -> bool {
            let resp = ui.interact(r, egui::Id::unique(("tree-btn", label)), Sense::click()).on_hover_text(tip);
            if resp.hovered() {
                ui.painter().rect_filled(r, 6.0, Color32::from_white_alpha(18));
            }
            ui.painter().text(r.center(), Align2::CENTER_CENTER, label, FontId::proportional(16.0), pal.fg_muted);
            resp.clicked()
        };
        let b0 = Rect::from_center_size(pos2(hrect.right() - 84.0, hrect.center().y), vec2(28.0, 28.0));
        let b1 = Rect::from_center_size(pos2(hrect.right() - 52.0, hrect.center().y), vec2(28.0, 28.0));
        let b2 = Rect::from_center_size(pos2(hrect.right() - 20.0, hrect.center().y), vec2(28.0, 28.0));
        if btn(ui, b0, "«", &k("Hide tree (Ctrl+Shift+B)")) {
            acts.push(Act::ToggleTree);
        }
        if btn(ui, b1, "+", &k("New session (Ctrl+Shift+T)")) {
            acts.push(Act::NewDlg(None));
        }
        if btn(ui, b2, "⟳", "Refresh list") {
            acts.push(Act::Rescan);
        }
        // search
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            let te = egui::TextEdit::singleline(&mut self.v.search)
                .hint_text(k("Search sessions, folders, branches…  (Ctrl+Shift+K)"))
                .desired_width(ui.available_width() - 12.0)
                .margin(vec2(8.0, 5.0));
            let r = ui.add(te);
            if self.v.focus_search {
                r.request_focus();
                self.v.focus_search = false;
            }
            if r.has_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
                self.v.search.clear();
                r.surrender_focus();
            }
        });
        ui.add_space(6.0);

        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.set_max_width(ui.available_width()); // nothing may widen the tree past the panel
            ui.spacing_mut().item_spacing.y = 0.0;
            self.machine(ui, acts);
            self.divider(ui);
            let waiting = self.m.tabs.iter().filter(|t| t.state == State::Waiting).count();
            let badge = (waiting > 0).then(|| (format!("{waiting} waiting"), pal.wait));
            let (top, click, _) = self.section(ui, &format!("OPEN · {}", self.m.tabs.len()), badge, self.v.ui.folded[0], None);
            if click {
                self.v.toggle_fold(0);
            }
            let mut mids = vec![];
            let n = if self.v.ui.folded[0] { 0 } else { self.m.tabs.len() };
            for i in 0..n {
                let (kind, title, sub, ctx, status, selected, sid, cwd) = {
                    let cwd = self.m.tabs[i].cwd.clone();
                    let kind = self.m.kind(&cwd);
                    let t = &self.m.tabs[i];
                    let info = self.m.info(&t.session);
                    let branch = info.and_then(|s| s.branch.clone()).map(|b| format!(" · {b}")).unwrap_or_default();
                    let status = match t.state {
                        State::Running => Some(("Running".to_string(), pal.run, Tag::Pill)),
                        State::Waiting => Some(("Waiting".to_string(), pal.wait, Tag::Pill)),
                        State::Background if t.bg.is_empty() => Some(("Scheduled".to_string(), pal.bg_work, Tag::Pill)),
                        State::Background => Some((format!("Background · {}", t.bg.len()), pal.bg_work, Tag::Pill)),
                        State::Idle => None, // nothing to say: less text
                    };
                    (kind, self.m.tab_title(t), format!("{}{branch}", cs::tilde(&cwd)), info.filter(|s| s.ctx > 0).map(|s| (s.ctx, s.window)), status,
                     self.v.sel == Some(i), t.session.clone(), cwd)
                };
                let jobs = match self.m.tabs[i].jobs() {
                    0 => None,
                    1 => Some("1 job".to_string()),
                    n => Some(format!("{n} jobs")),
                };
                let chip = (i < 9).then(|| k(&format!("Alt {}", i + 1)));
                let key = sid.clone().unwrap_or_else(|| format!("tab-{}", self.m.tabs[i].id));
                let icon = self.m.icons.for_session(&key, &cwd, &title);
                let d = RowData { kind, icon, title: &title, sub, top_right: status, jobs, ctx, chip, del: None, size: None, selected, dim: false };
                // the selected tab's card goes under its row and details, painted once their height is known
                let card = ui.painter().add(egui::Shape::Noop);
                let (resp, mid, _) = self.row(ui, &d);
                let row_rect = resp.rect;
                if selected {
                    self.v.demo_row = Some(row_rect.center());
                }
                let blink = self.m.tabs[i].attention && (term::clock() * 2.0) as i64 % 2 == 0;
                let stub = if selected { pal.accent } else if self.m.tabs[i].state == State::Waiting && (blink || !self.m.tabs[i].attention) { pal.wait } else { pal.guide };
                mids.push((mid, stub));
                if resp.clicked() {
                    acts.push(Act::Select(i));
                }
                let resp = if self.m.tabs[i].bg.is_empty() {
                    resp
                } else {
                    let lines: Vec<String> = self.m.tabs[i].bg.iter().map(|b| format!("{}: {}", b.kind, b.what)).collect();
                    resp.on_hover_text(format!("Running in the background:\n{}", lines.join("\n")))
                };
                let pinned = self.m.icons.pinned(&key).is_some();
                resp.context_menu(|ui| {
                    if ui.button("Change icon…").clicked() {
                        acts.push(Act::PickIcon(key.clone(), title.clone(), cwd.clone()));
                    }
                    if pinned && ui.button("Remove custom icon").clicked() {
                        acts.push(Act::Unpin(key.clone()));
                    }
                    ui.separator();
                    self.token_menu(ui, i, acts);
                    ui.separator();
                    if ui.button(if MAC { "Show in Finder" } else { "Open folder in file manager" }).clicked() {
                        acts.push(Act::OpenDir(cwd.clone()));
                    }
                    if ui.button("Close terminal").clicked() {
                        acts.push(Act::Close(i));
                    }
                    if sid.as_ref().is_some_and(|id| self.m.sessions.iter().any(|s| &s.id == id)) {
                        ui.separator();
                        if ui.button(egui::RichText::new("Close and delete session…").color(pal.danger)).clicked() {
                            acts.push(Act::CloseDelete(i));
                        }
                    }
                });
                let icon_x = row_rect.left() + ROW_X + ICON / 2.0 + 2.0;
                let sub_bottom = self.sub_rows(ui, i, icon_x, row_rect.center().y + ICON / 2.0, selected, acts);
                if selected {
                    let mut bg = row_bg(row_rect);
                    if let Some(b) = sub_bottom {
                        bg.max.y = bg.max.y.max(b + 2.0);
                    }
                    let bottom = self.details(ui, i, bg, acts);
                    let r = Rect::from_min_max(bg.min, pos2(bg.right(), bottom));
                    let stroke = Stroke::new(1.0, alpha(pal.accent, 0.65));
                    ui.painter().set(card, egui::epaint::RectShape::new(r, 8.0, alpha(pal.accent, 0.12), stroke, egui::StrokeKind::Inside));
                }
            }
            self.connectors(ui, top, &mids);
            if self.m.tabs.iter().any(|t| t.attention) {
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
            }

            // recent sessions not open here
            let q: Vec<String> = cs::fold(&self.v.search).split_whitespace().map(String::from).collect();
            let open_ids: Vec<String> = self.m.tabs.iter().filter_map(|t| t.session.clone()).collect();
            let list: Vec<Info> = self
                .m.sessions
                .iter()
                .filter(|s| !open_ids.contains(&s.id))
                .filter(|s| {
                    if q.is_empty() {
                        return true;
                    }
                    let hay = cs::fold(&format!(
                        "{} {} {} {}",
                        cs::title(s),
                        cs::tilde(s.cwd.as_deref().unwrap_or("")),
                        s.branch.as_deref().unwrap_or(""),
                        s.last_prompt.as_deref().unwrap_or("")
                    ));
                    q.iter().all(|t| hay.contains(t.as_str()))
                })
                .take(200)
                .cloned()
                .collect();
            self.divider(ui);
            let (top, click, cleanup) = self.section(ui, &format!("RECENT · {}", list.len()), None, self.v.ui.folded[1], Some("Clean up…"));
            if click {
                self.v.toggle_fold(1);
            }
            if cleanup {
                acts.push(Act::Cleanup);
            }
            let list: Vec<Info> = if self.v.ui.folded[1] { vec![] } else { list };
            let now = jiff::Timestamp::now().as_second();
            let mut mids = vec![];
            for s in &list {
                let cwd = s.cwd.clone().unwrap_or_default();
                let kind = self.m.kind(&cwd);
                let branch = s.branch.clone().map(|b| format!(" · {b}")).unwrap_or_default();
                let elsewhere = self.m.elsewhere.contains_key(&s.path);
                let top_right = if elsewhere {
                    Some(("open".to_string(), pal.run, Tag::Dot))
                } else {
                    Some((cs::ago(&s.last_ts, now), pal.fg_dim, Tag::Plain))
                };
                let title = cs::title(s);
                // context only when it matters (≥200k): less text in the list
                let ctx = (cs::ctx_level(s.ctx, s.window) > 0).then_some((s.ctx, s.window));
                let icon = self.m.icons.for_session(&s.id, &cwd, &title);
                // a claude running it elsewhere would go on writing to it: no Delete then
                let del = (!elsewhere).then_some(s.id.as_str());
                // the big ones (a long session is hundreds of MB): what Clean up would free
                let size = (s.size >= 50_000_000).then_some(s.size);
                let d = RowData { kind, icon, title: &title, sub: format!("{}{branch}", cs::tilde(&cwd)), top_right, jobs: None, ctx, chip: None, del, size, selected: false, dim: true };
                let (resp, mid, delete) = self.row(ui, &d);
                if delete {
                    acts.push(Act::Delete(s.id.clone()));
                }
                mids.push((mid, pal.guide));
                let resp = resp.on_hover_text(s.last_prompt.clone().unwrap_or_default());
                if resp.clicked() {
                    if elsewhere && self.v.confirm.as_deref() != Some(&s.id) {
                        self.v.confirm = Some(s.id.clone());
                        let pid = self.m.elsewhere[&s.path];
                        self.v.toast(format!("This session is open in another window (pid {pid}). Click again to open it anyway."), ui.ctx());
                    } else {
                        self.v.confirm = None;
                        acts.push(Act::Open(cwd.clone(), Some(s.id.clone())));
                    }
                }
                let pinned = self.m.icons.pinned(&s.id).is_some();
                resp.context_menu(|ui| {
                    if ui.button("Change icon…").clicked() {
                        acts.push(Act::PickIcon(s.id.clone(), title.clone(), cwd.clone()));
                    }
                    if pinned && ui.button("Remove custom icon").clicked() {
                        acts.push(Act::Unpin(s.id.clone()));
                    }
                    ui.separator();
                    if ui.button("New session in this folder").clicked() {
                        acts.push(Act::Open(cwd.clone(), None));
                    }
                    if ui.button(if MAC { "Show in Finder" } else { "Open folder in file manager" }).clicked() {
                        acts.push(Act::OpenDir(cwd.clone()));
                    }
                    if del.is_some() {
                        ui.separator();
                        if ui.button(egui::RichText::new("Delete session…").color(pal.danger)).clicked() {
                            acts.push(Act::Delete(s.id.clone()));
                        }
                    }
                });
            }
            self.connectors(ui, top, &mids);
            ui.add_space(12.0);
        });
    }
}
