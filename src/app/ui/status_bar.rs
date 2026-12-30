//! The status bar: the tool windows' buttons, the branch, the token in use, and their menus.
use crate::app::act::Act;
use crate::app::keys::k;
use crate::app::tab::{State, Tab};
use crate::app::ui::Draw;
use crate::app::ui::parts::mark_in_use;
use crate::app::ui::tool_windows::TOOLS;
use crate::app::view::AddDlg;
use crate::gitui;
use crate::theme::alpha;
use crate::tokens::{self, Account};
use crate::toolwin;
use eframe::egui::{self, Color32, FontId, Key, vec2};

impl Draw<'_> {
    /// The "Token" submenu of an open tab's menu: the whole machine's, the /login account and each saved token, the
    /// tab's checked; picking another reopens the tab on it. A Machine tab started before the machine changed
    /// gets "Reopen with …".
    pub(super) fn token_menu(&self, ui: &mut egui::Ui, i: usize, acts: &mut Vec<Act>) {
        let t = &self.m.tabs[i];
        if t.session.is_none() {
            ui.add_enabled(false, egui::Button::new("Token")).on_disabled_hover_text("No session yet: the tab can be reopened on another token once Claude has started it");
            return;
        }
        let machine = self.m.tokens.label();
        let stale = t.stale(&self.m.tokens.machine_key());
        let items = |ui: &mut egui::Ui, acts: &mut Vec<Act>| {
            let mut rows = vec![(Account::Machine, format!("Whole machine ({machine})")), (Account::Login, self.m.tokens.login_entry())];
            rows.extend(self.m.tokens.list.iter().map(|k| (Account::Token(k.name.clone()), format!("{} …{}", k.name, k.last6))));
            let mut in_use = None;
            for (a, text) in rows {
                let on = t.account == a;
                let r = ui.radio(on, text);
                if on {
                    in_use = Some(r.rect);
                }
                if r.clicked() && !on {
                    acts.push(Act::Reopen(i, a));
                }
            }
            if stale {
                ui.separator();
                if ui.button(egui::RichText::new(format!("Reopen with {machine}")).color(self.m.pal.wait)).clicked() {
                    acts.push(Act::Reopen(i, Account::Machine));
                }
            }
            mark_in_use(ui, in_use, self.m.pal.accent);
        };
        if self.v.demo_ui.as_deref() == Some("submenu") {
            // a screenshot can't hover: the submenu's items in the menu itself
            ui.label(egui::RichText::new(format!("Token · {}", self.tab_token(t))).size(11.5).color(self.m.pal.header));
            items(ui, acts);
        } else {
            ui.menu_button(format!("Token · {}", self.tab_token(t)), |ui| items(ui, acts));
        }
    }

    /// What a tab runs on, for its menu and details: "login", "name …last6", "name (machine)".
    pub(super) fn tab_token(&self, t: &Tab) -> String {
        let named = |n: &str| self.m.tokens.get(n).map_or_else(|| n.to_string(), |k| format!("{n} …{}", k.last6));
        match &t.account {
            Account::Login => tokens::label_of(&Account::Login, &self.m.tokens),
            Account::Token(n) => named(n),
            Account::Machine => format!("{} (machine)", t.started_with.clone().unwrap_or_else(|| self.m.tokens.label())),
        }
    }

    /// Returns true when "Restart" (into a new build) was clicked.
    pub(in crate::app) fn status_bar(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>) -> bool {
        let pal = self.m.pal;
        let mut restart = false;
        ui.horizontal_centered(|ui| {
            ui.add_space(6.0);
            ui.spacing_mut().item_spacing.x = 16.0;
            let t = |s: String, c: Color32| egui::RichText::new(s).size(11.5).color(c);
            ui.label(t(format!("{} terminal", self.m.tabs.len()), pal.fg_muted));
            let waiting = self.m.tabs.iter().filter(|t| t.state == State::Waiting).count();
            if waiting > 0 {
                ui.label(t(format!("{waiting} waiting"), pal.wait));
            }
            // the keys, where the window is wide enough for them
            let keys = k("Ctrl+Shift+B tree · Ctrl+Shift+K search · Ctrl+Shift+J next waiting · Ctrl+Shift+T new session · Alt+1–9 switch tab");
            let wide = ui.painter().layout_no_wrap(keys.clone(), FontId::proportional(11.5), pal.fg_dim).size().x;
            if ui.available_width() > wide + 560.0 {
                ui.label(t(keys, pal.fg_dim));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(10.0);
                // a line between each two of them
                ui.spacing_mut().item_spacing.x = 4.0;
                self.token_chip(ui, acts);
                let tab = self.v.sel.map(|s| &self.m.tabs[s]);
                if tab.is_some_and(|t| t.id == self.m.git.data.tab) && self.m.git.data.root.is_some() {
                    toolwin::gap(ui, &pal);
                }
                self.branch_chip(ui, acts);
                for (tool, glyph, name, tip) in TOOLS.into_iter().rev() {
                    let Some(t) = tab else { break };
                    toolwin::gap(ui, &pal);
                    let on = t.tools.shown(tool);
                    if toolwin::chip(ui, glyph, name, &k(tip), on, &pal).clicked() {
                        acts.push(Act::Tool(t.id, tool, !on));
                    }
                }
                toolwin::gap(ui, &pal);
                ui.spacing_mut().item_spacing.x = 16.0;
                ui.label(t(format!("{} sessions", self.m.sessions.len()), pal.fg_muted));
                if self.m.update_ready {
                    let b = egui::Button::new(t("New build · Restart".into(), pal.accent)).fill(alpha(pal.accent, 0.14)).corner_radius(9.0);
                    restart = ui
                        .add(b)
                        .on_hover_text("Restart into the new build. Every tab keeps running, Claude mid-turn included, and comes back as it is.")
                        .clicked();
                }
            });
        });
        restart
    }

    /// The repo and branch Claude works on; a click lists its branches, and one picked there shows its commits in the Git
    /// window.
    fn branch_chip(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
        let m = self.m;
        let (ctx, id, was) = (ui.ctx().clone(), egui::Id::unique("branch menu"), self.v.branch_menu);
        self.v.branch_menu = false;
        if let Some(t) = self.v.sel.map(|s| &m.tabs[s]).filter(|t| t.id == m.git.data.tab)
            && let Some(root) = m.git.data.root.clone()
            && let Some(resp) = gitui::status(ui, &m.git.data, was, &m.pal)
        {
            if self.v.demo_ui.as_deref() == Some("branch") {
                self.v.demo_ui = None;
                egui::Popup::open_id(&ctx, id);
            }
            let view = self.v.git.entry(root.clone()).or_default();
            let menu = egui::Popup::from_toggle_button_response(&resp).id(id).align(egui::RectAlign::TOP_END).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
            menu.show(|ui| {
                if gitui::branch_menu(ui, &m.git.data, view, !was, &m.pal) {
                    acts.push(Act::GitOpen(t.id, root));
                    ui.close();
                }
            });
            self.v.branch_menu = egui::Popup::is_id_open(&ctx, id);
            if was && !self.v.branch_menu {
                gitui::branch_menu_closed(view);
            }
        }
        if was && !self.v.branch_menu {
            self.v.branch_menu_left = true;
            ctx.request_repaint();
        } else if self.v.branch_menu_left {
            // back to the terminal, unless something else was clicked; not while Esc is held: its repeats would interrupt Claude
            let taken = ctx.memory(|m| m.focused().is_some_and(|f| f != gitui::menu_field()));
            if taken || !ctx.input(|i| i.key_down(Key::Escape)) {
                self.v.branch_menu_left = false;
                if !taken {
                    self.v.refocus_terminal();
                }
            }
        }
    }

    /// The whole machine's account in the status bar: its label with a key (Papirus), amber while a token is being
    /// tried or tabs are on an old token. Click: the accounts to switch the machine to, reopening the tabs on the old
    /// token, Add token…
    fn token_chip(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
        let pal = self.m.pal;
        let tk = &self.m.tokens;
        let stale = self.m.stale_tabs().len();
        let (text, col) = match &self.m.switching {
            Some(what) => (format!("{what}…"), pal.wait),
            None if stale > 0 => (format!("{} · {stale} old", tk.label()), pal.wait),
            None => (tk.label(), pal.fg_muted),
        };
        let label = egui::RichText::new(text).size(11.5).color(col);
        let b = match self.m.icons.uri("dialog-password") {
            Some(uri) => egui::Button::new((egui::Image::new(uri).fit_to_exact_size(vec2(14.0, 14.0)), label)),
            None => egui::Button::new(label),
        };
        let mut resp = ui.add(b.frame(false)).on_hover_text("The account every claude on this machine runs on. Click to switch it.");
        resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        if resp.clicked() {
            acts.push(Act::TokensRefresh);
        }
        if self.v.demo_ui.as_deref() == Some("chip") {
            self.v.demo_ui = None;
            egui::Popup::open_id(ui.ctx(), egui::Popup::default_response_id(&resp));
        }
        egui::Popup::menu(&resp).align(egui::RectAlign::TOP_END).show(|ui| {
            ui.set_min_width(230.0);
            ui.label(egui::RichText::new("WHOLE MACHINE").size(10.5).color(pal.header));
            let idle = self.m.switching.is_none();
            let now = &tk.machine;
            let mut rows: Vec<(Option<String>, String, bool)> = vec![(None, tk.login_entry(), *now == tokens::Machine::Login)];
            rows.extend(tk.list.iter().map(|k| (Some(k.name.clone()), format!("{} …{}", k.name, k.last6), *now == tokens::Machine::Token(k.name.clone()))));
            let mut in_use = None;
            for (name, text, on) in rows {
                let r = ui.add_enabled(idle, egui::RadioButton::new(on, text));
                if on {
                    in_use = Some(r.rect);
                }
                if r.clicked() && !on {
                    acts.push(Act::SwitchMachine(name));
                }
            }
            if let tokens::Machine::Other(_) = now {
                in_use = Some(ui.label(egui::RichText::new(tk.label()).size(12.0).color(pal.fg_dim)).rect);
            }
            if stale > 0 {
                ui.separator();
                let n = format!("Reopen {stale} tab{} on {}", if stale == 1 { "" } else { "s" }, tk.label());
                if ui.button(egui::RichText::new(n).color(pal.wait)).on_hover_text("Tabs started before the machine's account changed. Those Claude is working in are skipped.").clicked() {
                    acts.push(Act::ReopenStale);
                }
            }
            ui.separator();
            if ui.add_enabled(idle, egui::Button::new("Add token…")).on_disabled_hover_text("A token is still being tried").clicked() {
                self.v.add_dlg = Some(AddDlg::default());
            }
            mark_in_use(ui, in_use, pal.accent);
        });
    }
}
