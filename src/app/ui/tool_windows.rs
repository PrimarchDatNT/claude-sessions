//! The tool windows' headers and edges, the Git window in its place, and who has the keyboard.
use crate::app::act::Act;
use crate::app::keys::MAC;
use crate::app::tab::Tool;
use crate::app::ui::Draw;
use crate::beside::{Beside, What};
use crate::gitui::{self, DiffView};
use crate::toolwin::{self, Glyph};
use crate::widgets::esc_release;
use eframe::egui::{self, Rect, Stroke, pos2, vec2};

/// The tool windows: icon, name, tooltip.
pub(super) const TOOLS: [(Tool, Glyph, &str, &str); 2] = [
    (Tool::Terminal, Glyph::Terminal, "Terminal", "The session's own shells, in the folder Claude works in (Ctrl+`)"),
    (Tool::Git, Glyph::Commit, "Git", "Log, diff and commit of the repo Claude works in (Ctrl+Shift+G)"),
];

impl Draw<'_> {
    /// A tool window's header: its tabs, its buttons.
    pub(in crate::app) fn tool_header(&mut self, ui: &mut egui::Ui, rect: Rect, tool: Tool, acts: &mut Vec<Act>) {
        let (pal, m) = (self.m.pal, self.m);
        let Some(t) = self.v.sel.and_then(|s| m.tabs.get(s)) else { return };
        ui.painter().hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, pal.border));
        let inner = rect.shrink2(vec2(8.0, 0.0));
        let mut r = ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(egui::Layout::right_to_left(egui::Align::Center)));
        r.spacing_mut().item_spacing.x = 4.0;
        if toolwin::button(&mut r, Glyph::Minus, "Hide", true, false, &pal).clicked() {
            acts.push(Act::Tool(t.id, tool, false));
        }
        let (glyph, tip) = if t.tools.max.is_some() { (Glyph::Restore, "Restore its size") } else { (Glyph::Maximize, "Maximize") };
        if toolwin::button(&mut r, glyph, tip, true, false, &pal).clicked() {
            acts.push(Act::ToolMax(t.id, tool));
        }
        let shown = m.git.data.tab == t.id; // else another tab's, for the moment it takes to read this one's
        if tool == Tool::Git && rect.width() >= gitui::SLIM {
            self.git_repo(&mut r, acts);
        }
        if tool == Tool::Terminal && let Some(p) = t.shells.focused() {
            let (right, down) = if MAC { ("⌘D", "⌘⇧D") } else { ("Ctrl+Shift+D", "Ctrl+Shift+E") };
            if toolwin::button(&mut r, Glyph::SplitDown, &format!("Split down ({down})"), true, false, &pal).clicked() {
                acts.push(Act::ShellSplit(p.id, true));
            }
            if toolwin::button(&mut r, Glyph::SplitRight, &format!("Split right ({right})"), true, false, &pal).clicked() {
                acts.push(Act::ShellSplit(p.id, false));
            }
        }
        let left = Rect::from_min_max(inner.min, pos2(r.min_rect().left() - 6.0, inner.bottom()));
        let mut l = ui.new_child(egui::UiBuilder::new().max_rect(left).layout(egui::Layout::left_to_right(egui::Align::Center)));
        l.set_clip_rect(left.intersect(ui.clip_rect()));
        l.spacing_mut().item_spacing.x = 4.0;
        l.spacing_mut().item_spacing.x = 0.0;
        if tool == Tool::Git && let Some(root) = m.git.data.root.clone().filter(|_| shown) {
            gitui::tabs(&mut l, &m.git.data, self.v.git.entry(root).or_default(), &pal);
        }
        if tool == Tool::Terminal {
            // more tabs than fit scroll, the shown one brought into view; the + stays
            let (id, now) = (egui::Id::unique(("shell tabs", t.id)), (t.shells.sel, t.shells.groups.len()));
            let moved = l.data(|d| d.get_temp(id)) != Some(now);
            l.data_mut(|d| d.insert_temp(id, now));
            let area = egui::ScrollArea::horizontal().id_salt("shell tabs").max_width((left.width() - 34.0).max(0.0)).scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden);
            area.show(&mut l, |l| {
                for (n, g) in t.shells.groups.iter().enumerate() {
                    let panes = g.root.panes();
                    let name = panes.iter().find(|p| p.id == g.focus).map(|p| p.name()).unwrap_or_default();
                    let more = if panes.len() > 1 { panes.len().to_string() } else { String::new() };
                    let (r, close) = l.push_id(g.focus, |ui| toolwin::tab(ui, &name, None, &more, n == t.shells.sel, true, &pal)).inner;
                    if moved && n == t.shells.sel {
                        r.scroll_to_me(None);
                    }
                    if close {
                        acts.push(Act::ShellClose(panes.iter().map(|p| p.id).collect()));
                    } else if r.clicked() {
                        acts.push(Act::ShellSel(t.id, n));
                    }
                }
            });
            l.add_space(4.0);
            if toolwin::button(&mut l, Glyph::Plus, "New shell", true, false, &pal).clicked() {
                acts.push(Act::ShellNew(t.id));
            }
        }
    }

    /// The Git window's repo, Push and patch: in the header, or in a row of their own.
    pub(in crate::app) fn git_repo(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
        let m = self.m;
        let Some(t) = self.v.sel.and_then(|s| m.tabs.get(s)).filter(|t| t.id == m.git.data.tab) else { return };
        let view = m.git.data.root.as_ref().and_then(|r| self.v.git.get(r));
        match gitui::repo(ui, &m.git.data, view, m.git_busy.as_deref(), &m.pal) {
            Some(gitui::Ask::Repo(repo)) => acts.push(Act::GitRepo(t.id, Some(repo))),
            Some(gitui::Ask::Push) => acts.extend(m.git.data.root.clone().map(Act::PushAsk)),
            Some(gitui::Ask::Patch(of, name)) => acts.extend(m.git.data.root.clone().map(|r| Act::PatchAsk(r, of, name))),
            _ => {}
        }
    }

    /// The terminal drawn with the keyboard, when it isn't the one the tab has it in: said first, before what the frame's
    /// other Acts do to them.
    pub(in crate::app) fn keyboard(&mut self, acts: &mut Vec<Act>) {
        let Some(t) = self.v.sel.and_then(|s| self.m.tabs.get(s)) else { return };
        let now = t.shells.focused().map(|p| p.id).filter(|_| t.in_shell);
        let typed = self.v.shell_focus;
        if (typed.is_some() || self.v.claude_focus) && typed != now {
            acts.insert(0, Act::Typing(t.id, typed));
        }
    }

    /// The Git window under its header.
    pub(in crate::app) fn git_window(&mut self, ui: &mut egui::Ui, area: Rect, acts: &mut Vec<Act>) {
        let m = self.m;
        let Some(t) = self.v.sel.and_then(|s| m.tabs.get(s)).filter(|t| t.id == m.git.data.tab) else { return };
        let root = m.git.data.root.clone().unwrap_or_default();
        let open = self.v.beside.get(&t.id).filter(|b| b.front).and_then(Beside::diff).filter(|d| d.root == root).map(|d| &d.of);
        let look = gitui::Look { d: &m.git.data, open, busy: m.git_busy.as_deref(), pal: &m.pal, keys: self.v.esc_free };
        let view = self.v.git.entry(root.clone()).or_default();
        let (ask, dragged) = gitui::window(ui, area, &look, view, &mut self.v.ui.git);
        if dragged {
            self.v.save_ui();
        }
        match ask {
            Some(gitui::Ask::Open(of)) => {
                match self.v.beside.get_mut(&t.id).filter(|b| b.diff().is_some_and(|d| d.root == root && d.of == of)) {
                    Some(b) => b.front = true,
                    None => {
                        // the next .md file is shown as the last one was
                        let mut d = DiffView::new(root, of);
                        d.page = self.v.beside.get(&t.id).and_then(Beside::diff).is_some_and(|d| d.page);
                        self.v.beside.insert(t.id, Beside::new(What::Diff(d)));
                    }
                }
                self.v.drop_panes();
                if t.tools.max.is_some() {
                    acts.push(Act::ToolMax(t.id, Tool::Git)); // it is shown beside it
                }
                ui.memory_mut(|m| m.stop_text_input()); // Claude's terminal isn't drawn: Esc is the diff's
            }
            Some(gitui::Ask::Commit(what, push)) => acts.push(Act::Commit(root, what, push)),
            Some(gitui::Ask::Push) => acts.push(Act::PushAsk(root)),
            Some(gitui::Ask::Patch(of, name)) => acts.push(Act::PatchAsk(root, of, name)),
            Some(gitui::Ask::Repo(r)) => acts.push(Act::GitRepo(t.id, Some(r))),
            None => {}
        }
        // Esc with nothing over Claude's terminal: back to it
        let free = self.v.esc_free && self.v.sel.is_some_and(|s| !self.v.covered(m, s)) && !self.v.dialog_open();
        if esc_release(ui, &mut self.v.git_esc, free) {
            self.v.refocus_terminal();
        }
    }

    /// The tool window's left edge, to drag its width (kept).
    pub(in crate::app) fn tool_edge(&mut self, ui: &mut egui::Ui, area: Rect, left: f32) {
        let line = Rect::from_min_max(pos2(left, area.top()), pos2(left + 1.0, area.bottom()));
        let (at, done) = toolwin::bar(ui, egui::Id::unique("tool edge"), line, false, &self.m.pal);
        if let Some(x) = at {
            self.v.ui.tool_w = toolwin::width((area.right() - x).max(1.0), area.width());
            ui.ctx().request_repaint();
        }
        if done {
            self.v.save_ui();
        }
    }

    /// The line between Git and the shells under it, to drag (their shares are kept).
    pub(in crate::app) fn tools_edge(&mut self, ui: &mut egui::Ui, area: Rect, y: f32) {
        let line = Rect::from_min_max(pos2(area.left(), y), pos2(area.right(), y + 1.0));
        let (at, done) = toolwin::bar(ui, egui::Id::unique("tools edge"), line, true, &self.m.pal);
        if let Some(y) = at {
            self.v.ui.git_share = ((y - area.top()) / area.height()).clamp(0.01, 0.99);
            ui.ctx().request_repaint();
        }
        if done {
            self.v.save_ui();
        }
    }
}
