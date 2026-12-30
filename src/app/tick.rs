//! What goes on by itself: hook events, the session list read again, notifications, tabs that ended.
use crate::app::App;
#[cfg(target_os = "macos")]
use crate::app::quit::quit_guard;
use crate::app::tab::{State, Tab, Tool, short};
use crate::app::view::KillAsk;
use crate::term;
use cs::Info;
use eframe::egui;
use std::collections::HashMap;

/// what a rescan finds: the sessions, the claudes running them (session path → pid) and whether each of those is
/// mid-turn (path → busy, since when in ms)
pub(super) struct Scan {
    pub(super) sessions: Vec<Info>,
    pub(super) running: HashMap<String, u32>,
    pub(super) busy: HashMap<String, (bool, u64)>,
    /// session path → when the claude running it started (ms)
    pub(super) started: HashMap<String, u64>,
}

fn scan(b: &cs::Blocking) -> Scan {
    let sessions = cs::load_sessions(b);
    let running = cs::running(&sessions);
    let busy = running.iter().filter_map(|(path, pid)| Some((path.clone(), cs::claude_busy(*pid)?))).collect();
    let started = running.iter().filter_map(|(path, pid)| Some((path.clone(), cs::claude_started(*pid)?))).collect();
    Scan { sessions, running, busy, started }
}

impl App {
    /// at startup, so the first frame already has the list: the window waits for it (no frame yet to freeze)
    pub(super) fn rescan(&mut self) {
        self.apply_scan(cs::Blocking::spawn(scan).join().expect("the session scan panicked"));
    }

    /// later rescans run off the UI thread; the result arrives in logic()
    fn rescan_in_background(&mut self, ctx: &egui::Context) {
        if !self.m.out.scans {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = ctx.clone();
        cs::Blocking::spawn(move |b| {
            let _ = tx.send(scan(b));
            ctx.request_repaint();
        });
        *self.m.scanning.get() = Some(rx);
    }

    pub(super) fn apply_scan(&mut self, scan: Scan) {
        let Scan { sessions, running, busy, started } = scan;
        self.m.sessions = sessions;
        self.m.claude_started = started;
        self.m.claudes = running.iter().map(|(path, pid)| (*pid, path.clone())).collect();
        self.m.icons.learn_pin_dirs(self.m.sessions.iter().map(|s| (s.id.as_str(), s.cwd.as_deref().unwrap_or(""))));
        let open: Vec<&str> = self.m.tabs.iter().filter_map(|t| t.session.as_deref()).collect();
        self.m.elsewhere = running.into_iter().filter(|(path, _)| !open.iter().any(|id| path.contains(id))).collect();
        // what the hooks don't tell, from Claude's own status when it was set after the tab's last change: busy in a
        // turn no prompt started (a background task finished, a wakeup fired), idle after one that ended without a
        // Stop (Esc, an API error). A Stop hook still says the rest.
        if !self.m.demo {
            for t in self.m.tabs.iter_mut().filter(|t| t.started) {
                let Some(id) = t.session.as_deref() else { continue };
                let Some(&(b, at)) = busy.iter().find(|(path, _)| path.contains(id)).map(|(_, status)| status) else { continue };
                if at > t.changed_ms && b != (t.state == State::Running) {
                    t.state = if b { State::Running } else { State::Waiting };
                }
            }
        }
    }

    pub(super) fn hook_events(&mut self, ctx: &egui::Context) {
        // you can see the window: focused, and not covered or minimized (macOS keeps a covered window focused)
        let focused = !self.m.hiding && ctx.input(|i| i.viewport().focused.unwrap_or(true) && i.viewport().visible() != Some(false));
        let only = self.m.backlog_only.take();
        for ev in self.m.tail.poll() {
            if only.as_ref().is_some_and(|o| !o.contains(&ev.tab)) {
                continue;
            }
            let Some(i) = self.m.tabs.iter().position(|t| t.id == ev.tab) else { continue };
            let visible = focused && self.v.sel == Some(i) && !self.v.covered(&self.m, i);
            let mut alert = None;
            {
                let t = &mut self.m.tabs[i];
                if !ev.session.is_empty() && t.session.as_deref() != Some(ev.session.as_str()) {
                    t.session = Some(ev.session.clone());
                    self.m.last_scan = -100.0;
                }
                // after a turn that died, all but Claude's reminder a minute later is another turn's, with a
                // notification of its own (a queued prompt or a finished subagent starts one with no new prompt)
                if t.failed && !ev.msg.contains("waiting for your input") {
                    t.failed = false;
                    t.notified = false;
                }
                match ev.event.as_str() {
                    "UserPromptSubmit" => {
                        t.state = State::Running;
                        t.changed_ms = ev.ms;
                        t.attention = false;
                        t.notified = false;
                    }
                    "Stop" => {
                        t.bg = crate::hooks::work(&ev.bg);
                        t.crons = ev.crons;
                        t.changed_ms = ev.ms;
                        let jobs = t.jobs();
                        if t.bg.iter().any(|b| b.wakes_claude()) || (t.bg.is_empty() && t.crons > 0) {
                            // its agents or a wakeup bring it back by itself: nothing for you yet
                            t.state = State::Background;
                        } else {
                            t.state = State::Waiting;
                            if !visible {
                                t.attention = true;
                                alert = Some(match jobs {
                                    0 => "Claude is done and waiting for you".to_string(),
                                    1 => format!("Claude stopped · still running: {}", t.bg[0].what),
                                    n => format!("Claude stopped · {n} background jobs still running"),
                                });
                            }
                        }
                    }
                    // the turn died on an API error (no Stop then). changed_ms stays: Claude goes on at once with a
                    // prompt queued meanwhile (its UserPromptSubmit came when it was typed) and may have set its
                    // busy status before this hook ran, so the next scan has the last word
                    "StopFailure" => {
                        t.state = State::Waiting;
                        t.failed = true;
                        if !visible {
                            t.attention = true;
                            // also when this turn had its one notification (a permission prompt): this is other news
                            t.notified = false;
                            alert = Some(if ev.msg.is_empty() { "Claude stopped on an API error".into() } else { format!("Claude stopped · {}", ev.msg) });
                        }
                    }
                    // Claude's "waiting for your input" a minute after a Stop means nothing while its agents work
                    "Notification" if t.state == State::Background && ev.msg.contains("waiting for your input") => {}
                    "Notification" => {
                        // a permission prompt, or Claude's "waiting for your input" a minute after Stop
                        t.state = State::Waiting;
                        t.changed_ms = t.changed_ms.max(ev.ms);
                        if !visible {
                            t.attention = true;
                        }
                        alert = Some(if ev.msg.is_empty() { "Claude needs you".into() } else { ev.msg.clone() });
                    }
                    "SessionStart" => t.started = true,
                    "SessionEnd" => {
                        t.state = State::Idle;
                        t.bg.clear();
                        t.crons = 0;
                    }
                    _ => {}
                }
            }
            self.save_tabs();
            if let Some(body) = alert {
                // one desktop notification per turn, only when you can't see that tab
                if !visible && !self.m.tabs[i].notified && !self.m.demo {
                    self.m.tabs[i].notified = true;
                    let title = self.m.tab_title(&self.m.tabs[i]);
                    self.m.out.notify(self.m.tabs[i].id, &title, &body);
                    if !focused {
                        // the Dock icon bounces once (macOS); the taskbar entry asks for attention (Linux)
                        ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational));
                    }
                }
            }
        }
    }

    /// What goes on with or without a window: hook events, notifications, tab cleanup, the badge, asks from the
    /// tray. With the window closed to the tray `ctx` is a stand-in and the window-only work (rescans, the
    /// machine monitor) waits.
    pub(super) fn tick(&mut self, ctx: &egui::Context) {
        let now = self.m.clock.elapsed().as_secs_f64();
        if now - self.m.gave_back >= 60.0 {
            self.m.gave_back = now;
            crate::mem::give_back();
        }
        match self.m.scanning.get().as_ref().map(|rx| rx.try_recv()) {
            Some(Ok(scan)) => {
                *self.m.scanning.get() = None;
                self.apply_scan(scan);
            }
            Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => *self.m.scanning.get() = None,
            _ => {}
        }
        // one at a time; a rescan asked for meanwhile (last_scan reset) starts when this one is in
        if !self.m.hiding && self.m.scanning.get().is_none() && now - self.m.last_scan > 3.0 {
            self.m.last_scan = now;
            self.rescan_in_background(ctx);
            self.m.update_ready = self.m.keeper.is_some() && crate::ptyd::exe_changed();
            // testing aid: CSA_RESTART_FILE=path restarts (sessions kept) once that file appears
            if let Some(f) = std::env::var_os("CSA_RESTART_FILE").filter(|_| self.m.keeper.is_some()) && std::fs::remove_file(&f).is_ok() {
                self.restart(ctx);
            }
        }
        ctx.request_repaint_after(std::time::Duration::from_secs(1));
        // every tab's terminal events (a background tab's exit or the replies its shell waits for), and only
        // the tab on screen draws frames for its output
        let window_shown = !self.m.hiding && ctx.input(|i| i.viewport().visible() != Some(false) && i.viewport().minimized != Some(true));
        // the selected tab is seen: its attention mark goes
        if let Some(s) = self.v.sel.filter(|&s| window_shown && !self.v.covered(&self.m, s)) && ctx.input(|i| i.viewport().focused.unwrap_or(true)) {
            self.m.tabs[s].attention = false;
        }
        // icons.toml and terminal.toml, read again when they change
        if now - self.m.last_icon_check > 2.0 {
            self.m.last_icon_check = now;
            self.m.reload_tokens(false);
            match self.m.icons.reload_if_changed() {
                Some(Ok(())) => self.v.toast("Reloaded the icon rules (icons.toml)".into(), ctx),
                Some(Err(e)) => self.v.toast(e, ctx),
                None => {}
            }
            match self.m.reload_own_look() {
                Some(Ok(())) => self.v.toast("Reloaded the terminal colors and font size (terminal.toml)".into(), ctx),
                Some(Err(e)) => self.v.toast(format!("terminal.toml has an error, keeping the old look: {e}"), ctx),
                None => {}
            }
        }
        self.poll_switch(ctx);
        // the tray's "Show" (the window is there: to the front) and "Quit"
        while let Some(a) = if self.m.hiding { None } else { crate::tray::take() } {
            match a {
                crate::tray::Ask::Show => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    self.v.refocus_terminal();
                }
                crate::tray::Ask::Quit => self.quit_for_real(ctx),
            }
        }
        self.m.mon.want(window_shown && !self.v.ui.tree_hidden);
        self.m.mon.want_procs(window_shown && !self.v.ui.tree_hidden && !self.v.ui.machine_folded && self.v.procs.is_some());
        // a process asked to quit: say when it has, or offer to force it after 3 s
        if !self.m.stopping.is_empty() {
            if now - self.m.stop_check >= 0.25 {
                self.m.stop_check = now;
                for (p, at) in std::mem::take(&mut self.m.stopping) {
                    if !crate::sysmon::alive(p.pid, p.start) {
                        self.v.toast(format!("“{}” has quit", p.name), ctx);
                    } else if now - at >= 3.0 && self.v.kill_ask.is_none() {
                        self.v.kill_ask = Some(KillAsk { p, force: true });
                    } else {
                        self.m.stopping.push((p, at));
                    }
                }
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }
        // sessions deleted more than a week ago go for good: at start and every hour (the app runs for weeks in the tray)
        if !self.m.demo && now - self.m.purged >= 3600.0 {
            self.m.purged = now;
            let places = self.m.out.places.clone();
            std::thread::spawn(move || cs::trash::purge(&places, jiff::Timestamp::now().as_second() as u64));
        }
        // tabs closed to delete their session: once their claude has quit (cs::busy), to the trash; 10 s at most
        if !self.m.close_then_delete.is_empty() && now - self.m.close_check >= 0.5 {
            self.m.close_check = now;
            let busy = cs::busy(&self.m.out.places.claude, &self.m.sessions);
            let (mut ready, mut stuck) = (vec![], vec![]);
            for (id, at, claude) in std::mem::take(&mut self.m.close_then_delete) {
                let Some(s) = self.m.sessions.iter().find(|s| s.id == id) else { continue };
                let quit = claude.is_none_or(|(pid, start)| !crate::sysmon::alive(pid, start));
                match busy.get(&id).copied() {
                    None if quit => ready.push(s.clone()),
                    why if term::clock() - at > 10.0 => {
                        stuck.push(format!("“{}” wasn't deleted: {}", short(&cs::title(s)), why.unwrap_or("its claude hasn't quit")))
                    }
                    _ => self.m.close_then_delete.push((id, at, claude)),
                }
            }
            if !ready.is_empty() {
                self.trash(ready, ctx);
            }
            if !stuck.is_empty() {
                self.v.toast(stuck.join(" · "), ctx);
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(500));
        }
        let read_jobs = now - self.m.last_job_check >= 1.0;
        if read_jobs {
            self.m.last_job_check = now;
        }
        let covered_tab = self.v.log_view.as_ref().map(|v| v.tab).or(self.v.task_view.as_ref().map(|v| v.tab));
        for (i, t) in self.m.tabs.iter_mut().enumerate() {
            t.term.drain_events(ctx, &self.m.tpal);
            t.term.set_shown(window_shown && self.v.sel == Some(i) && covered_tab != Some(t.id) && t.tools.max.is_none() && !self.v.beside.get(&t.id).is_some_and(|b| b.front));
            let shells = window_shown && self.v.sel == Some(i) && t.tools.shown(Tool::Terminal);
            let front: Vec<u64> = t.shells.shown().filter(|_| shells).map(|g| g.root.panes().iter().map(|p| p.id).collect()).unwrap_or_default();
            for p in t.shells.panes_mut() {
                p.term.drain_events(ctx, &self.m.tpal);
                p.term.set_shown(front.contains(&p.id));
                if read_jobs {
                    p.job = p.term.job();
                }
            }
            // its first output ends the "starting" placeholder
            if !t.loaded && t.term.has_text() {
                t.loaded = true;
            }
        }
        // the open tabs' sub tasks: read while the tree shows them (or a task is shown)
        self.m.watch.poll();
        // screenshots: the Nth task listed under the selected tab (else the Nth newest), once its list is in
        if let (Some(n), Some(i)) = (self.m.demo_task, self.v.sel) {
            let claude = self.m.claude_since(i);
            let pick = self.m.sub_list(i).map(|(l, _)| {
                let shown = l.shown(claude).0;
                let k = if shown.is_empty() { l.tasks.len().checked_sub(n + 1) } else { shown.get(n).copied() };
                k.map(|k| l.tasks[k].tool_use.clone())
            });
            if let Some(pick) = pick {
                self.m.demo_task = None;
                if let Some(tool_use) = pick {
                    self.v.open_task(&self.m, i, tool_use);
                }
            }
        }
        let paths: Vec<String> = self.m.tabs.iter().filter_map(|t| self.m.info(&t.session).map(|s| s.path.clone())).collect();
        // with the tree hidden too: the status bar shows the branch Claude works on, and a first shell starts there
        self.m.watch.want(paths, window_shown);
        self.git_done(ctx);
        self.m.git.poll();
        self.v.beside.retain(|id, _| self.m.tabs.iter().any(|t| t.id == *id));
        let shown = self.v.sel.filter(|&s| window_shown && s < self.m.tabs.len());
        if let Some(s) = shown.filter(|&s| self.m.tabs[s].tools.git && self.m.tabs[s].git_at.is_none()) {
            self.m.tabs[s].git_at = self.m.opens_on(s);
        }
        let want = shown.map(|s| self.git_want(s));
        self.m.git.want(want);
        self.hook_events(ctx);
        // a click on a tab's notification: that tab, in front
        for id in crate::notify::take_clicked() {
            if let Some(i) = self.m.tabs.iter().position(|t| t.id == id) {
                self.v.sel = Some(i);
                self.m.tabs[i].attention = false;
                self.v.drop_panes();
                self.v.refocus_terminal();
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
        }
        self.close_untrusted(ctx);
        // tabs whose shell exited (`exit`, or the terminal died) go away
        let before = self.m.tabs.len();
        // (a tab reopening has exited on purpose: `finish_reopens` resumes it in its place)
        self.finish_reopens(ctx);
        let gone = |t: &Tab| t.term.exited && t.reopening.is_none();
        let exited: Vec<usize> = (0..self.m.tabs.len()).filter(|&i| gone(&self.m.tabs[i])).collect();
        for &i in exited.iter().rev() {
            self.hang_up(i);
            let t = self.m.tabs.remove(i);
            self.end_shells(t);
        }
        // a shell that ended (`exit`) leaves the tool window
        let ended: Vec<u64> = self.m.tabs.iter().flat_map(|t| t.shells.panes()).filter(|p| p.term.exited).map(|p| p.id).collect();
        for id in ended {
            self.close_shell(id);
        }
        if self.m.tabs.len() != before {
            self.v.sel = if self.m.tabs.is_empty() { None } else { Some(self.v.sel.unwrap_or(0).min(self.m.tabs.len() - 1)) };
            self.save_tabs();
        }
        let badge = if self.m.demo { 0 } else { self.m.tabs.iter().filter(|t| t.waits()).count() };
        if badge != self.m.badge {
            self.m.badge = badge;
            crate::notify::set_badge(badge);
            crate::tray::set_waiting(badge);
        }
        // quitting stops Claude mid-turn and every tab's background jobs (a server, a training run): ask first while
        // any of that goes on. A window close (close button, Alt+F4)
        // is cancelled here; ⌘Q, the Dock's Quit and logout by quit_guard (macOS). The dialog is drawn in ui().
        let running = self.running();
        #[cfg(target_os = "macos")]
        {
            quit_guard::RUNNING.store(running, std::sync::atomic::Ordering::Relaxed);
            if quit_guard::ASKED.swap(false, std::sync::atomic::Ordering::Relaxed) {
                self.ask_quit(ctx);
            }
        }
        if ctx.input(|i| i.viewport().close_requested()) && !self.m.allow_quit {
            if !self.m.demo && crate::tray::can_hide() {
                // the window goes, the app stays in the tray (main.rs)
                self.m.hiding = true;
            } else if running > 0 {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.ask_quit(ctx);
            }
        }
    }
}
