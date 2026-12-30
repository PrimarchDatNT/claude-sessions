//! What the person can do: each `Act` a frame records, and `apply`, which does them once it is drawn.
use crate::app::App;
use crate::app::git_jobs::{GitDone, PATCHING, READING};
use crate::app::keys::MAC;
use crate::app::outside::in_path;
#[cfg(target_os = "macos")]
use crate::app::quit::quit_guard;
use crate::app::tab::{Tool, short};
use crate::app::view::{DeleteAsk, IconPick, NewDlg, PatchDlg};
use crate::beside::{Beside, What};
use crate::git::{self, Push};
use crate::page::PageView;
use crate::tokens::Account;
use eframe::egui;
use std::path::{Path, PathBuf};

pub(super) enum Act {
    Open(String, Option<String>),
    Select(usize),
    Close(usize),
    Compact(usize),
    /// the tab's session log: what was asked and Claude's replies, read from the transcript
    Log(usize),
    OpenDir(String),
    NewDlg(Option<String>),
    ToggleTree,
    PickIcon(String, String, String),
    Unpin(String),
    /// a recent session (its id) to delete, once confirmed
    Delete(String),
    /// an open tab's session to delete, once confirmed: the tab closes first
    CloseDelete(usize),
    /// the Clean up dialog
    Cleanup,
    /// put back what the last delete moved to the trash
    Undo,
    /// quit for real (the tray's Quit, Ctrl+Shift+Q), not just close the window
    Quit,
    /// one of a tab's sub tasks in place of its terminal: the tab, and the call that started the task
    Task(usize, String),
    /// a tab's sub tasks (its id) unfolded or folded (which lists its earlier ones no more)
    SubFold(u64, bool),
    /// how many of a tab's earlier sub tasks (its id) to list too
    SubMore(u64, usize),
    /// an icon pinned to a session (its key, its folder), or None: back to the automatic one
    Pin(String, String, Option<String>),
    /// icons.toml in the user's text editor
    EditIconRules,
    /// recent sessions (their ids) to the trash, with an Undo
    Trash(Vec<String>),
    /// deleted sessions back from the trash
    Restore(Vec<cs::trash::Entry>),
    /// these trashed sessions deleted for good
    EmptyTrash(Vec<cs::trash::Entry>),
    /// a tab (its id) closed, the confirmation answered
    CloseNow(u64),
    /// a session deleted, the confirmation answered; its tab (id), if open, closes first
    DeleteNow(String, Option<u64>),
    /// SIGTERM to a process, or SIGKILL when forced, the confirmation answered
    Kill(crate::sysmon::Proc, bool),
    /// quit, the confirmation answered
    QuitNow,
    /// the new build in place of this one, tabs kept (the status bar's "New build · Restart")
    Restart,
    /// read the sessions again now (the tree's ⟳)
    Rescan,
    /// a plain shell's scrollback, a page up or down (Shift+PageUp/PageDown)
    Scroll(usize, alacritty_terminal::grid::Scroll),
    /// read the saved tokens and the machine's account again now (the status bar's chip opened)
    TokensRefresh,
    /// a tab (its index) started again on another account, with `--resume`: asks first while Claude works in it
    Reopen(usize, Account),
    /// the same, the confirmation answered (the tab's id)
    ReopenNow(u64, Account),
    /// the whole machine on a saved token (Some(name), tried first with a `claude -p` call) or the /login account (None)
    SwitchMachine(Option<String>),
    /// the tabs running on the machine's token, started before it changed, started again (those Claude isn't working in)
    ReopenStale,
    /// a token added (its name, its value as pasted): tried with a `claude -p` call, then saved
    AddToken(String, String),
    /// a tab's (its id) tool window: this tool shown, or None: hidden. The first Terminal starts a shell
    Tool(u64, Tool, bool),
    /// a tab's tool window in Claude's place too, or back to its height
    ToolMax(u64, Tool),
    /// a .md file clicked in a tab's terminal, as written there, and the folder of the shell it was in (None: Claude's)
    Page(u64, String, Option<String>),
    /// a file, to open in its own program
    OpenFile(String),
    /// the keyboard went to this shell of a tab, or to its Claude (None)
    Typing(u64, Option<u64>),
    /// one more shell in a tab, in a tab of its own of the tool window
    ShellNew(u64),
    /// a shell (its id) split: another one right of it, or below (true)
    ShellSplit(u64, bool),
    /// shells closed (one, or those of a tab of the tool window): asks first while a program runs in them
    ShellClose(Vec<u64>),
    /// the same, the confirmation answered
    ShellCloseNow(Vec<u64>),
    /// a tab's Nth shell tab shown
    ShellSel(u64, usize),
    /// the line between two panes of a tab's shown shells dragged: the way to their split, the first one's share
    ShellBar(u64, Vec<bool>, f32),
    /// a tab's (its id) Git window shown, on this repo: a branch of it was picked in the status bar
    GitOpen(u64, String),
    /// a tab's (its id) Git window on this repo; None: on the one Claude works in
    GitRepo(u64, Option<String>),
    /// a repo's files committed as they are, with this message; then (true) what a push would send is shown
    Commit(String, git::ToCommit, bool),
    /// what a push of a repo would send is worked out, then shown to confirm
    PushAsk(String),
    /// the same, confirmed
    PushNow(String, Push),
    /// where a patch file of this goes is asked; it is named after these words
    PatchAsk(String, git::PatchOf, String),
    /// it is made: a new file at this path (as typed), or (None) onto the clipboard
    PatchMake(String, git::PatchOf, Option<String>),
}

impl App {
    pub(super) fn apply(&mut self, ctx: &egui::Context, acts: Vec<Act>) {
        for a in acts {
            match a {
                Act::Open(cwd, id) => self.open(ctx, cwd, id, true),
                Act::Select(i) => {
                    if i < self.m.tabs.len() {
                        self.v.sel = Some(i);
                        if let Some(b) = self.v.beside.get_mut(&self.m.tabs[i].id) {
                            b.front = false; // it stays in its tab beside Claude's
                        }
                        if self.m.tabs[i].tools.max.is_some() {
                            self.v.refocus_terminal(); // Claude's isn't shown
                        } else {
                            self.m.tabs[i].term.focus_next = true;
                        }
                        // its terminal, also when it is the tab whose log (or a task) was shown
                        self.v.drop_panes();
                    }
                }
                Act::Close(i) => self.request_close(i),
                Act::Log(i) => {
                    self.shrink_tool(i);
                    self.v.open_log(&self.m, i, ctx);
                    // the terminal under the log isn't drawn: nothing holds the keyboard, and Esc is the log's
                    if self.v.log_covers(&self.m, i) {
                        ctx.memory_mut(|m| m.stop_text_input());
                    }
                }
                Act::Compact(i) => {
                    if let Some(t) = self.m.tabs.get_mut(i) {
                        t.term.paste("/compact");
                        t.term.write("\r");
                        t.term.focus_next = true;
                    }
                }
                Act::OpenDir(d) => {
                    // the user's own file manager (tre-filemanager, called file-manager before) when installed, else the desktop's
                    let fm = if MAC { "open" } else { ["tre-filemanager", "file-manager"].into_iter().find(|f| in_path(f)).unwrap_or("xdg-open") };
                    let mut cmd = std::process::Command::new(fm);
                    cmd.arg(&d);
                    self.m.out.launch(cmd);
                }
                Act::OpenFile(f) => {
                    let mut cmd = std::process::Command::new(if MAC { "open" } else { "xdg-open" });
                    cmd.arg(&f);
                    self.m.out.launch(cmd);
                }
                Act::PickIcon(key, title, cwd) => self.v.icon_pick = Some(IconPick::new(key, title, cwd, String::new())),
                Act::Unpin(key) => self.m.icons.pin(&key, "", None),
                Act::Delete(id) => {
                    // in use (a claude outside the app, a background job): say so instead of asking
                    let busy = cs::busy(&self.m.out.places.claude, &self.m.sessions);
                    match self.m.sessions.iter().find(|s| s.id == id).map(|s| (cs::title(s), busy.get(&s.id))) {
                        Some((title, Some(why))) => self.v.toast(format!("“{title}” can't be deleted now: {why}"), ctx),
                        Some(_) => self.v.delete_ask = Some(DeleteAsk { id, tab: None }),
                        None => {}
                    }
                }
                Act::CloseDelete(i) => {
                    let tab = self.m.tabs.get(i).map(|t| (t.id, t.session.clone()));
                    if let Some((tab, Some(id))) = tab.filter(|(_, id)| self.m.info(id).is_some()) {
                        // closing this tab wouldn't free it (a background job, another tab): say so before closing anything.
                        // A claude outside the app shows here as this tab's own; that case waits, then says (tick).
                        let job = cs::busy(&self.m.out.places.claude, &self.m.sessions).get(&id) == Some(&cs::JOB);
                        let other_tab = self.m.tabs.iter().filter(|t| t.session.as_deref() == Some(&id)).count() > 1;
                        if job || other_tab {
                            let title = self.m.info(&Some(id.clone())).map(cs::title).unwrap_or_default();
                            let why = if job { cs::JOB } else { "another tab has it open" };
                            self.v.toast(format!("“{}” can't be deleted now: {why}", short(&title)), ctx);
                        } else {
                            self.v.delete_ask = Some(DeleteAsk { id, tab: Some(tab) });
                        }
                    }
                }
                Act::Cleanup => self.v.cleanup = Some(self.cleanup_for()),
                Act::Undo => {
                    if let Some((entries, _)) = self.v.undo.take() {
                        self.restore(entries, ctx);
                    }
                }
                Act::Quit => self.quit_for_real(ctx),
                Act::Task(i, tool_use) => {
                    if i < self.m.tabs.len() {
                        self.shrink_tool(i);
                        self.v.sel = Some(i);
                        self.v.open_task(&self.m, i, tool_use);
                        // the terminal under it isn't drawn: nothing holds the keyboard, and Esc is the view's
                        ctx.memory_mut(|m| m.stop_text_input());
                    }
                }
                Act::SubFold(id, open) => {
                    self.v.sub_open.insert(id, open);
                    if !open {
                        self.v.sub_more.remove(&id);
                    }
                }
                Act::SubMore(id, n) => {
                    if n == 0 {
                        self.v.sub_more.remove(&id);
                    } else {
                        self.v.sub_more.insert(id, n);
                        self.v.sub_open.insert(id, true);
                    }
                }
                Act::ToggleTree => {
                    self.v.ui.tree_hidden = !self.v.ui.tree_hidden;
                    self.v.save_ui();
                }
                Act::Pin(key, cwd, icon) => self.m.icons.pin(&key, &cwd, icon),
                Act::EditIconRules => {
                    let mut cmd = std::process::Command::new(if MAC { "open" } else { "xdg-open" });
                    if MAC {
                        cmd.arg("-t");
                    }
                    cmd.arg(crate::icons::Icons::config_path());
                    self.m.out.launch(cmd);
                }
                Act::Trash(ids) => {
                    let list = self.m.sessions.iter().filter(|s| ids.contains(&s.id)).cloned().collect();
                    self.trash(list, ctx);
                }
                Act::Restore(entries) => {
                    self.restore(entries, ctx);
                    self.refresh_cleanup_trash();
                }
                Act::EmptyTrash(entries) => {
                    if self.m.demo {
                        self.v.toast("Demo: nothing deleted".into(), ctx);
                    } else {
                        let failed = entries.iter().filter(|e| cs::trash::remove(e).is_err()).count();
                        if failed > 0 {
                            self.v.toast(format!("{failed} couldn't be deleted"), ctx);
                        }
                        self.refresh_cleanup_trash();
                    }
                }
                Act::CloseNow(id) => {
                    if let Some(i) = self.m.tabs.iter().position(|t| t.id == id) {
                        self.close(i);
                    }
                }
                Act::DeleteNow(id, tab) => self.delete_now(id, tab, ctx),
                Act::Kill(p, force) => match crate::sysmon::stop(p.pid, p.start, force) {
                    Ok(()) if force => self.v.toast(format!("Killed “{}”", p.name), ctx),
                    Ok(()) => self.m.stopping.push((p, self.m.clock.elapsed().as_secs_f64())),
                    Err(e) => self.v.toast(format!("Couldn't kill “{}”: {e}", p.name), ctx),
                },
                Act::QuitNow => {
                    self.leave();
                    #[cfg(target_os = "macos")]
                    quit_guard::ALLOW.store(true, std::sync::atomic::Ordering::Relaxed);
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                Act::Restart => self.restart(ctx),
                Act::Rescan => self.m.last_scan = -100.0,
                Act::TokensRefresh => {
                    if let Some(n) = self.m.out.migrate_tokens() {
                        self.v.toast(format!("The old claude-switch token is now saved as “{n}”"), ctx);
                    }
                    self.m.reload_tokens(true);
                }
                Act::Reopen(i, account) => self.request_reopen(ctx, i, account),
                Act::ReopenNow(id, account) => {
                    if let Some(i) = self.m.tabs.iter().position(|t| t.id == id) {
                        self.reopen(ctx, i, account);
                    }
                }
                Act::SwitchMachine(name) => self.start_switch(ctx, name),
                Act::ReopenStale => self.reopen_stale(ctx),
                Act::AddToken(name, token) => self.add_token(ctx, name, token),
                Act::Tool(id, tool, on) => {
                    let Some(i) = self.m.tabs.iter().position(|t| t.id == id) else { continue };
                    let t = &mut self.m.tabs[i];
                    if !t.tools.git {
                        t.git_at = None; // opened anew: on the repo Claude works in now
                    }
                    t.tools.set(tool, on);
                    if tool == Tool::Terminal {
                        t.in_shell = on;
                        if on && t.shells.is_empty() {
                            t.tools.set(tool, false); // until a shell has started
                            self.add_shell(ctx, i);
                        }
                    }
                    self.v.refocus_terminal();
                    self.save_tabs();
                }
                Act::Page(id, name, shell) => {
                    let Some(i) = self.m.tabs.iter().position(|t| t.id == id) else { continue };
                    let mut dirs: Vec<String> = vec![];
                    for d in shell.iter().chain([&self.m.tabs[i].cwd]).chain(self.m.repos(i)) {
                        if !dirs.contains(d) {
                            dirs.push(d.clone());
                        }
                    }
                    self.v.beside.insert(id, Beside::new(What::Page(PageView::new(name, dirs, ctx.clone()))));
                    self.v.drop_panes();
                    if self.m.tabs[i].tools.max.take().is_some() {
                        self.save_tabs(); // the tool window it was clicked in goes back beside it
                    }
                    ctx.memory_mut(|m| m.stop_text_input()); // Esc is the page's
                }
                Act::Typing(id, shell) => {
                    if let Some(t) = self.m.tabs.iter_mut().find(|t| t.id == id) {
                        t.in_shell = shell.is_some();
                        shell.into_iter().for_each(|p| t.shells.focus(p));
                    }
                }
                Act::ToolMax(id, tool) => {
                    if let Some(t) = self.m.tabs.iter_mut().find(|t| t.id == id && t.tools.on(tool)) {
                        t.tools.max = (t.tools.max != Some(tool)).then_some(tool);
                        self.v.refocus_terminal();
                        self.save_tabs();
                    }
                }
                Act::ShellNew(id) => {
                    if let Some(i) = self.m.tabs.iter().position(|t| t.id == id) {
                        self.add_shell(ctx, i);
                        self.save_tabs();
                    }
                }
                Act::ShellSplit(id, down) => {
                    let Some((i, p)) = self.m.shell(id) else { continue };
                    let dir = p.term.cwd().unwrap_or_else(|| p.cwd.clone());
                    if let Some(new) = self.new_shell(ctx, dir) {
                        self.m.tabs[i].in_shell = true;
                        if let Err(p) = self.m.tabs[i].shells.split(id, down, new) {
                            self.end_shell(p);
                        }
                    }
                    self.save_tabs();
                }
                Act::ShellClose(ids) => {
                    let mut busy = false;
                    for p in self.m.tabs.iter_mut().flat_map(|t| t.shells.panes_mut()).filter(|p| ids.contains(&p.id)) {
                        p.job = p.term.job(); // as it is now, not a second ago
                        busy |= p.job.is_some();
                    }
                    if busy {
                        self.v.shell_ask = Some(ids);
                    } else {
                        ids.into_iter().for_each(|id| self.close_shell(id));
                    }
                }
                Act::ShellCloseNow(ids) => ids.into_iter().for_each(|id| self.close_shell(id)),
                Act::ShellSel(id, n) => {
                    let Some(t) = self.m.tabs.iter_mut().find(|t| t.id == id) else { continue };
                    let Some(focus) = t.shells.groups.get(n).map(|g| g.focus) else { continue };
                    t.shells.focus(focus);
                    t.in_shell = true;
                    self.v.refocus_terminal();
                    self.save_tabs();
                }
                Act::GitOpen(id, root) => {
                    if let Some(t) = self.m.tabs.iter_mut().find(|t| t.id == id) {
                        t.tools.set(Tool::Git, true);
                        t.git_at = Some(root);
                        self.save_tabs();
                    }
                }
                Act::GitRepo(id, repo) => {
                    let Some(i) = self.m.tabs.iter().position(|t| t.id == id) else { continue };
                    // the one Claude works in: followed again
                    let newest = self.m.repos(i).first().cloned();
                    let t = &mut self.m.tabs[i];
                    t.git_pick = repo.filter(|r| Some(r) != newest.as_ref());
                    t.git_at = None;
                }
                Act::Commit(root, what, push) => {
                    let r = root.clone();
                    self.git_run(ctx, "Committing…", root, move |b| {
                        let done = git::commit(b, &r, &what);
                        let plan = (push && done.is_ok()).then(|| git::push_plan(b, &r));
                        GitDone::Commit(what, done, plan)
                    });
                }
                Act::PushAsk(root) => {
                    let r = root.clone();
                    self.git_run(ctx, READING, root, move |b| GitDone::Plan(git::push_plan(b, &r)));
                }
                Act::PushNow(root, plan) => {
                    let r = root.clone();
                    self.git_run(ctx, "Pushing…", root, move |b| {
                        if git::moved(b, &r, &plan) {
                            return GitDone::Moved(plan.branch, git::push_plan(b, &r));
                        }
                        let done = git::push(b, &r, &plan);
                        GitDone::Push(plan, done)
                    });
                }
                Act::PatchAsk(root, of, name) => {
                    let kept = self.v.ui.patch_dir.as_ref().map(PathBuf::from).filter(|d| d.is_dir());
                    let dir = kept.unwrap_or_else(|| self.m.out.patches.clone());
                    let name = git::patch_name(&name);
                    // a name that is free
                    let free = (1..).map(|n| dir.join(if n == 1 { name.clone() } else { name.replace(".patch", &format!("-{n}.patch")) })).find(|p| !p.exists());
                    let path = cs::tilde(&free.unwrap_or(dir).to_string_lossy());
                    self.v.patch_dlg = Some(PatchDlg { root, of, path, why: String::new(), browse: None });
                }
                Act::PatchMake(root, of, to) => {
                    let to = to.map(|t| PathBuf::from(cs::folders::expand(t.trim(), &cs::home())));
                    if let Some(d) = &mut self.v.patch_dlg {
                        d.why.clear();
                        if to.as_ref().is_some_and(|p| !p.is_absolute() || p.file_name().is_none()) {
                            d.why = "Write the file's whole path: ~/Downloads/fix.patch".into();
                            continue;
                        }
                    }
                    let r = root.clone();
                    self.git_run(ctx, PATCHING, root, move |b| {
                        let made = git::patch_set(b, &r, &of).and_then(|p| match &to {
                            Some(path) => git::save_new(b, path, &p).map(|_| p),
                            None => Ok(p),
                        });
                        GitDone::Patch(of, to, made)
                    });
                }
                Act::ShellBar(id, path, at) => {
                    let Some(t) = self.m.tabs.iter_mut().find(|t| t.id == id) else { continue };
                    let sel = t.shells.sel;
                    if let Some(g) = t.shells.groups.get_mut(sel) {
                        g.root.set_at(&path, at);
                    }
                }
                Act::Scroll(s, dir) => {
                    if let Some(t) = self.m.tabs.get_mut(s) {
                        t.term.scroll(dir);
                        ctx.request_repaint();
                    }
                }
                Act::NewDlg(dir) => {
                    let mut dirs: Vec<String> = vec![];
                    for s in &self.m.sessions {
                        if let Some(c) = &s.cwd && !dirs.contains(c) && Path::new(c).is_dir() {
                            dirs.push(c.clone());
                        }
                        if dirs.len() >= 12 {
                            break;
                        }
                    }
                    let dirs = dirs.iter().map(|d| cs::tilde(d)).collect();
                    let path = dir.map(|d| cs::tilde(&d)).unwrap_or_default();
                    self.v.new_dlg = Some(NewDlg { path, dirs, shown: vec![], shown_for: None, sel: None, cursor_end: true, browse: None });
                }
            }
        }
    }
}
