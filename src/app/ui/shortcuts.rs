//! The window's shortcuts.
use crate::app::act::Act;
use crate::app::keys::{MAC, hit};
use crate::app::tab::{State, Tool};
use crate::app::ui::Draw;
use eframe::egui::{self, Key, Modifiers};

impl Draw<'_> {
    pub(in crate::app) fn shortcuts(&mut self, ctx: &egui::Context, acts: &mut Vec<Act>) {
        // read the terminal before entering egui's input lock: never lock a terminal inside an egui closure
        let plain_shell = self.v.sel.filter(|&s| !self.m.tabs[s].term.alt_screen() && !self.v.covered(self.m, s) && self.v.shell_focus.is_none());
        let tab = self.v.sel.map(|s| &self.m.tabs[s]);
        let shell = tab.filter(|t| t.tools.shown(Tool::Terminal)).and_then(|t| t.shells.focused()).map(|p| p.id);
        ctx.input_mut(|i| {
            if let Some(t) = tab {
                // Terminal: shown and typed in → hidden; shown → typed in; hidden → shown
                if i.consume_key(Modifiers::CTRL, Key::Backtick) {
                    let hide = t.tools.shown(Tool::Terminal) && self.v.shell_focus.is_some();
                    acts.push(Act::Tool(t.id, Tool::Terminal, !hide));
                }
                if hit(i, Key::G) {
                    acts.push(Act::Tool(t.id, Tool::Git, !t.tools.shown(Tool::Git)));
                }
            }
            if let Some(id) = shell {
                // ⌘⇧D before ⌘D: hit() takes an extra Shift too
                let down = if MAC { i.consume_key(Modifiers::MAC_CMD | Modifiers::SHIFT, Key::D) } else { i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::E) };
                if down || hit(i, Key::D) {
                    acts.push(Act::ShellSplit(id, down));
                }
            }
            if hit(i, Key::T) {
                acts.push(Act::NewDlg(None));
            }
            if !MAC && i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::Q) {
                acts.push(Act::Quit);
            }
            // what has the keyboard: the shell, else the diff shown, else the session
            if hit(i, Key::W) && let Some(s) = self.v.sel {
                let diff = self.v.sel.and_then(|s| self.m.tabs.get(s)).map(|t| t.id).filter(|id| self.v.beside.get(id).is_some_and(|b| b.front));
                match (self.v.shell_focus, diff) {
                    (Some(id), _) => acts.push(Act::ShellClose(vec![id])),
                    (None, Some(id)) => {
                        self.v.beside.remove(&id);
                        self.v.refocus_terminal();
                    }
                    // the Git window has it, not Claude's terminal beside it
                    _ if !self.v.claude_focus && self.m.tabs[s].tools.shown(Tool::Git) => acts.push(Act::Tool(self.m.tabs[s].id, Tool::Git, false)),
                    _ => acts.push(Act::Close(s)),
                }
            }
            if hit(i, Key::K) {
                self.v.focus_search = true;
                if self.v.ui.tree_hidden {
                    acts.push(Act::ToggleTree);
                }
            }
            if hit(i, Key::B) {
                acts.push(Act::ToggleTree);
            }
            if hit(i, Key::J) {
                let start = self.v.sel.map_or(0, |s| s + 1);
                let n = self.m.tabs.len();
                if let Some(k) = (0..n).map(|k| (start + k) % n.max(1)).find(|&k| self.m.tabs[k].state == State::Waiting) {
                    acts.push(Act::Select(k));
                }
            }
            let mac_next = MAC && [Key::CloseBracket, Key::CloseCurlyBracket].into_iter().any(|k| i.consume_key(Modifiers::MAC_CMD | Modifiers::SHIFT, k));
            let mac_prev = MAC && [Key::OpenBracket, Key::OpenCurlyBracket].into_iter().any(|k| i.consume_key(Modifiers::MAC_CMD | Modifiers::SHIFT, k));
            if (mac_next || i.consume_key(Modifiers::CTRL, Key::PageDown)) && !self.m.tabs.is_empty() {
                acts.push(Act::Select(self.v.sel.map_or(0, |s| (s + 1) % self.m.tabs.len())));
            }
            if (mac_prev || i.consume_key(Modifiers::CTRL, Key::PageUp)) && !self.m.tabs.is_empty() {
                acts.push(Act::Select(self.v.sel.map_or(0, |s| (s + self.m.tabs.len() - 1) % self.m.tabs.len())));
            }
            let nums = [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6, Key::Num7, Key::Num8, Key::Num9];
            for (k, key) in nums.iter().enumerate() {
                // macOS: ⌘1–9 (Option+digit types a character there)
                let tab_mods = if MAC { Modifiers::MAC_CMD } else { Modifiers::ALT };
                if i.consume_key(tab_mods, *key) && k < self.m.tabs.len() {
                    acts.push(Act::Select(k));
                }
            }
            // scrollback keys only for a plain shell; Claude's fullscreen UI handles them itself
            if let Some(s) = plain_shell {
                if i.consume_key(Modifiers::SHIFT, Key::PageUp) {
                    acts.push(Act::Scroll(s, alacritty_terminal::grid::Scroll::PageUp));
                }
                if i.consume_key(Modifiers::SHIFT, Key::PageDown) {
                    acts.push(Act::Scroll(s, alacritty_terminal::grid::Scroll::PageDown));
                }
            }
        });
    }
}
