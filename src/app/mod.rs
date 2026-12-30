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
use crate::app::keys::{MAC, drop_idle_preedits};
#[cfg(target_os = "macos")]
use crate::app::keys::whole_notches;
use crate::app::log::{log_detail, log_frame, log_list};
use crate::app::model::Model;
use crate::app::outside::Outside;
#[cfg(target_os = "macos")]
use crate::app::quit::quit_guard;
use crate::app::saved::{Saved, Sort, UiPrefs, state_file, ui_file};
use crate::app::tab::{Tool, short};
use crate::app::ui::Draw;
use crate::app::view::{AddDlg, DeleteAsk, IconPick, KillAsk, NewDlg, UNDO_SECS, View};
use crate::beside::{self, Beside, What};
use crate::git;
use crate::gitui::{self, DiffView, GitView};
use crate::hooks::Tail;
use crate::term;
use crate::theme::{self, Palette};
use crate::toolwin;
use cs::tasks::Status;
use eframe::egui::{self, Align2, Modifiers, Stroke, vec2};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

struct Shot {
    path: PathBuf,
    frame: u32,
    requested: bool,
}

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
            app.v.ui = UiPrefs {
                git: gitui::Cols::default(),
                drafts: HashMap::new(),
                patch_dir: None,
                tool_w: std::env::var("CSA_TOOL_W").ok().and_then(|v| v.parse().ok()).unwrap_or(0.0),
                git_share: 0.0,
                tree_hidden: std::env::var("CSA_TREE").as_deref() == Ok("hidden"),
                machine_folded: std::env::var("CSA_MACHINE").as_deref() == Ok("folded"),
                // CSA_FOLD=open,recent folds those sections
                folded: ["open", "recent"].map(|n| std::env::var("CSA_FOLD").is_ok_and(|v| v.split(',').any(|x| x == n))),
            };
            // CSA_PROCS=cpu or mem opens the process list
            app.v.demo_ui = std::env::var("CSA_TOKEN_UI").ok();
            if app.v.demo_ui.as_deref() == Some("add") {
                app.v.add_dlg = Some(AddDlg { name: "personal".into(), token: "fake-oat-demo".into() });
            }
            app.v.procs = match std::env::var("CSA_PROCS").as_deref() {
                Ok("cpu") => Some(Sort::Cpu),
                Ok("mem" | "ram") => Some(Sort::Mem),
                _ => None,
            };
        }
        #[cfg(target_os = "macos")]
        quit_guard::install(&cc.egui_ctx);
        if !demo && std::env::var_os("CSA_OPEN").is_none() {
            crate::notify::init(&cc.egui_ctx);
            crate::tray::set_window(Some(&cc.egui_ctx));
        }
        if demo {
            app.demo_tabs(&cc.egui_ctx);
            // screenshots of a sub task in place of the terminal: CSA_TASK=N (the Nth task listed under the selected
            // demo tab, from 0; CSA_SEL); CSA_TASK_OPEN=1 shows its last step in the View more popup
            app.m.demo_task = std::env::var("CSA_TASK").ok().and_then(|v| v.parse::<usize>().ok());
            // CSA_SUB_MORE=N: the selected demo tab's sub tasks unfolded, with N of its earlier ones
            if let (Some(n), Some(t)) = (std::env::var("CSA_SUB_MORE").ok().and_then(|v| v.parse::<usize>().ok()), app.v.sel.and_then(|i| app.m.tabs.get(i))) {
                let id = t.id;
                app.v.sub_open.insert(id, true);
                if n > 0 {
                    app.v.sub_more.insert(id, n);
                }
            }
            // screenshots of the session log: CSA_LOG=1 (the selected demo tab's real session file, read only; CSA_SEL);
            // CSA_LOG_OPEN=1 shows its last row in the View more popup
            if std::env::var_os("CSA_LOG").is_some() && !app.m.tabs.is_empty() {
                let i = app.v.sel.unwrap_or(0);
                app.v.sel = Some(i);
                app.v.open_log(&app.m, i, &cc.egui_ctx);
            }
            // screenshots of a .md file clicked in Claude's terminal: CSA_PAGE=its path as written there
            if let (Ok(name), Some(t)) = (std::env::var("CSA_PAGE"), app.v.sel.and_then(|s| app.m.tabs.get(s))) {
                let id = t.id;
                app.apply(&cc.egui_ctx, vec![Act::Page(id, name, None)]);
            }
            // screenshots of the tool window: CSA_TOOL=terminal|git|both, CSA_SPLIT=N (N more shells: right, down, right…), CSA_TOOL_MAX=1
            let tools = match std::env::var("CSA_TOOL").as_deref() {
                Ok("terminal") => &[Tool::Terminal][..],
                Ok("git") => &[Tool::Git],
                Ok("both") => &[Tool::Git, Tool::Terminal],
                _ => &[],
            };
            if let Some(id) = app.v.sel.and_then(|s| app.m.tabs.get(s)).map(|t| t.id).filter(|_| !tools.is_empty()) {
                app.apply(&cc.egui_ctx, tools.iter().map(|&t| Act::Tool(id, t, true)).collect());
                for n in 0..std::env::var("CSA_SPLIT").ok().and_then(|v| v.parse::<usize>().ok()).unwrap_or(0) {
                    let last = app.m.tabs.iter().find(|t| t.id == id).and_then(|t| t.shells.focused()).map(|p| p.id);
                    app.apply(&cc.egui_ctx, last.map(|p| Act::ShellSplit(p, n % 2 == 1)).into_iter().collect());
                }
                // CSA_REPO=path: the Git window's repo; CSA_GIT=local: its Local Changes; CSA_DIFF=1: the first file's diff,
                // =page: drawn, if it is a .md file
                if let (Ok(r), Some(t)) = (std::env::var("CSA_REPO"), app.m.tabs.iter_mut().find(|t| t.id == id)) {
                    app.v.git.insert(r.clone(), GitView::on(std::env::var("CSA_GIT").as_deref() == Ok("local"), std::env::var_os("CSA_DIFF").is_some()));
                    if std::env::var("CSA_DIFF").as_deref() == Ok("page") {
                        let of = git::DiffOf::Local { file: git::File { path: String::new(), old: None, change: git::Change::Modified, lines: None } };
                        let mut d = DiffView::new(r.clone(), of);
                        d.page = true;
                        app.v.beside.insert(id, Beside::new(What::Diff(d)));
                    }
                    t.git_pick = Some(r.clone());
                    // CSA_PATCH="hash hash": these commits picked, CSA_PATCH_ASK=1: with the Create Patch dialog
                    if let Ok(list) = std::env::var("CSA_PATCH") {
                        let list: Vec<String> = list.split_whitespace().map(str::to_string).collect();
                        app.v.git.insert(r.clone(), GitView::picking(&list));
                        if std::env::var_os("CSA_PATCH_ASK").is_some() {
                            app.apply(&cc.egui_ctx, vec![Act::PatchAsk(r, git::PatchOf::Commits(list), "demo".into())]);
                        }
                    }
                }
                if std::env::var_os("CSA_TOOL_MAX").is_some() {
                    app.apply(&cc.egui_ctx, vec![Act::ToolMax(id, tools[0])]);
                }
            }
            if let (Ok(q), Some(t)) = (std::env::var("CSA_PICK"), app.m.tabs.first()) {
                let title = app.m.tab_title(t);
                let mut pick = IconPick::new("demo".into(), title, t.cwd.clone(), q);
                // CSA_PICK_TAB=all: its All icons tab; CSA_PICK_CAT=apps|folders|devices|files|status, one category
                pick.all_tab = std::env::var("CSA_PICK_TAB").as_deref() == Ok("all");
                if pick.all_tab {
                    let mut all = crate::icon_grid::AllTab::new(&cc.egui_ctx);
                    let cat = std::env::var("CSA_PICK_CAT").unwrap_or_default();
                    all.cat = crate::icon_grid::Cat::ALL.into_iter().find(|c| c.label().to_lowercase().starts_with(&cat.to_lowercase()) && !cat.is_empty());
                    pick.all = Some(all);
                }
                app.v.icon_pick = Some(pick);
            }
            // screenshots of the New session dialog: CSA_NEW="~/Pro" (what is typed in its field),
            // CSA_NEW_SEL=N (the row picked with ↑↓, from 0)
            if let Ok(typed) = std::env::var("CSA_NEW") {
                let dirs: Vec<String> = ["~/android.repo/blood-sugar", "~/Projects/claude-sessions", "~/Desktop/DE/linux_distro"].map(String::from).into();
                let shown = cs::folders::suggestions(&typed, &dirs, &cs::home());
                let sel = std::env::var("CSA_NEW_SEL").ok().and_then(|v| v.parse().ok());
                app.v.new_dlg = Some(NewDlg { path: typed.clone(), dirs, shown, shown_for: Some(typed), sel, cursor_end: true, browse: None });
            }
            // screenshots of the confirmations: CSA_ASK=quit, close (the first tab), delete (the first recent session;
            // a demo never deletes), close-delete (the same, as the first tab's), kill or force (a made-up process of the
            // second tab; nothing is sent without a click). CSA_CLEANUP=sessions|trash: the Clean up dialog (a made-up
            // trash), CSA_UNDO=1: the Undo after a delete.
            if let Ok(tab) = std::env::var("CSA_CLEANUP") {
                let trash = app.m.sessions.iter().take(3).enumerate().map(|(i, s)| cs::trash::Entry {
                    id: s.id.clone(),
                    title: cs::title(s),
                    cwd: s.cwd.clone().unwrap_or_default(),
                    size: s.size,
                    deleted: jiff::Timestamp::now().as_second() as u64 - 3600 * (i as u64 * 20 + 2),
                    ..Default::default()
                });
                let mut c = app.cleanup_for();
                c.trash = trash.collect();
                c.trash_tab = tab == "trash";
                c.picked = app.m.sessions.iter().filter(|s| s.prompts <= 1).map(|s| s.id.clone()).collect();
                app.v.cleanup = Some(c);
            }
            if std::env::var_os("CSA_UNDO").is_some() {
                let e = app.m.sessions.first().map(|s| cs::trash::Entry { id: s.id.clone(), title: cs::title(s), ..Default::default() });
                app.v.undo = Some((e.into_iter().collect(), 0.0));
            }
            let ask = std::env::var("CSA_ASK");
            match ask.as_deref() {
                Ok("quit") => app.v.quit_ask = true,
                Ok("close") => app.v.close_ask = app.m.tabs.first().map(|t| t.id),
                Ok("delete") => app.v.delete_ask = app.m.sessions.first().map(|s| DeleteAsk { id: s.id.clone(), tab: None }),
                Ok("close-delete") => {
                    app.v.delete_ask = app.m.tabs.first().and_then(|t| Some(DeleteAsk { id: app.m.sessions.first()?.id.clone(), tab: Some(t.id) }))
                }
                Ok("kill" | "force") => {
                    let p = crate::sysmon::Proc {
                        pid: 48213,
                        name: "python3".into(),
                        args: "train.py --epochs 40".into(),
                        mine: true,
                        ancestors: app.m.tabs.get(1).map(|t| vec![t.term.pid]).unwrap_or_default(),
                        ..Default::default()
                    };
                    app.v.kill_ask = Some(KillAsk { p, force: ask.as_deref() == Ok("force") });
                }
                _ => {}
            }
        } else if let Some((dir, id)) = std::env::var("CSA_OPEN").ok().as_deref().and_then(|v| v.split_once('|')) {
            // testing aid: open just this session (DIR|ID; empty ID = new session), tabs.json untouched
            let resume = (!id.is_empty()).then(|| id.to_string());
            app.m.demo = true; // before open(): it saves tabs.json, which a test must not touch
            app.open(&cc.egui_ctx, dir.to_string(), resume, true);
        } else {
            *app.m.keeper.get() = crate::ptyd::client();
            let saved: Vec<Saved> = std::fs::read(state_file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
            // the sessions the app before left running (a restart for an update, a crash) come back as they were;
            // the other saved tabs are resumed as before
            let mut kept = app.m.keeper.get().and_then(|k| k.adopt().map_err(|e| eprintln!("claude-sessions: adopting sessions: {e}")).ok()).unwrap_or_default();
            app.m.next_id = kept.iter().map(|a| a.tab).chain(saved.iter().map(|s| s.tab)).max().unwrap_or(0) + 1;
            let shell_sids: Vec<u64> = saved.iter().flat_map(|s| s.window.shells.sids()).collect();
            for mut s in saved {
                if let Some(i) = s.sid.and_then(|sid| kept.iter().position(|a| a.sid == sid)) {
                    let a = kept.remove(i);
                    // a fresh "New session" tab (Claude never started): drop its shell instead of bringing
                    // it back — it would show every launch, only to be closed by hand
                    if s.session.is_none() && !s.seen && s.window.shells.is_empty() {
                        if let Some(k) = *app.m.keeper.get() {
                            k.close(a.sid);
                        }
                        continue;
                    }
                    app.take_back(&cc.egui_ctx, a, Some(s), &mut kept);
                } else if s.session.is_some() && Path::new(&s.cwd).is_dir() {
                    let (window, n) = (std::mem::take(&mut s.window), app.m.tabs.len());
                    app.open_as(&cc.egui_ctx, s.cwd, s.session, false, s.account);
                    if app.m.tabs.len() > n {
                        // its shells may have outlived its claude's
                        app.window_back(&cc.egui_ctx, n, window, &mut kept);
                    }
                }
            }
            // a shell whose tab didn't come back has no place
            kept.retain(|a| {
                let shell = shell_sids.contains(&a.sid);
                if shell && let Some(k) = *app.m.keeper.get() {
                    k.close(a.sid);
                }
                !shell
            });
            for a in kept {
                app.take_back(&cc.egui_ctx, a, None, &mut vec![]); // opened just before a crash, not saved yet
            }
            crate::ptyd::clear_snapshots();
            let taken: Vec<u64> = app.m.tabs.iter().filter(|t| t.sid.is_some()).map(|t| t.id).collect();
            app.m.tail = Tail::kept(!taken.is_empty());
            app.m.backlog_only = Some(taken);
            if !app.m.tabs.is_empty() {
                app.v.sel = Some(0);
                app.save_tabs();
            }
        }
        app
    }
}

impl App {
    /// The frame's drawing, lent the model (shared) and the view.
    fn d(&mut self) -> Draw<'_> {
        Draw { m: &self.m, v: &mut self.v }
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

impl App {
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
        // the Undo of the last delete, with the toast above it when both show
        let undo_shown = self.v.undo.as_ref().is_some_and(|(_, t)| now - t < UNDO_SECS);
        if let Some((entries, _)) = self.v.undo.as_ref().filter(|_| undo_shown) {
            let what = match entries.as_slice() {
                [e] => format!("Deleted “{}”", short(&e.title)),
                es => format!("Deleted {} sessions", es.len()),
            };
            egui::Area::new(egui::Id::unique("undo")).anchor(Align2::CENTER_BOTTOM, vec2(0.0, -40.0)).show(&ctx, |ui| {
                egui::Frame::new().fill(pal.bg_menu).stroke(Stroke::new(1.0, pal.border_input)).corner_radius(8).inner_margin(egui::Margin::symmetric(12, 7)).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(what).color(pal.fg_strong));
                        ui.add_space(10.0);
                        if ui.add(egui::Button::new(egui::RichText::new("Undo").color(pal.accent)).min_size(vec2(56.0, 24.0))).clicked() {
                            acts.push(Act::Undo);
                        }
                    });
                });
            });
            ctx.request_repaint_after(std::time::Duration::from_millis(300));
        } else {
            self.v.undo = None;
        }
        if let Some((msg, t)) = &self.v.toast {
            if now - t < 4.0 {
                let y = if undo_shown { -96.0 } else { -40.0 };
                egui::Area::new(egui::Id::unique("toast")).anchor(Align2::CENTER_BOTTOM, vec2(0.0, y)).show(&ctx, |ui| {
                    egui::Frame::new().fill(pal.bg_menu).stroke(Stroke::new(1.0, pal.border_input)).corner_radius(8).inner_margin(10).show(ui, |ui| {
                        ui.label(egui::RichText::new(msg).color(pal.fg_strong));
                    });
                });
                ctx.request_repaint_after(std::time::Duration::from_millis(300));
            } else {
                self.v.toast = None;
            }
        }
        self.apply(&ctx, acts);
        self.pass_refocus(&ctx);
        // what held Esc as this frame ended (a focused field, an open menu, a dialog): the next Esc is theirs, not
        // the log's. egui lets a field or a menu go on Esc before anything is drawn, so the next frame can't tell.
        self.v.esc_free = ctx.memory(|m| m.focused().is_none()) && !egui::Popup::is_any_open(&ctx) && !self.v.dialog_open();

        if let Some(shot) = &mut self.shot {
            shot.frame += 1;
            if shot.frame < 40 || now < 2.5 {
                ctx.request_repaint();
            } else if !shot.requested {
                shot.requested = true;
                let path = shot.path.clone();
                let c = ctx.clone();
                ctx.request_screenshot(move |img| {
                    let [w, h] = img.size;
                    let bytes: Vec<u8> = img.pixels.iter().flat_map(|p| p.to_array()).collect();
                    if let Some(buf) = image::RgbaImage::from_raw(w as u32, h as u32, bytes) && let Err(e) = buf.save(&path) {
                        eprintln!("screenshot failed: {e}");
                    }
                    c.send_viewport_cmd(egui::ViewportCommand::Close);
                    c.request_repaint();
                });
                ctx.request_repaint();
            } else {
                // until the pixels are in: wgpu reads them back only when polled, which a frame does
                ctx.request_repaint();
            }
        }
    }
}
