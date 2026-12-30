//! Screenshots and trials: tabs with made-up output (CSA_DEMO).
use crate::app::App;
use crate::app::saved::home;
use crate::app::tab::{Reopening, State, Tab, Tools};
use crate::shells::Shells;
use crate::term::{self, Terminal};
use crate::tokens::Account;
use eframe::egui;
use std::collections::HashMap;

impl App {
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
