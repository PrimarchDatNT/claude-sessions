//! A tab: a session in a terminal, its shells and which tool windows are open beside it.
use crate::shells::{HasId, Shells};
use crate::term::Terminal;
use crate::tokens::Account;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub(super) enum State {
    #[default]
    Idle,
    Running,
    /// Claude finished its turn and waits for you (background jobs may still run: see Tab::bg)
    Waiting,
    /// Claude stopped but carries on by itself: its subagents or workflows are working, or a wakeup is scheduled
    Background,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Kind {
    Rust,
    Android,
    Web,
    Home,
    Folder,
}

pub(super) struct Tab {
    pub(super) id: u64,
    /// the PTY keeper's id of its session (src/ptyd.rs); None: the terminal lives inside the app (demo tabs,
    /// no keeper) and ends with it
    pub(super) sid: Option<u64>,
    pub(super) cwd: String,
    pub(super) session: Option<String>,
    pub(super) term: Terminal,
    pub(super) state: State,
    pub(super) attention: bool,
    pub(super) notified: bool,
    /// its last turn died on an API error, and nothing has come from a later one
    pub(super) failed: bool,
    pub(super) demo_title: Option<String>,
    /// Claude has started its session here (SessionStart hook). Until then the app watches for claude
    /// exiting because the folder isn't trusted, to close the tab.
    pub(super) started: bool,
    pub(super) claude_seen: bool,
    /// when the tab was opened (egui time), for the loading line's seconds
    pub(super) opened: f64,
    /// its program has drawn something; until then the terminal shows a loading line
    pub(super) loaded: bool,
    /// background work the last Stop left running (a server, a training run, subagents…)
    pub(super) bg: Vec<crate::hooks::BgTask>,
    /// wakeups the last Stop left scheduled
    pub(super) crons: usize,
    /// when Claude last took a prompt, stopped or asked for you (ms): a status of its own from before is stale
    pub(super) changed_ms: u64,
    /// the token its claude was started on (Machine: whatever the whole machine used then)
    pub(super) account: Account,
    /// what that was called when it started ("login", a token's name…); None: not known (a tab from before)
    pub(super) started_with: Option<String>,
    /// which token that was, for telling a change from a rename: "login", or the token's last 6 characters; None: not known
    pub(super) started_key: Option<String>,
    /// its claude was asked to end and the same session starts again on another account once the terminal has exited
    pub(super) reopening: Option<Reopening>,
    /// the session's own shells, in the tool window beside Claude (src/toolwin.rs)
    pub(super) shells: Shells<Pane>,
    /// what is open at the right of Claude
    pub(super) tools: Tools,
    /// the keyboard was last in its shells, not in Claude's terminal: where it goes back to (pass_refocus)
    pub(super) in_shell: bool,
    /// the repo the Git window shows: picked by hand
    pub(super) git_pick: Option<String>,
    /// else the one Claude worked in when it was opened: it stays while the window is open, a message is typed for it
    pub(super) git_at: Option<String>,
}

/// A shell of a session's, in its tool window.
pub(super) struct Pane {
    pub(super) id: u64,
    /// the PTY keeper's id of it, as a tab's (Tab::sid)
    pub(super) sid: Option<u64>,
    /// the folder it started in
    pub(super) cwd: String,
    pub(super) term: Terminal,
    /// the program running in it now, read once a second (tick); None: it waits at its prompt
    pub(super) job: Option<String>,
}

impl Pane {
    /// What its tab is called: the program running in it, else the folder it started in.
    pub(super) fn name(&self) -> String {
        let dir = || Path::new(&self.cwd).file_name().map_or(self.cwd.clone(), |f| f.to_string_lossy().into_owned());
        self.job.clone().unwrap_or_else(dir)
    }
}

impl HasId for Pane {
    fn id(&self) -> u64 {
        self.id
    }
}

/// A tool window beside Claude.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
pub(crate) enum Tool {
    Terminal,
    Git,
}

/// The tool windows a session has open, Git over its shells; `max`: one of them has all the room, Claude's too.
#[derive(Clone, Copy, PartialEq, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Tools {
    pub(super) git: bool,
    pub(super) terminal: bool,
    pub(super) max: Option<Tool>,
}

impl Tools {
    pub(super) fn on(self, tool: Tool) -> bool {
        match tool {
            Tool::Git => self.git,
            Tool::Terminal => self.terminal,
        }
    }

    /// Open, and not behind the other one maximized.
    pub(super) fn shown(self, tool: Tool) -> bool {
        self.on(tool) && self.max.is_none_or(|m| m == tool)
    }

    pub(super) fn set(&mut self, tool: Tool, on: bool) {
        match tool {
            Tool::Git => self.git = on,
            Tool::Terminal => self.terminal = on,
        }
        // the maximized one closed, or the other one asked for: Claude is back too
        if self.max.is_some_and(|m| (m == tool) != on) {
            self.max = None;
        }
    }
}

/// A tab waiting for its claude to end before the session resumes on `account`.
pub(super) struct Reopening {
    pub(super) account: Account,
    /// when it was asked (`term::clock`)
    pub(super) since: f64,
    /// "still waiting" said
    pub(super) told: bool,
}

/// How long a reopening tab waits for its claude to end before saying so
pub(super) const REOPEN_WAIT: f64 = 10.0;

impl Tab {
    /// Runs on the machine's token and the machine has changed since it started (`machine`: its key). A tab that doesn't
    /// know what it started on isn't stale.
    pub(super) fn stale(&self, machine: &str) -> bool {
        self.account == Account::Machine && self.started_key.as_deref().is_some_and(|k| k != machine)
    }

    /// background jobs that don't wake Claude soon: shells (servers, training), monitors
    pub(super) fn jobs(&self) -> usize {
        self.bg.iter().filter(|t| !t.wakes_claude()).count()
    }
    /// counted on the app's icon. Not while Claude works: it went on by itself after an API error (a queued prompt)
    pub(super) fn waits(&self) -> bool {
        self.attention && self.state != State::Running
    }
    /// what closing this tab would end: Claude's work and the programs running in its shells
    pub(super) fn would_end(&self) -> Option<String> {
        let jobs: Vec<&str> = self.shells.panes().iter().filter_map(|p| p.job.as_deref()).collect();
        let shells = (!jobs.is_empty()).then(|| format!("in its terminal: {}", jobs.join(", ")));
        match (self.at_stake(), shells) {
            (Some(a), Some(b)) => Some(format!("{a}; {b}")),
            (a, b) => a.or(b),
        }
    }
    /// what stopping its Claude would stop, for the confirmations; None when nothing
    pub(super) fn at_stake(&self) -> Option<String> {
        let work = self.bg.iter().map(|t| t.what.clone()).collect::<Vec<_>>().join(", ");
        match (self.state == State::Running, self.bg.is_empty()) {
            (true, true) => Some("Claude is working".into()),
            (true, false) => Some(format!("Claude is working; background: {work}")),
            (false, false) => Some(format!("background: {work}")),
            (false, true) => None,
        }
    }
}

/// A title cut to 32 characters, for messages
pub(super) fn short(t: &str) -> String {
    if t.chars().count() > 32 { t.chars().take(31).collect::<String>() + "…" } else { t.to_string() }
}
