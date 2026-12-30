//! The panels with a terminal in them: drawn by the App, since a terminal takes its input as it is drawn.
use crate::shells::HasId;
use eframe::emath::GuiRounding as _;
use crate::app::App;
use crate::app::act::Act;
use crate::app::keys::k;
use crate::app::tab::{Tab, Tool, Tools};
use crate::beside;
use crate::gitui;
use crate::term;
use crate::theme::{self, Palette, alpha};
use crate::tokens;
use crate::toolwin;
use eframe::egui::{self, Align2, Color32, FontId, Rect, Stroke, pos2, vec2};

impl App {
    /// While a tab's claude starts (seconds for a long session), a spinner line where its output will begin,
    /// as a Node CLI shows while it works, instead of an empty black terminal. Keys typed meanwhile still go
    /// to the terminal; the line goes as soon as anything is drawn.
    fn loading(&self, ui: &egui::Ui, rect: Rect, t: &Tab, font: &FontId) {
        const DOTS: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
        let now = term::clock();
        let p = ui.painter_at(rect);
        // over the whole terminal: the cursor block isn't drawn at the line's start
        p.rect_filled(rect, 0.0, self.m.tpal.bg);
        let what = match &t.session {
            _ if t.reopening.is_some() => {
                let to = t.reopening.as_ref().map_or(String::new(), |r| tokens::label_of(&r.account, &self.m.tokens));
                format!("Reopening {} on {to}", self.m.tab_title(t))
            }
            Some(_) => format!("Resuming {}", self.m.tab_title(t)),
            None => "Starting Claude Code".to_string(),
        };
        let mut details = vec![cs::tilde(&t.cwd)];
        if let Some(i) = self.m.info(&t.session).filter(|i| i.ctx > 0) {
            details.push(format!("{}k tokens", (i.ctx + 500) / 1000));
        }
        let secs = (now - t.opened).max(0.0);
        if secs >= 1.0 {
            details.push(format!("{}s", secs as u64));
        }
        let (cw, lh) = ui.fonts_mut(|f| (f.glyph_width(font, 'M'), f.row_height(font)));
        let origin = (rect.min + vec2(term::PAD, term::PAD)).round_to_pixels(ui.pixels_per_point());
        // the spinner: the "dots" frames of Node's cli-spinners, drawn as dots on whole pixels (fonts draw braille
        // small and high). Braille bits 0–2 are the left column top to bottom, 3–5 the right one.
        let bits = DOTS[(now * 12.5) as usize % DOTS.len()] as u32 - 0x2800;
        let ppp = ui.pixels_per_point();
        let px = |v: f32| (v * ppp).floor() / ppp + 0.5 / ppp;
        let step = ((lh * 0.27 * ppp).round() / ppp).max(4.0 / ppp);
        let center = pos2(px(origin.x + cw * 0.5), px(origin.y + lh * 0.5));
        for bit in (0..6).filter(|b| bits & (1 << b) != 0) {
            let (col, row) = ((bit / 3) as f32, (bit % 3) as f32);
            p.circle_filled(center + vec2((col - 0.5) * step, (row - 1.0) * step), step * 0.36, self.m.pal.accent);
        }
        let fmt = |c: Color32| egui::TextFormat { font_id: font.clone(), color: c, ..Default::default() };
        let mut job = egui::text::LayoutJob::default();
        job.append(&what, 0.0, fmt(self.m.tpal.fg));
        job.append(&format!("\n{}", details.join(" · ")), 0.0, fmt(self.m.pal.fg_dim));
        let left = 2.0 * cw;
        job.wrap = egui::text::TextWrapping { max_width: rect.width() - 2.0 * term::PAD - left, max_rows: 2, break_anywhere: true, overflow_character: Some('…') };
        p.galley(origin + vec2(left, 0.0), ui.painter().layout_job(job), self.m.tpal.fg);
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(80));
    }

    /// The selected tab's terminal (or a hint with no tab), and files dropped on it pasted as their paths.
    pub(super) fn term_panel(&mut self, ui: &mut egui::Ui, pal: &Palette, acts: &mut Vec<Act>) {
        egui::CentralPanel::default().frame(egui::Frame::new().fill(self.m.tpal.bg)).show(ui, |ui| {
            let font = theme::mono(self.m.term_font);
            let bold = theme::mono_bold(self.m.term_font);
            match self.v.sel {
                Some(s) if s < self.m.tabs.len() => {
                    let tpal = &self.m.tpal;
                    let r = self.m.tabs[s].term.ui(ui, &font, &bold, tpal, self.m.term_thicken);
                    self.v.claude_focus = r.has_focus();
                    if r.has_focus() {
                        self.v.shell_focus = None; // it took it from a shell drawn before it in this frame
                    }
                    if let Some(name) = self.m.tabs[s].term.take_page() {
                        acts.push(Act::Page(self.m.tabs[s].id, name, None));
                    }
                    let rect = r.rect;
                    if !self.m.tabs[s].loaded || self.m.tabs[s].reopening.is_some() {
                        self.loading(ui, rect, &self.m.tabs[s], &font);
                    }
                }
                _ => {
                    let r = ui.max_rect();
                    ui.painter().text(r.center(), Align2::CENTER_CENTER, k("Pick a session on the left, or Ctrl+Shift+T for a new one"), FontId::proportional(14.0), pal.fg_dim);
                }
            }
        });
    }

    /// The tabs over the terminal while a file is open beside it: Claude's, and the file's.
    pub(super) fn beside_strip(&mut self, ui: &mut egui::Ui, id: u64, pal: &Palette) {
        let Some(b) = self.v.beside.get_mut(&id) else { return };
        let (was, mut close) = (b.front, false);
        egui::Panel::top("beside tabs").exact_size(32.0).show_separator_line(false).frame(egui::Frame::new().fill(pal.bg_title).stroke(Stroke::new(1.0, pal.border))).show(ui, |ui| close = beside::strip(ui, b, pal));
        let front = b.front;
        if close {
            self.v.beside.remove(&id);
        }
        if was && (close || !front) {
            self.v.refocus_terminal();
        } else if front && !was {
            ui.memory_mut(|m| m.stop_text_input()); // Claude's terminal isn't drawn: Esc is the file's
        }
    }

    /// What the selected tab has open beside Claude: Git, its shells, or the one over the other.
    pub(super) fn tool_windows(&mut self, ui: &mut egui::Ui, tools: Tools, acts: &mut Vec<Act>) {
        let area = ui.max_rect();
        let both = tools.shown(Tool::Git) && tools.shown(Tool::Terminal);
        let y = area.top() + toolwin::upper(self.v.ui.git_share, area.height());
        for tool in [Tool::Git, Tool::Terminal].into_iter().filter(|t| tools.shown(*t)) {
            let rect = match tool {
                _ if !both => area,
                Tool::Git => Rect::from_min_max(area.min, pos2(area.right(), y)),
                Tool::Terminal => Rect::from_min_max(pos2(area.left(), y + 1.0), area.max),
            };
            // ids of its own: what is typed or scrolled in one stays as the other opens and goes
            let place = egui::UiBuilder::new().max_rect(rect).scope_id(egui::Id::unique(("tool", tool)));
            ui.scope_builder(place, |ui| {
                ui.set_clip_rect(rect.intersect(ui.clip_rect()));
                self.tool_window(ui, rect, tool, acts);
            });
        }
        if both {
            self.d().tools_edge(ui, area, y);
        }
    }

    /// One of them: its header, and the tool.
    fn tool_window(&mut self, ui: &mut egui::Ui, rect: Rect, tool: Tool, acts: &mut Vec<Act>) {
        let head = Rect::from_min_size(rect.min, vec2(rect.width(), toolwin::HEADER));
        self.d().tool_header(ui, head, tool, acts);
        let mut body = Rect::from_min_max(pos2(rect.left(), head.bottom()), rect.max);
        match tool {
            Tool::Terminal => self.shells_panel(ui, body, acts),
            Tool::Git => {
                if rect.width() < gitui::SLIM {
                    let row = Rect::from_min_size(body.min, vec2(body.width(), toolwin::HEADER));
                    ui.painter().hline(row.x_range(), row.bottom() - 0.5, Stroke::new(1.0, self.m.pal.border));
                    let mut row_ui = ui.new_child(egui::UiBuilder::new().max_rect(row.shrink2(vec2(8.0, 0.0))).layout(egui::Layout::left_to_right(egui::Align::Center)));
                    self.d().git_repo(&mut row_ui, acts);
                    body.min.y = row.bottom();
                }
                self.d().git_window(ui, body, acts)
            }
        }
    }

    /// The selected tab's shown shells: like term_panel, terminals drawn with the model lent mutably.
    fn shells_panel(&mut self, ui: &mut egui::Ui, area: Rect, acts: &mut Vec<Act>) {
        let (font, bold) = (theme::mono(self.m.term_font), theme::mono_bold(self.m.term_font));
        let pal = self.m.pal;
        let Some(t) = self.v.sel.and_then(|s| self.m.tabs.get_mut(s)) else { return };
        let Some((places, bars)) = t.shells.shown().map(|g| crate::shells::rects(&g.root, area)) else { return };
        ui.painter().rect_filled(area, 0.0, self.m.tpal.bg);
        let several = places.len() > 1;
        for &(id, rect) in &places {
            let Some(p) = t.shells.get_mut(id) else { continue };
            // an id of its own: the keyboard stays with it when the panes around it change
            let place = egui::UiBuilder::new().max_rect(rect).scope_id(egui::Id::unique(("shell", id)));
            let r = ui.scope_builder(place, |ui| {
                ui.set_clip_rect(rect.intersect(ui.clip_rect()));
                p.term.ui(ui, &font, &bold, &self.m.tpal, self.m.term_thicken)
            });
            if let Some(name) = p.term.take_page() {
                acts.push(Act::Page(t.id, name, Some(p.term.cwd().unwrap_or_else(|| p.cwd.clone()))));
            }
            if r.inner.has_focus() {
                self.v.shell_focus = Some(id);
            }
        }
        for b in bars {
            let (at, _) = toolwin::bar(ui, egui::Id::unique(("shell bar", t.id, &b.path)), b.rect, b.down, &pal);
            if let Some(at) = at {
                let share = if b.down { (at - b.area.top()) / b.area.height() } else { (at - b.area.left()) / b.area.width() };
                acts.push(Act::ShellBar(t.id, b.path, share));
            }
        }
        // which of them has the keyboard
        if several && let Some((_, r)) = places.iter().find(|(id, _)| self.v.shell_focus == Some(*id)) {
            ui.painter().hline(r.x_range(), r.top() + 0.5, Stroke::new(1.0, pal.accent));
        }
    }

    /// Files dropped from the file manager → their paths, quoted, into the terminal that has the keyboard (Claude's, or
    /// a shell).
    pub(super) fn file_drops(&mut self, ui: &mut egui::Ui, area: Rect, pal: &Palette) {
        let (hovering, dropped) = ui.input(|i| (!i.raw.hovered_files.is_empty(), i.raw.dropped_files.iter().map(|f| f.path().to_string_lossy().to_string()).collect::<Vec<_>>()));
        if !hovering && dropped.is_empty() {
            return;
        }
        let Some(s) = self.v.sel.filter(|&s| s < self.m.tabs.len()) else { return };
        let covered = self.v.covered(&self.m, s);
        let t = &mut self.m.tabs[s];
        let shell = t.shells.focused().map(|p| p.id).filter(|_| t.tools.shown(Tool::Terminal) && (t.in_shell || covered));
        let term = match shell.and_then(|id| t.shells.get_mut(id)) {
            Some(p) => &mut p.term,
            None if covered => return,
            None => &mut t.term,
        };
        if hovering {
            let r = area.shrink(12.0);
            ui.painter().rect_filled(r, 10.0, alpha(pal.accent, 0.14));
            ui.painter().rect_stroke(r, 10.0, Stroke::new(1.5, pal.accent), egui::StrokeKind::Inside);
            ui.painter().text(r.center(), Align2::CENTER_CENTER, "Drop to paste the path into the terminal", FontId::proportional(16.0), pal.fg_strong);
        }
        if !dropped.is_empty() {
            let quoted: Vec<String> = dropped.iter().map(|p| format!("'{}'", p.replace('\'', "'\\''"))).collect();
            term.paste(&(quoted.join(" ") + " "));
            term.focus_next = true;
        }
    }

    /// View::refocus (a dialog closed, the tray's Show) → the selected tab's terminal takes the keyboard.
    pub(super) fn pass_refocus(&mut self, ctx: &egui::Context) {
        if std::mem::take(&mut self.v.refocus) && let Some(t) = self.v.sel.and_then(|s| self.m.tabs.get_mut(s)) {
            // the shell of the tool window when the keyboard was there last (or nothing else is shown), else Claude's terminal
            let shell = t.shells.focused().map(|p| p.id()).filter(|_| t.tools.shown(Tool::Terminal) && (t.in_shell || t.tools.max.is_some()));
            let shell = shell.and_then(|id| t.shells.get_mut(id));
            t.term.focus_next = shell.is_none(); // one of the two: both would leave it to the one drawn last
            if let Some(p) = shell {
                p.term.focus_next = true;
            }
            ctx.request_repaint();
        }
    }
}
