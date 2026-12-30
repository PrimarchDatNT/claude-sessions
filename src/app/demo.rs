//! Screenshots and trials: tabs with made-up output (CSA_DEMO).
use crate::app::App;
use crate::app::act::Act;
use crate::app::saved::{Sort, UiPrefs, home};
use crate::app::tab::{Reopening, State, Tab, Tool, Tools};
use crate::app::view::{AddDlg, DeleteAsk, IconPick, KillAsk, NewDlg};
use crate::beside::{Beside, What};
use crate::git;
use crate::gitui::{self, DiffView, GitView};
use crate::shells::Shells;
use crate::term::{self, Terminal};
use crate::tokens::Account;
use eframe::egui;
use std::collections::HashMap;
use std::path::PathBuf;

/// A screenshot being taken (CSA_SCREENSHOT): where it goes, and the frames until it is.
pub(super) struct Shot {
    pub(super) path: PathBuf,
    pub(super) frame: u32,
    pub(super) requested: bool,
}

impl App {
    /// How a demo's window looks, whatever the user's own is.
    pub(super) fn demo_look(&mut self) {
        self.v.ui = UiPrefs {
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
        self.v.demo_ui = std::env::var("CSA_TOKEN_UI").ok();
        if self.v.demo_ui.as_deref() == Some("add") {
            self.v.add_dlg = Some(AddDlg { name: "personal".into(), token: "fake-oat-demo".into() });
        }
        self.v.procs = match std::env::var("CSA_PROCS").as_deref() {
            Ok("cpu") => Some(Sort::Cpu),
            Ok("mem" | "ram") => Some(Sort::Mem),
            _ => None,
        };
    }

    /// What a demo shows: its tabs, and over them what the CSA_ variables ask for.
    pub(super) fn demo_scene(&mut self, ctx: &egui::Context) {
        self.demo_tabs(ctx);
        // screenshots of a sub task in place of the terminal: CSA_TASK=N (the Nth task listed under the selected
        // demo tab, from 0; CSA_SEL); CSA_TASK_OPEN=1 shows its last step in the View more popup
        self.m.demo_task = std::env::var("CSA_TASK").ok().and_then(|v| v.parse::<usize>().ok());
        // CSA_SUB_MORE=N: the selected demo tab's sub tasks unfolded, with N of its earlier ones
        if let (Some(n), Some(t)) = (std::env::var("CSA_SUB_MORE").ok().and_then(|v| v.parse::<usize>().ok()), self.v.sel.and_then(|i| self.m.tabs.get(i))) {
            let id = t.id;
            self.v.sub_open.insert(id, true);
            if n > 0 {
                self.v.sub_more.insert(id, n);
            }
        }
        // screenshots of the session log: CSA_LOG=1 (the selected demo tab's real session file, read only; CSA_SEL);
        // CSA_LOG_OPEN=1 shows its last row in the View more popup
        if std::env::var_os("CSA_LOG").is_some() && !self.m.tabs.is_empty() {
            let i = self.v.sel.unwrap_or(0);
            self.v.sel = Some(i);
            self.v.open_log(&self.m, i, ctx);
        }
        // screenshots of a .md file clicked in Claude's terminal: CSA_PAGE=its path as written there
        if let (Ok(name), Some(t)) = (std::env::var("CSA_PAGE"), self.v.sel.and_then(|s| self.m.tabs.get(s))) {
            let id = t.id;
            self.apply(ctx, vec![Act::Page(id, name, None)]);
        }
        // screenshots of the tool window: CSA_TOOL=terminal|git|both, CSA_SPLIT=N (N more shells: right, down, right…), CSA_TOOL_MAX=1
        let tools = match std::env::var("CSA_TOOL").as_deref() {
            Ok("terminal") => &[Tool::Terminal][..],
            Ok("git") => &[Tool::Git],
            Ok("both") => &[Tool::Git, Tool::Terminal],
            _ => &[],
        };
        if let Some(id) = self.v.sel.and_then(|s| self.m.tabs.get(s)).map(|t| t.id).filter(|_| !tools.is_empty()) {
            self.apply(ctx, tools.iter().map(|&t| Act::Tool(id, t, true)).collect());
            for n in 0..std::env::var("CSA_SPLIT").ok().and_then(|v| v.parse::<usize>().ok()).unwrap_or(0) {
                let last = self.m.tabs.iter().find(|t| t.id == id).and_then(|t| t.shells.focused()).map(|p| p.id);
                self.apply(ctx, last.map(|p| Act::ShellSplit(p, n % 2 == 1)).into_iter().collect());
            }
            // CSA_REPO=path: the Git window's repo; CSA_GIT=local: its Local Changes; CSA_DIFF=1: the first file's diff,
            // =page: drawn, if it is a .md file
            if let (Ok(r), Some(t)) = (std::env::var("CSA_REPO"), self.m.tabs.iter_mut().find(|t| t.id == id)) {
                self.v.git.insert(r.clone(), GitView::on(std::env::var("CSA_GIT").as_deref() == Ok("local"), std::env::var_os("CSA_DIFF").is_some()));
                if std::env::var("CSA_DIFF").as_deref() == Ok("page") {
                    let of = git::DiffOf::Local { file: git::File { path: String::new(), old: None, change: git::Change::Modified, lines: None } };
                    let mut d = DiffView::new(r.clone(), of);
                    d.page = true;
                    self.v.beside.insert(id, Beside::new(What::Diff(d)));
                }
                t.git_pick = Some(r.clone());
                // CSA_PATCH="hash hash": these commits picked, CSA_PATCH_ASK=1: with the Create Patch dialog
                if let Ok(list) = std::env::var("CSA_PATCH") {
                    let list: Vec<String> = list.split_whitespace().map(str::to_string).collect();
                    self.v.git.insert(r.clone(), GitView::picking(&list));
                    if std::env::var_os("CSA_PATCH_ASK").is_some() {
                        self.apply(ctx, vec![Act::PatchAsk(r, git::PatchOf::Commits(list), "demo".into())]);
                    }
                }
            }
            if std::env::var_os("CSA_TOOL_MAX").is_some() {
                self.apply(ctx, vec![Act::ToolMax(id, tools[0])]);
            }
        }
        if let (Ok(q), Some(t)) = (std::env::var("CSA_PICK"), self.m.tabs.first()) {
            let title = self.m.tab_title(t);
            let mut pick = IconPick::new("demo".into(), title, t.cwd.clone(), q);
            // CSA_PICK_TAB=all: its All icons tab; CSA_PICK_CAT=apps|folders|devices|files|status, one category
            pick.all_tab = std::env::var("CSA_PICK_TAB").as_deref() == Ok("all");
            if pick.all_tab {
                let mut all = crate::icon_grid::AllTab::new(ctx);
                let cat = std::env::var("CSA_PICK_CAT").unwrap_or_default();
                all.cat = crate::icon_grid::Cat::ALL.into_iter().find(|c| c.label().to_lowercase().starts_with(&cat.to_lowercase()) && !cat.is_empty());
                pick.all = Some(all);
            }
            self.v.icon_pick = Some(pick);
        }
        // screenshots of the New session dialog: CSA_NEW="~/Pro" (what is typed in its field),
        // CSA_NEW_SEL=N (the row picked with ↑↓, from 0)
        if let Ok(typed) = std::env::var("CSA_NEW") {
            let dirs: Vec<String> = ["~/android.repo/blood-sugar", "~/Projects/claude-sessions", "~/Desktop/DE/linux_distro"].map(String::from).into();
            let shown = cs::folders::suggestions(&typed, &dirs, &cs::home());
            let sel = std::env::var("CSA_NEW_SEL").ok().and_then(|v| v.parse().ok());
            self.v.new_dlg = Some(NewDlg { path: typed.clone(), dirs, shown, shown_for: Some(typed), sel, cursor_end: true, browse: None });
        }
        // screenshots of the confirmations: CSA_ASK=quit, close (the first tab), delete (the first recent session;
        // a demo never deletes), close-delete (the same, as the first tab's), kill or force (a made-up process of the
        // second tab; nothing is sent without a click). CSA_CLEANUP=sessions|trash: the Clean up dialog (a made-up
        // trash), CSA_UNDO=1: the Undo after a delete.
        if let Ok(tab) = std::env::var("CSA_CLEANUP") {
            let trash = self.m.sessions.iter().take(3).enumerate().map(|(i, s)| cs::trash::Entry {
                id: s.id.clone(),
                title: cs::title(s),
                cwd: s.cwd.clone().unwrap_or_default(),
                size: s.size,
                deleted: jiff::Timestamp::now().as_second() as u64 - 3600 * (i as u64 * 20 + 2),
                ..Default::default()
            });
            let mut c = self.cleanup_for();
            c.trash = trash.collect();
            c.trash_tab = tab == "trash";
            c.picked = self.m.sessions.iter().filter(|s| s.prompts <= 1).map(|s| s.id.clone()).collect();
            self.v.cleanup = Some(c);
        }
        if std::env::var_os("CSA_UNDO").is_some() {
            let e = self.m.sessions.first().map(|s| cs::trash::Entry { id: s.id.clone(), title: cs::title(s), ..Default::default() });
            self.v.undo = Some((e.into_iter().collect(), 0.0));
        }
        let ask = std::env::var("CSA_ASK");
        match ask.as_deref() {
            Ok("quit") => self.v.quit_ask = true,
            Ok("close") => self.v.close_ask = self.m.tabs.first().map(|t| t.id),
            Ok("delete") => self.v.delete_ask = self.m.sessions.first().map(|s| DeleteAsk { id: s.id.clone(), tab: None }),
            Ok("close-delete") => {
                self.v.delete_ask = self.m.tabs.first().and_then(|t| Some(DeleteAsk { id: self.m.sessions.first()?.id.clone(), tab: Some(t.id) }))
            }
            Ok("kill" | "force") => {
                let p = crate::sysmon::Proc {
                    pid: 48213,
                    name: "python3".into(),
                    args: "train.py --epochs 40".into(),
                    mine: true,
                    ancestors: self.m.tabs.get(1).map(|t| vec![t.term.pid]).unwrap_or_default(),
                    ..Default::default()
                };
                self.v.kill_ask = Some(KillAsk { p, force: ask.as_deref() == Ok("force") });
            }
            _ => {}
        }
    }

    /// CSA_SCREENSHOT: once the window has settled, its pixels go to the file and it closes.
    pub(super) fn shoot(&mut self, ctx: &egui::Context, now: f64) {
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

    pub(super) fn demo_tabs(&mut self, ctx: &egui::Context) {
        let script = r#"printf '%b' '\033[48;2;38;38;40m\033[38;2;242;242;242m> build a GUI app too, in Rust, with the full session list and the numbers that matter \033[0m\n\n\033[37m●\033[0m Ok, I'\''ll make a mockup first for you to look at.\n\n\033[38;2;63;178;127m●\033[0m \033[1mBash\033[0m(cd ~/Desktop/DE/file-manager && outline .)\n\033[38;2;140;140;140m  ⎿  outline .: 33 source files\n     ./src/app.rs (2284L)\n     … +31 lines (ctrl+o to expand)\033[0m\n\n\033[37m●\033[0m The file manager is egui/eframe 0.37 with its own theme.rs; this app reuses its palette,\n  fonts and tree drawing. The terminal is alacritty_terminal, the engine Zed uses.\n\n\033[38;2;224;137;107m✻ Building claude-sessions… (1m 12s · ↓ 2.4k tokens)\033[0m\n\n\033[38;2;58;58;61m╭──────────────────────────────────────────────────────────────────────────╮\033[0m\n\033[38;2;58;58;61m│\033[0m > type here                                                              \033[38;2;58;58;61m│\033[0m\n\033[38;2;58;58;61m╰──────────────────────────────────────────────────────────────────────────╯\033[0m\n\033[38;2;140;140;140m  Opus 5.5 · ctx \033[38;2;242;139;130m457k (46%)\033[0m\n'; sleep 3600"#;
        let picks: Vec<(String, String, Option<String>)> = self
            .m.sessions
            .iter()
            .take(4)
            .map(|s| (s.cwd.clone().unwrap_or_else(home), cs::title(s), Some(s.id.clone())))
            .collect();
        for (k, (cwd, title, sid)) in picks.into_iter().enumerate() {
            let id = self.m.next_id;
            self.m.next_id += 1;
            // screenshots of the loading line: CSA_LOADING=1 keeps the first tab silent
            let script = if k == 0 && std::env::var_os("CSA_LOADING").is_some() { "sleep 3600" } else { script };
            if let Ok(term) = Terminal::spawn(ctx, "sh", &["-c".into(), script.into()], &cwd, HashMap::new()) {
                // every look: working, waiting with a job left running, Claude waiting for its agents, idle
                let state = [State::Running, State::Waiting, State::Background, State::Idle][k % 4];
                let state = if script == "sleep 3600" { State::Idle } else { state };
                let task = |kind: &str, what: &str| crate::hooks::BgTask { kind: kind.into(), what: what.into() };
                let bg = match k {
                    1 => vec![task("shell", "python train.py --epochs 40")],
                    2 => vec![task("subagent", "Review the diff"), task("subagent", "Check the docs"), task("workflow", "review-changes")],
                    _ => vec![],
                };
                // sub tasks of every look, with files of their own (src/subtasks.rs)
                if let Some(path) = self.m.info(&sid).map(|s| s.path.clone()).filter(|_| !self.m.real_tasks) {
                    self.m.watch.lists.insert(path, crate::subtasks::demo_list(k));
                }
                // the tokens (CSA_TOKENS_DIR, CSA_SETTINGS): the second tab on the login account, the third on the first
                // saved token, the fourth started before the machine's changed
                let (account, started_with, started_key) = match k {
                    1 => (Account::Login, Some("login".to_string()), Some("login".to_string())),
                    2 => self.m.tokens.list.first().map_or((Account::Machine, None, None), |t| (Account::Token(t.name.clone()), Some(t.name.clone()), Some(t.last6.clone()))),
                    3 => (Account::Machine, Some("older token".to_string()), Some("older".to_string())),
                    _ => (Account::Machine, Some(self.m.tokens.label()), Some(self.m.tokens.machine_key())),
                };
                // CSA_REOPENING=1: the first tab waiting for its claude to end, on the login account
                let reopening = (k == 0 && std::env::var_os("CSA_REOPENING").is_some()).then(|| Reopening { account: Account::Login, since: term::clock(), told: false });
                self.m.tabs.push(Tab { id, sid: None, cwd, session: sid, term, state, attention: state == State::Waiting, notified: false, failed: false, demo_title: Some(title), started: true, claude_seen: false, opened: 0.0, loaded: false, bg, crons: 0, changed_ms: 0, account, started_with, started_key, reopening, shells: Shells::default(), tools: Tools::default(), in_shell: false, git_pick: None, git_at: None });
            }
        }
        // screenshots of another tab's details: CSA_SEL=N (from 0)
        let pick = std::env::var("CSA_SEL").ok().and_then(|v| v.parse::<usize>().ok()).unwrap_or(0);
        self.v.sel = if self.m.tabs.is_empty() { None } else { Some(pick.min(self.m.tabs.len() - 1)) };
    }
}
