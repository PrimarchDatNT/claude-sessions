//! Claude Sessions window: left tree (open terminals + recent sessions, Flutter-style connector lines,
//! details inline under the selected tab), the terminal of the selected tab, a slim status bar.
//! No title bar in TRE (other desktops add theirs); drag the window by the tree header.

mod accounts;
mod act;
#[cfg(test)]
mod act_tests;
mod demo;
mod folder_dialog;
mod git_jobs;
mod keys;
mod log;
mod model;
mod outside;
mod panels;
mod quit;
#[cfg(test)]
mod rule_tests;
mod saved;
mod tab;
mod tabs;
mod tick;
mod trash;
mod ui;
mod view;

use crate::app::act::Act;
use crate::app::demo::Shot;
use crate::app::keys::{MAC, drop_idle_preedits};
#[cfg(target_os = "macos")]
use crate::app::keys::whole_notches;
use crate::app::log::{log_detail, log_frame, log_list};
use crate::app::model::Model;
use crate::app::outside::Outside;
#[cfg(target_os = "macos")]
use crate::app::quit::quit_guard;
use crate::app::saved::ui_file;
use crate::app::ui::Draw;
use crate::app::view::View;
use crate::beside;
use crate::term;
use crate::theme::{self, Palette};
use crate::toolwin;
use cs::tasks::Status;
use eframe::egui::{self, Modifiers, Stroke};
use std::path::PathBuf;

pub struct App {
    /// what the app knows and runs: tabs, sessions, icons, processes, settings. Changed by `apply` (the Acts a frame
    /// recorded) and `tick`; drawing only reads it
    m: Model,
    /// what is on screen: the selection, dialogs, folds, the search. Drawing keeps it
    v: View,
    shot: Option<Shot>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, shot: Option<PathBuf>) -> Self {
        // the terminal looks like the user's Konsole: same color scheme and font (Claude's dark-ansi theme uses its 16 colors)
        let konsole = term::KonsoleLook::load().or_else(term::KonsoleLook::load_ghostty);
        #[cfg(target_os = "macos")]
        if let Some(w) = cc.winit_window() {
            use winit::platform::macos::{OptionAsAlt, WindowExtMacOS as _};
            // ⌥ as Meta for the shell and Claude (⌥B/⌥F by word, ⌥D, ⌥.) instead of typing ∫ ƒ ∂ ≥: which ⌥ as in
            // Ghostty's macos-option-as-alt, the left one when it doesn't say; the other ⌥ still types them
            w.set_option_as_alt(match term::ghostty_option_as_alt().as_deref() {
                Some("false") => OptionAsAlt::None,
                Some("right") => OptionAsAlt::OnlyRight,
                Some("true") => OptionAsAlt::Both,
                _ => OptionAsAlt::OnlyLeft,
            });
        }
        theme::install_fonts(&cc.egui_ctx, konsole.as_ref().and_then(|k| k.font.as_deref()));
        egui_extras::install_image_loaders(&cc.egui_ctx);
        theme::apply(&cc.egui_ctx, &Palette::default());
        let demo = shot.is_some() || std::env::var_os("CSA_DEMO").is_some();
        let real_tasks = std::env::var("CSA_TASKS").as_deref() == Ok("real");
        let ui = std::fs::read(ui_file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let mut app = Self {
            m: Model::new(&cc.egui_ctx, konsole.as_ref(), Outside::user(demo), demo, real_tasks),
            v: View::new(ui, (!demo).then(ui_file), demo),
            shot: shot.map(|path| Shot { path, frame: 0, requested: false }),
        };
        app.rescan();
        if let Some(m) = app.m.icons.migrated.take() {
            app.v.toast = Some((m, term::clock()));
        }
        if demo {
            app.demo_look();
        }
        #[cfg(target_os = "macos")]
        quit_guard::install(&cc.egui_ctx);
        if !demo && std::env::var_os("CSA_OPEN").is_none() {
            crate::notify::init(&cc.egui_ctx);
            crate::tray::set_window(Some(&cc.egui_ctx));
        }
        if demo {
            app.demo_scene(&cc.egui_ctx);
        } else if let Some((dir, id)) = std::env::var("CSA_OPEN").ok().as_deref().and_then(|v| v.split_once('|')) {
            // testing aid: open just this session (DIR|ID; empty ID = new session), tabs.json untouched
            let resume = (!id.is_empty()).then(|| id.to_string());
            app.m.demo = true; // before open(): it saves tabs.json, which a test must not touch
            app.open(&cc.egui_ctx, dir.to_string(), resume, true);
        } else {
            app.tabs_back(&cc.egui_ctx);
        }
        app
    }

    /// The frame's drawing, lent the model (shared) and the view.
    fn d(&mut self) -> Draw<'_> {
        Draw { m: &self.m, v: &mut self.v }
    }

    /// One frame: the drawing (Draw, holding the model shared) records Acts, then `apply` does them. The selected
    /// terminal is the one thing drawn with the model lent mutably (term_panel): it is a widget with state of its
    /// own (selection, scroll, input).
    fn draw(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let now = term::clock();
        self.pass_refocus(&ctx);
        let mut acts = vec![];
        self.d().shortcuts(&ctx, &mut acts);
        let pal = self.m.pal;

        egui::Panel::bottom("status")
            .exact_size(26.0)
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(pal.bg_title).stroke(Stroke::new(1.0, pal.border)))
            .show(ui, |ui| {
                if self.d().status_bar(ui, &mut acts) {
                    acts.push(Act::Restart);
                }
            });
        if self.v.ui.tree_hidden {
            egui::Panel::left("rail")
                .exact_size(if MAC { 72.0 } else { 56.0 })
                .resizable(false)
                .frame(egui::Frame::new().fill(pal.bg_side))
                .show(ui, |ui| self.d().rail(ui, &mut acts));
        } else {
            egui::Panel::left("tree")
                .resizable(true)
                .default_size(340.0)
                .size_range(260.0..=560.0)
                .frame(egui::Frame::new().fill(pal.bg_side))
                .show(ui, |ui| self.d().tree(ui, &mut acts));
        }
        (self.v.shell_focus, self.v.claude_focus) = (None, false); // shells_panel and term_panel say again
        let area = ui.available_rect_before_wrap();
        let tools = self.v.sel.and_then(|s| self.m.tabs.get(s)).map(|t| t.tools).filter(|t| t.git || t.terminal);
        if let Some(tools) = tools {
            let w = if tools.max.is_some() { area.width() } else { toolwin::width(self.v.ui.tool_w, area.width()) };
            egui::Panel::right("tool").exact_size(w).resizable(false).show_separator_line(false).frame(egui::Frame::new().fill(pal.bg_main)).show(ui, |ui| self.tool_windows(ui, tools, &mut acts));
        }
        let beside = tools.is_none_or(|t| t.max.is_none());
        self.v.log_follow(&self.m, &ctx);
        self.v.task_follow(&self.m);
        // log_follow keeps the log on the selected tab
        let log_tab = self.v.sel.filter(|_| self.v.log_view.is_some()).map(|s| (self.m.tab_title(&self.m.tabs[s]), self.m.tabs[s].state));
        // task_follow keeps the task view on the selected tab
        let task_tab = self.v.sel.filter(|_| self.v.task_view.is_some()).map(|s| {
            let found = self.v.task_view.as_ref().and_then(|v| {
                let (l, _) = self.m.sub_list(s)?;
                let k = l.find(&v.tool_use)?;
                Some((l.tasks[k].clone(), l.now(k, self.m.claude_since(s))))
            });
            (self.m.tab_title(&self.m.tabs[s]), found)
        });
        if !beside {
            // the maximized tool window takes the place of all of it
        } else if let (Some(v), Some((title, found))) = (self.v.task_view.as_mut(), task_tab) {
            let mut close = false;
            let esc_free = self.v.esc_free;
            let (task, status) = match &found {
                Some((t, st)) => (Some(t), *st),
                None => (None, Status::Lost),
            };
            egui::CentralPanel::default().frame(log_frame(&pal)).show(ui, |ui| close = crate::subtasks::pane(ui, v, task, status, &title, &pal, esc_free));
            crate::subtasks::popup(&ctx, v, &pal);
            if close {
                self.v.drop_task_view();
                if !self.v.dialog_open() {
                    self.v.refocus_terminal();
                }
            }
        } else if let (Some(v), Some((title, state))) = (self.v.log_view.as_mut(), log_tab) {
            let mut close = false;
            let esc_free = self.v.esc_free;
            egui::CentralPanel::default().frame(log_frame(&pal)).show(ui, |ui| close = log_list(ui, v, &title, Some(state), &pal, esc_free));
            log_detail(&ctx, v, &title, &pal);
            if close {
                self.v.drop_log_view();
                // a dialog opened meanwhile keeps the keyboard (its focused button)
                if !self.v.dialog_open() {
                    self.v.refocus_terminal();
                }
            }
        } else {
            let tab = self.v.sel.and_then(|s| self.m.tabs.get(s)).map(|t| t.id).filter(|id| self.v.beside.contains_key(id));
            if let Some(id) = tab {
                self.beside_strip(ui, id, &pal);
            }
            match tab.and_then(|id| self.v.beside.get_mut(&id)).filter(|b| b.front) {
                Some(b) => {
                    let mut ask = None;
                    let free = self.v.esc_free;
                    egui::CentralPanel::default().frame(egui::Frame::new().fill(pal.bg_main)).show(ui, |ui| ask = beside::pane(ui, b, &self.m.git.data, &pal, free));
                    match ask {
                        Some(beside::Ask::Close) => {
                            self.v.beside.remove(&tab.unwrap_or_default());
                            if !self.v.dialog_open() {
                                self.v.refocus_terminal();
                            }
                        }
                        Some(beside::Ask::Open(path)) => acts.push(Act::OpenFile(path)),
                        None => {}
                    }
                }
                None => self.term_panel(ui, &pal, &mut acts),
            }
        }
        if beside && tools.is_some() {
            // over what is beside it: half of the strip that takes the pointer is there
            let left = area.right() - toolwin::width(self.v.ui.tool_w, area.width());
            self.d().tool_edge(ui, area, left);
        }
        self.d().keyboard(&mut acts);
        self.file_drops(ui, area, &pal);
        self.d().new_dialog(&ctx, &mut acts);
        self.d().icon_picker(&ctx, &mut acts);
        self.d().cleanup_dialog(&ctx, &mut acts);
        self.d().confirm_dialogs(&ctx, &mut acts);
        self.d().add_dialog(&ctx, &mut acts);
        self.d().patch_dialog(&ctx, &mut acts);
        self.d().toasts(&ctx, now, &mut acts);
        self.apply(&ctx, acts);
        self.pass_refocus(&ctx);
        // what held Esc as this frame ended (a focused field, an open menu, a dialog): the next Esc is theirs, not
        // the log's. egui lets a field or a menu go on Esc before anything is drawn, so the next frame can't tell.
        self.v.esc_free = ctx.memory(|m| m.focused().is_none()) && !egui::Popup::is_any_open(&ctx) && !self.v.dialog_open();
        self.shoot(&ctx, now);
    }
}

impl eframe::App for App {
    /// egui's memory (the tree's width) is saved with the window; demo and test runs keep the user's untouched
    fn persist_egui_memory(&self) -> bool {
        !self.m.demo
    }

    /// Wayland (KWin's text-input-v3): egui-winit sets the IME cursor area again on every frame that had any input
    /// event, KWin answers each with an empty preedit, and that event asks for the next frame: an endless 60 fps
    /// loop (~15 % of a core with nothing on screen changing). An empty preedit means nothing while no tab is
    /// composing, so it's dropped before egui sees it; one that ends a composition still goes through.
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        #[cfg(target_os = "macos")]
        whole_notches(&mut raw_input.events);
        drop_idle_preedits(&mut raw_input.events, self.m.tabs.iter().any(|t| t.term.composing() || t.shells.panes().iter().any(|p| p.term.composing())));
        // screenshots of the tab menu (CSA_TOKEN_UI, CSA_SEL=N): a right click on the selected tab's row, where it was
        // drawn (its sub tasks, listed as they load, move it down)
        if matches!(self.v.demo_ui.as_deref(), Some("menu" | "submenu")) && self.shot.as_ref().is_some_and(|s| s.frame == 8)
            && let Some(pos) = self.v.demo_row
        {
            raw_input.events.push(egui::Event::PointerMoved(pos));
            for pressed in [true, false] {
                raw_input.events.push(egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
            }
        }
    }

    /// Runs before every ui() and also while the window is hidden (covered, minimized, another Space on macOS),
    /// when eframe skips ui(): hook events, notifications and tab cleanup must not wait for the window to show.
    /// Times from the wall clock: egui's input time stands still while the window is hidden.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.tick(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.draw(ui);
    }
}

/// The app for one window. eframe drops what it's given when its window closes, while the App outlives the
/// window (closed to the tray, main.rs): the window gets it by reference.
pub struct Window<'a>(pub &'a mut App);

impl eframe::App for Window<'_> {
    fn persist_egui_memory(&self) -> bool {
        eframe::App::persist_egui_memory(&*self.0)
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        eframe::App::raw_input_hook(&mut *self.0, ctx, raw_input);
    }

    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.0.tick(ctx);
        let _ = frame;
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.0.draw(ui);
    }
}
