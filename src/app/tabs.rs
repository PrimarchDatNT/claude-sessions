//! Tabs and shells: opened, closed, kept for the next start and taken back from the keeper.
use crate::app::App;
use crate::app::keys::MAC;
use crate::app::saved::{Kept, Saved, SavedWindow, home, state_file};
use crate::app::tab::{Pane, State, Tab, Tool, Tools};
use crate::hooks::{ENV_TAB, Tail};
use crate::shells::Shells;
use crate::term::{self, Terminal};
use crate::tokens::{self, Account};
use eframe::egui;
use std::collections::HashMap;
use std::path::Path;

impl App {
    pub(super) fn save_tabs(&self) {
        let Some(path) = &self.m.out.tabs_file else { return };
        let saved: Vec<Saved> = self.m.tabs.iter().map(|t| Saved { cwd: t.cwd.clone(), session: t.session.clone(), tab: t.id, sid: t.sid, seen: t.claude_seen, account: t.account.clone(), started_with: t.started_with.clone(), started_key: t.started_key.clone(), window: SavedWindow { shells: t.shells.saved(|p| Some((p.sid?, p.cwd.clone()))), tools: t.tools, git_pick: t.git_pick.clone(), ..Default::default() } }).collect();
        let _ = std::fs::create_dir_all(path.parent().unwrap());
        if let Ok(b) = serde_json::to_vec_pretty(&saved) {
            let _ = std::fs::write(path, b);
        }
    }

    pub(super) fn open(&mut self, ctx: &egui::Context, cwd: String, resume: Option<String>, select: bool) {
        self.open_as(ctx, cwd, resume, select, Account::Machine);
    }

    /// The claude command for `resume` on `account`, the account it really runs on (a token whose file is gone runs on
    /// the machine's: the Err says so) and what that is called now.
    pub(super) fn claude_command(&self, resume: Option<&str>, account: &Account) -> (String, Account, String, Option<String>) {
        let (account, gone) = match account {
            Account::Token(n) if !tokens::valid_name(n) || !self.m.out.token_file(n).is_file() => (Account::Machine, Some(format!("Token “{n}” is gone: using the whole machine's account"))),
            a => (a.clone(), None),
        };
        let mut cmd = self.m.claude.clone();
        if let Some(s) = resume {
            cmd += &format!(" --resume {s}");
        }
        if let Some(arg) = tokens::settings_arg(&account, &self.m.out.tokens_dir) {
            cmd += &format!(" {arg}");
        }
        let label = tokens::label_of(&account, &self.m.tokens);
        (cmd, account, label, gone)
    }

    pub(super) fn open_as(&mut self, ctx: &egui::Context, cwd: String, resume: Option<String>, select: bool, account: Account) {
        if let Some(id) = &resume && let Some(i) = self.m.tabs.iter().position(|t| t.session.as_deref() == Some(id)) {
            if select {
                self.v.sel = Some(i);
                self.v.drop_panes();
                self.m.tabs[i].term.focus_next = true;
            }
            return;
        }
        let id = self.m.next_id;
        self.m.next_id += 1;
        let (cmd, shown, label, gone) = self.claude_command(resume.as_deref(), &account);
        if let Some(msg) = gone {
            self.v.toast(msg, ctx);
        }
        match self.spawn_tab(ctx, id, &cwd, &cmd) {
            Ok((term, sid)) => {
                let opened = term::clock();
                self.m.tabs.push(Tab { id, sid, cwd, session: resume, term, state: State::Idle, attention: false, notified: false, demo_title: None, failed: false, started: false, claude_seen: false, opened, loaded: false, bg: vec![], crons: 0, changed_ms: 0, started_key: self.m.tokens.key_of(&shown), account: shown, started_with: Some(label), reopening: None, shells: Shells::default(), tools: Tools::default(), in_shell: false, git_pick: None, git_at: None });
                if select || self.v.sel.is_none() {
                    self.v.sel = Some(self.m.tabs.len() - 1);
                }
                self.save_tabs();
            }
            Err(e) => self.v.toast(format!("couldn't open a terminal: {e}"), ctx),
        }
    }

    /// A terminal running `cmd` in `cwd` for tab `id`: in the keeper, so the session outlives the app; inside the app
    /// when there's none (or it failed).
    pub(super) fn spawn_tab(&mut self, ctx: &egui::Context, id: u64, cwd: &str, cmd: &str) -> Result<(Terminal, Option<u64>), String> {
        let mut env = HashMap::new();
        env.insert(ENV_TAB.to_string(), id.to_string());
        if MAC && let Some(path) = tokens::path_with_local_bin(&home()) {
            env.insert("PATH".into(), path);
        }
        let (shell, args) = self.m.out.tab_program(cmd);
        self.spawn(ctx, id, cwd, &shell, &args, env)
    }

    /// `program` on a terminal for `id` (a tab, or a shell of one).
    fn spawn(&mut self, ctx: &egui::Context, id: u64, cwd: &str, shell: &str, args: &[String], env: HashMap<String, String>) -> Result<(Terminal, Option<u64>), String> {
        match self.m.keeper.get().map(|k| Terminal::spawn_kept(k, id, ctx, shell, args, cwd, env.clone())) {
            Some(Ok((term, sid))) => Ok((term, Some(sid))),
            other => {
                if let Some(Err(e)) = other {
                    eprintln!("claude-sessions: the PTY keeper couldn't start the tab ({e}); running it inside the app");
                }
                Terminal::spawn(ctx, shell, args, cwd, env).map(|t| (t, None)).map_err(|e| e.to_string())
            }
        }
    }

    /// A shell for the tool window, in `cwd`. It carries no CLAUDE_SESSIONS_TAB: a claude started in it isn't the tab's.
    pub(super) fn new_shell(&mut self, ctx: &egui::Context, cwd: String) -> Option<Pane> {
        let id = self.m.next_id;
        self.m.next_id += 1;
        let (shell, args) = self.m.out.shell_program(&cwd);
        match self.spawn(ctx, id, &cwd, &shell, &args, HashMap::new()) {
            Ok((term, sid)) => Some(Pane { id, sid, cwd, term, job: None }),
            Err(e) => {
                self.v.toast(format!("couldn't start a shell: {e}"), ctx);
                None
            }
        }
    }

    /// Tab `i` gets one more shell, in a tab of its own of the tool window.
    pub(super) fn add_shell(&mut self, ctx: &egui::Context, i: usize) {
        let dir = self.m.shell_dir(i);
        if let Some(p) = self.new_shell(ctx, dir) {
            let t = &mut self.m.tabs[i];
            t.shells.add(p);
            t.tools.set(Tool::Terminal, true);
            t.in_shell = true;
        }
    }

    /// Shell `id` leaves its tab's tool window, which goes with its last one.
    pub(super) fn close_shell(&mut self, id: u64) {
        let Some((i, _)) = self.m.shell(id) else { return };
        let t = &mut self.m.tabs[i];
        let Some(p) = t.shells.remove(id) else { return };
        if t.shells.is_empty() {
            t.tools.set(Tool::Terminal, false);
        }
        // the keyboard goes on to the next one, or to Claude; one that ends elsewhere leaves it where it is
        if self.v.shell_focus == Some(id) {
            self.v.refocus_terminal();
        }
        self.end_shell(p);
        self.save_tabs();
    }

    /// Tab `i`'s maximized tool window back to its place: what is asked for is shown beside it.
    pub(super) fn shrink_tool(&mut self, i: usize) {
        if let Some(t) = self.m.tabs.get_mut(i) {
            t.tools.max = None;
        }
    }

    pub(super) fn end_shell(&mut self, p: Pane) {
        if let (Some(k), Some(sid)) = (*self.m.keeper.get(), p.sid) {
            k.close(sid);
        }
        // inside the app: dropping it hangs the shell up
    }

    /// Close a tab, asking first when Claude is working in it (closing stops it mid-turn)
    pub(super) fn request_close(&mut self, i: usize) {
        let Some(t) = self.m.tabs.get(i) else { return };
        // Claude mid-turn, or background work (a server, a training run, agents) the tab's processes carry
        if t.would_end().is_some() && !self.m.demo {
            self.v.close_ask = Some(t.id);
        } else {
            self.close(i);
        }
    }

    pub(super) fn close(&mut self, i: usize) {
        if i >= self.m.tabs.len() {
            return;
        }
        self.hang_up(i);
        let t = self.m.tabs.remove(i); // a terminal inside the app: dropping it hangs up the shell and claude
        self.end_shells(t);
        self.v.sel = if self.m.tabs.is_empty() { None } else { Some(i.min(self.m.tabs.len() - 1)) };
        self.save_tabs();
    }

    /// The shells of a closed tab end with it.
    pub(super) fn end_shells(&mut self, mut t: Tab) {
        let shells = std::mem::take(&mut t.shells);
        for sid in shells.panes().iter().filter_map(|p| p.sid) {
            if let Some(k) = *self.m.keeper.get() {
                k.close(sid);
            }
        }
    }

    /// A tab kept by the keeper ends when the keeper hangs it up: dropping the terminal only lets go of it.
    pub(super) fn hang_up(&mut self, i: usize) {
        if let (Some(k), Some(sid)) = (*self.m.keeper.get(), self.m.tabs.get(i).and_then(|t| t.sid)) {
            k.close(sid);
        }
    }

    /// Takes a session the app before left with the keeper back into a tab, with the screen and state it
    /// saved when it restarted (none after a crash: the program redraws, the hooks tell the state again).
    /// `kept`: what else the keeper held; the tab's shells are taken out of it.
    pub(super) fn take_back(&mut self, ctx: &egui::Context, a: crate::ptyd::Adopted, mut saved: Option<Saved>, kept_shells: &mut Vec<crate::ptyd::Adopted>) {
        let snap = crate::ptyd::load_snapshot(a.sid);
        let kept: Kept = snap.as_ref().and_then(|(s, _)| serde_json::from_value(s.tab.clone()).ok()).unwrap_or_default();
        let term = match Terminal::adopt(ctx, a.pty, snap.as_ref().map(|(s, screen)| (s, screen.as_slice()))) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("claude-sessions: couldn't take session {} back: {e}", a.sid);
                if let Some(k) = *self.m.keeper.get() {
                    k.close(a.sid);
                }
                return;
            }
        };
        let window = saved.as_mut().map(|s| std::mem::take(&mut s.window)).unwrap_or_default();
        let cwd = saved.as_ref().map(|s| s.cwd.clone()).filter(|c| !c.is_empty()).unwrap_or(kept.cwd);
        let (account, started_with, started_key) = saved.as_ref().map(|s| (s.account.clone(), s.started_with.clone(), s.started_key.clone())).unwrap_or_default();
        let session = saved.and_then(|s| s.session).or(kept.session);
        let (state, attention) = if snap.is_some() { (kept.state, kept.attention) } else { (State::Idle, false) };
        eprintln!("claude-sessions: took session {} (tab {}) back, {}", a.sid, a.tab, if snap.is_some() { "screen restored" } else { "no snapshot: redrawn by its program" });
        self.m.tabs.push(Tab {
            id: a.tab,
            sid: Some(a.sid),
            cwd,
            session,
            term,
            state,
            attention,
            notified: attention,
            failed: kept.failed,
            demo_title: None,
            // it ran before this app: no need to watch it start
            started: true,
            claude_seen: kept.claude_seen,
            opened: term::clock(),
            loaded: true,
            // kept by an app from before artifact watches were left out
            bg: crate::hooks::work(&kept.bg),
            crons: kept.crons,
            changed_ms: kept.changed_ms,
            account,
            started_with,
            started_key,
            reopening: None,
            shells: Shells::default(),
            tools: Tools::default(),
            in_shell: false,
            git_pick: None,
            git_at: None,
        });
        self.window_back(ctx, self.m.tabs.len() - 1, window, kept_shells);
    }

    /// Tab `i`'s tool window as the app before left it: its shells, those the keeper still holds (`kept`), in their places.
    pub(super) fn window_back(&mut self, ctx: &egui::Context, i: usize, window: SavedWindow, kept: &mut Vec<crate::ptyd::Adopted>) {
        let shells = Shells::restore(window.shells, |sid, cwd| {
            let a = kept.remove(kept.iter().position(|a| a.sid == sid)?);
            let snap = crate::ptyd::load_snapshot(sid);
            match Terminal::adopt(ctx, a.pty, snap.as_ref().map(|(s, screen)| (s, screen.as_slice()))) {
                Ok(mut term) => {
                    term.focus_next = false;
                    Some(Pane { id: a.tab, sid: Some(sid), cwd, term, job: None })
                }
                Err(e) => {
                    eprintln!("claude-sessions: couldn't take shell {sid} back: {e}");
                    None
                }
            }
        });
        let t = &mut self.m.tabs[i];
        t.tools = window.tools;
        if let Some(old) = window.tool {
            t.tools.set(old, true);
            t.tools.max = window.tool_max.then_some(old);
        }
        if shells.is_empty() {
            t.tools.set(Tool::Terminal, false);
        }
        t.git_pick = window.git_pick;
        t.shells = shells;
    }

    /// Answering "No, exit" to Claude's trust question ends claude before its session starts and leaves
    /// a bare shell in the tab: close such tabs. Only when claude has exited without a SessionStart AND
    /// said the folder isn't trusted; any other early exit (bad id, crash) keeps the tab so its error stays readable.
    pub(super) fn close_untrusted(&mut self, ctx: &egui::Context) {
        if self.m.tabs.iter().all(|t| t.started || t.term.exited) {
            return;
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(300));
        let now = self.m.clock.elapsed().as_secs_f64();
        if now - self.m.last_launch_check < 0.25 {
            return;
        }
        self.m.last_launch_check = now;
        let mut closed = 0;
        for t in &mut self.m.tabs {
            if t.started || t.term.exited {
                continue;
            }
            if t.term.has_child("claude") {
                t.claude_seen = true;
            } else if t.claude_seen {
                t.started = true; // claude is gone: stop watching this tab either way
                let screen = t.term.screen_text();
                if screen.contains("isn't trusted") || screen.contains("not trusted") {
                    t.term.exited = true; // the cleanup below drops it (SIGHUP to its shell)
                    closed += 1;
                }
            }
        }
        if closed > 0 {
            self.v.toast("Folder not trusted, so Claude didn't start: tab closed".into(), ctx);
        }
    }

    /// At start: the tabs the last run left.
    pub(super) fn tabs_back(&mut self, ctx: &egui::Context) {
        *self.m.keeper.get() = crate::ptyd::client();
        let saved: Vec<Saved> = std::fs::read(state_file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        // the sessions the app before left running (a restart for an update, a crash) come back as they were;
        // the other saved tabs are resumed as before
        let mut kept = self.m.keeper.get().and_then(|k| k.adopt().map_err(|e| eprintln!("claude-sessions: adopting sessions: {e}")).ok()).unwrap_or_default();
        self.m.next_id = kept.iter().map(|a| a.tab).chain(saved.iter().map(|s| s.tab)).max().unwrap_or(0) + 1;
        let shell_sids: Vec<u64> = saved.iter().flat_map(|s| s.window.shells.sids()).collect();
        for mut s in saved {
            if let Some(i) = s.sid.and_then(|sid| kept.iter().position(|a| a.sid == sid)) {
                let a = kept.remove(i);
                // a fresh "New session" tab (Claude never started): drop its shell instead of bringing
                // it back — it would show every launch, only to be closed by hand
                if s.session.is_none() && !s.seen && s.window.shells.is_empty() {
                    if let Some(k) = *self.m.keeper.get() {
                        k.close(a.sid);
                    }
                    continue;
                }
                self.take_back(ctx, a, Some(s), &mut kept);
            } else if s.session.is_some() && Path::new(&s.cwd).is_dir() {
                let (window, n) = (std::mem::take(&mut s.window), self.m.tabs.len());
                self.open_as(ctx, s.cwd, s.session, false, s.account);
                if self.m.tabs.len() > n {
                    // its shells may have outlived its claude's
                    self.window_back(ctx, n, window, &mut kept);
                }
            }
        }
        // a shell whose tab didn't come back has no place
        kept.retain(|a| {
            let shell = shell_sids.contains(&a.sid);
            if shell && let Some(k) = *self.m.keeper.get() {
                k.close(a.sid);
            }
            !shell
        });
        for a in kept {
            self.take_back(ctx, a, None, &mut vec![]); // opened just before a crash, not saved yet
        }
        crate::ptyd::clear_snapshots();
        let taken: Vec<u64> = self.m.tabs.iter().filter(|t| t.sid.is_some()).map(|t| t.id).collect();
        self.m.tail = Tail::kept(!taken.is_empty());
        self.m.backlog_only = Some(taken);
        if !self.m.tabs.is_empty() {
            self.v.sel = Some(0);
            self.save_tabs();
        }
    }
}
