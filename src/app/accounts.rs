//! Tokens: tried, added, the machine switched to one, a tab reopened with another.
use crate::app::App;
use crate::app::tab::{REOPEN_WAIT, Reopening, State, Tab, short};
use crate::term;
use crate::tokens::{self, Account};
use eframe::egui;

/// A token being tried with a `claude -p` call, and what is done with it once it works.
pub(super) struct SwitchJob {
    pub(super) rx: std::sync::mpsc::Receiver<Result<(), String>>,
    pub(super) then: Then,
}

/// What a token that works is for. The value is held only while it is tried.
pub(super) enum Then {
    /// the whole machine onto a saved token
    Machine { value: String },
    /// saved as `name`
    Add { name: String, value: String },
}

impl App {
    /// Tab `i` started again on `account`, in two steps so two claudes never write one transcript: here its claude is
    /// asked to end (as closing does) and the tab waits, showing it; `finish_reopens` (tick) resumes the session in the
    /// same place of the list once the terminal has exited, selection kept. False: not started.
    pub(super) fn reopen(&mut self, ctx: &egui::Context, i: usize, account: Account) -> bool {
        let Some(t) = self.m.tabs.get(i) else { return false };
        if t.reopening.is_some() {
            return false;
        }
        if t.session.is_none() {
            self.v.toast("This tab has no session yet: nothing to resume".into(), ctx);
            return false;
        }
        if self.m.demo {
            self.v.toast("Demo: nothing reopened".into(), ctx);
            return false;
        }
        self.hang_up(i);
        let t = &mut self.m.tabs[i];
        if t.sid.is_none() {
            t.term.hang_up(); // inside the app there is no keeper to do it
        }
        t.opened = term::clock();
        t.reopening = Some(Reopening { account, since: term::clock(), told: false });
        true
    }

    /// The tabs whose claude has ended resume their session on the account asked for (tick). A new tab id: what the old
    /// claude's hooks still say isn't the new one's. When the terminal can't start, the tab is closed and the session is
    /// left in Recent.
    pub(super) fn finish_reopens(&mut self, ctx: &egui::Context) {
        for i in 0..self.m.tabs.len() {
            let t = &mut self.m.tabs[i];
            let Some(r) = t.reopening.as_mut() else { continue };
            if !t.term.exited {
                if !r.told && term::clock() - r.since >= REOPEN_WAIT {
                    r.told = true;
                    let title = short(&self.m.tab_title(&self.m.tabs[i]));
                    self.v.toast(format!("“{title}” hasn't ended yet; it reopens when it does"), ctx);
                }
                continue;
            }
            let t = &mut self.m.tabs[i];
            let Some(Reopening { account, .. }) = t.reopening.take() else { continue };
            let (cwd, old, session) = (t.cwd.clone(), t.id, t.session.clone());
            let (cmd, shown, label, gone) = self.claude_command(session.as_deref(), &account);
            let id = self.m.next_id;
            self.m.next_id += 1;
            match self.spawn_tab(ctx, id, &cwd, &cmd) {
                Ok((term, sid)) => {
                    if self.v.log_view.as_ref().is_some_and(|v| v.tab == old) || self.v.task_view.as_ref().is_some_and(|v| v.tab == old) {
                        self.v.drop_panes();
                    }
                    self.v.sub_open.remove(&old);
                    self.v.sub_more.remove(&old);
                    let started_key = self.m.tokens.key_of(&shown);
                    // its shells go on: only its claude started again
                    let old_tab = &mut self.m.tabs[i];
                    let (shells, tools, git_pick) = (std::mem::take(&mut old_tab.shells), old_tab.tools, old_tab.git_pick.take());
                    let mut tab = Tab { id, sid, cwd, session, term, state: State::Idle, attention: false, notified: false, demo_title: None, failed: false, started: false, claude_seen: false, opened: term::clock(), loaded: false, bg: vec![], crons: 0, changed_ms: 0, account: shown, started_with: Some(label), started_key, reopening: None, shells, tools, in_shell: false, git_pick, git_at: None };
                    tab.term.focus_next = self.v.sel == Some(i);
                    self.m.tabs[i] = tab;
                    self.save_tabs();
                    let msg = gone.unwrap_or_else(|| format!("Reopened on {}", self.m.tabs[i].started_with.as_deref().unwrap_or("?")));
                    self.v.toast(msg, ctx);
                }
                Err(e) => {
                    eprintln!("claude-sessions: couldn't reopen tab {old}: {e}");
                    let title = short(&self.m.tab_title(&self.m.tabs[i]));
                    self.close(i);
                    self.v.toast(format!("couldn't reopen {title}; it's in Recent"), ctx);
                    return; // the tabs after it moved down one: the rest finish next tick
                }
            }
        }
    }

    /// Reopen a tab on another account, asking first when Claude is working in it (that stops it mid-turn)
    pub(super) fn request_reopen(&mut self, ctx: &egui::Context, i: usize, account: Account) {
        let Some(t) = self.m.tabs.get(i) else { return };
        if t.session.is_some() && t.at_stake().is_some() && !self.m.demo {
            self.v.reopen_ask = Some((t.id, account));
        } else {
            self.reopen(ctx, i, account);
        }
    }

    /// The tabs on the machine's token that started before it changed, reopened on it: not those Claude is working in
    /// (an idle one may hold a typed draft too, so this runs only on a click), which are named in the toast.
    pub(super) fn reopen_stale(&mut self, ctx: &egui::Context) {
        if self.m.demo {
            self.v.toast("Demo: nothing reopened".into(), ctx);
            return;
        }
        let (mut done, mut skipped) = (0, vec![]);
        for i in self.m.stale_tabs() {
            let t = &self.m.tabs[i];
            match t.at_stake() {
                Some(why) => skipped.push(format!("“{}” ({why})", short(&self.m.tab_title(t)))),
                None if self.reopen(ctx, i, Account::Machine) => done += 1,
                None => {}
            }
        }
        let mut msg = format!("Reopened {done} tab{}", if done == 1 { "" } else { "s" });
        if !skipped.is_empty() {
            msg += &format!(" · skipped {}", skipped.join(", "));
        }
        self.v.toast(msg, ctx);
    }

    /// The whole machine onto a saved token (Some(name)), once a `claude -p` call has tried it, or at once onto the
    /// /login account (None). One token check at a time.
    pub(super) fn start_switch(&mut self, ctx: &egui::Context, name: Option<String>) {
        if self.m.switch_job.get().is_some() {
            self.v.toast("A token is still being tried".into(), ctx);
            return;
        }
        let Some(name) = name else {
            let msg = match self.m.out.write_machine(None) {
                Ok(saved) => {
                    self.m.reload_tokens(true);
                    let kept = saved.map_or(String::new(), |n| format!(" · the token it was on is saved as “{n}”"));
                    format!("Whole machine now on {}{kept}{}", self.m.tokens.label(), self.stale_note())
                }
                Err(e) => format!("Couldn't switch: {e}"),
            };
            self.v.toast(msg, ctx);
            return;
        };
        match tokens::value_named(&self.m.out.tokens_dir, &name) {
            None => self.v.toast(format!("No saved token “{name}”"), ctx),
            Some(value) if !tokens::looks_like_token(&value) => self.v.toast(format!("“{name}” isn't a token from `claude setup-token`"), ctx),
            Some(value) => {
                let rx = self.m.out.check_token(&value, ctx);
                self.m.switching = Some(name);
                *self.m.switch_job.get() = Some(SwitchJob { rx, then: Then::Machine { value } });
            }
        }
    }

    /// " · N tabs still on the old token…", for a toast after the machine's account changed.
    fn stale_note(&self) -> String {
        let stale = self.m.stale_tabs().len();
        if stale == 0 { String::new() } else { format!(" · {stale} tab{} still on the old token: Token chip → Reopen", if stale == 1 { "" } else { "s" }) }
    }

    /// Token `token` (as pasted: cleaned as claude-switch cleans it) saved as `name`, once a `claude -p` call has tried it.
    pub(super) fn add_token(&mut self, ctx: &egui::Context, name: String, token: String) {
        let value = tokens::clean_token(&token);
        if self.m.switch_job.get().is_some() {
            self.v.toast("A token is still being tried".into(), ctx);
        } else if !tokens::valid_name(&name) || value.is_empty() {
            self.v.toast("Needs a name (letters, digits, . _ -) and a token".into(), ctx);
        } else if self.m.tokens.login_name.as_deref() == Some(name.as_str()) {
            self.v.toast(format!("“{name}” is the /login account's name: pick another"), ctx);
        } else if !tokens::looks_like_token(&value) {
            self.v.toast("Not a token from `claude setup-token` (sk-ant-oat…)".into(), ctx);
        } else {
            let rx = self.m.out.check_token(&value, ctx);
            self.m.switching = Some(format!("trying {name}"));
            *self.m.switch_job.get() = Some(SwitchJob { rx, then: Then::Add { name, value } });
        }
    }

    /// The token check in flight, once its reply is in (tick): what the token was for done, the tokens read again,
    /// the result toasted.
    pub(super) fn poll_switch(&mut self, ctx: &egui::Context) {
        use std::sync::mpsc::TryRecvError::{Disconnected, Empty};
        let reply = self.m.switch_job.get().as_ref().and_then(|j| match j.rx.try_recv() {
            Ok(r) => Some(r),
            Err(Disconnected) => Some(Err("the check ended without an answer".to_string())),
            Err(Empty) => None,
        });
        // the job is taken only once its reply is in: taken on an empty tick, the reply would have no receiver
        let Some(reply) = reply else { return };
        let Some(job) = self.m.switch_job.get().take() else { return };
        self.m.switching = None;
        let msg = match (job.then, reply) {
            (Then::Machine { value }, Ok(())) => match self.m.out.write_machine(Some(&value)) {
                Ok(saved) => {
                    self.m.reload_tokens(true);
                    let kept = saved.map_or(String::new(), |n| format!(" · the token it was on is saved as “{n}”"));
                    format!("Whole machine now on {}{kept}{}", self.m.tokens.label(), self.stale_note())
                }
                Err(e) => format!("Couldn't switch: {e}"),
            },
            (Then::Add { name, value }, Ok(())) => {
                let old = tokens::value_named(&self.m.out.tokens_dir, &name);
                // the machine was on the token this one replaces: it moves along
                let machine_on_old = old.as_ref().is_some_and(|o| *o != value && tokens::machine_value(&self.m.out.settings_file).as_ref() == Some(o));
                // saved first: a store that fails leaves the machine where it was, not on a token kept nowhere
                let msg = match self.m.out.store_token(&name, &value) {
                    Err(e) => format!("Couldn't add “{name}”: {e}"),
                    Ok(()) => {
                        let moved = machine_on_old.then(|| self.m.out.write_machine(Some(&value)));
                        let moved = match moved {
                            Some(Ok(copy)) => {
                                // the old token is gone from its name by now, so it was kept as manual-<last 6>: replaced on purpose, no copy
                                if let Some(n) = copy {
                                    let _ = std::fs::remove_file(self.m.out.token_file(&n));
                                }
                                " · the whole machine was on it: now on the new one"
                            }
                            Some(Err(_)) => " · the whole machine is still on the old one",
                            None => "",
                        };
                        format!("{} token “{name}”{moved}", if old.is_some() { "Replaced" } else { "Saved" })
                    }
                };
                self.m.reload_tokens(true);
                msg
            }
            (Then::Machine { .. }, Err(e)) => format!("Couldn't switch: {e}"),
            (Then::Add { name, .. }, Err(e)) => format!("Couldn't add “{name}”: {e}"),
        };
        self.v.toast(msg, ctx);
    }
}
