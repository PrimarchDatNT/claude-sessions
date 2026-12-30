//! What the app reads, writes and starts outside itself, so that a test can stand in for it.
use crate::app::keys::MAC;
use crate::app::saved::{home, state_file};
use crate::term;
use crate::tokens;
use eframe::egui;
use std::path::{Path, PathBuf};

/// What the app reads, writes and starts outside itself: the user's own (`Outside::user`), or a test's
/// (`Outside::test`: a folder of its own, and the programs it would start listed instead).
pub(super) struct Outside {
    /// the sessions (~/.claude) and their trash
    pub(super) places: cs::trash::Places,
    /// where the open tabs are kept for the next start (None: not kept, as in demo runs)
    pub(super) tabs_file: Option<PathBuf>,
    /// pins and the first rules written to the user's files (not in demo runs and tests)
    pub(super) write_icons: bool,
    /// None: the programs run (a tab's shell, the file manager, the editor). Some: they're listed here instead, and
    /// a tab runs `cat`
    pub(super) started: Option<Vec<String>>,
    /// the terminal's own colors and font size (terminal.toml), read at start and again when it changes; None: the
    /// look alone
    pub(super) own_look_file: Option<PathBuf>,
    /// the saved tokens (claude-switch's folder, read and written as the script does) and Claude's settings.json
    /// (what the machine runs on)
    pub(super) tokens_dir: PathBuf,
    pub(super) settings_file: PathBuf,
    /// what a token check and the writes after it do
    pub(super) switch: SwitchBy,
    /// where a patch file is put, until another folder is chosen
    pub(super) patches: PathBuf,
    /// what Claude's hooks append to
    pub(super) events: PathBuf,
    /// whether the session list is read again as the app runs (tests keep the one they made)
    pub(super) scans: bool,
    /// tests: a tab's program that can't start
    #[cfg(test)]
    pub(super) broken_shell: bool,
}

/// What a token check (`claude -p`) and the writes after it do.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum SwitchBy {
    /// the check runs (on a thread); the files are written
    Run,
    /// the check is listed in `Outside::started` and passes; the files (a test's) are written
    List,
    /// nothing runs or is written: a demo or screenshot must never change the machine
    Never,
}

impl Outside {
    pub(super) fn user(demo: bool) -> Outside {
        Outside {
            places: cs::trash::Places::user(),
            tabs_file: (!demo).then(state_file),
            write_icons: !demo,
            started: None,
            own_look_file: Some(term::own_look_path()),
            // CSA_TOKENS_DIR and CSA_SETTINGS: screenshots with made-up tokens
            tokens_dir: std::env::var_os("CSA_TOKENS_DIR").map(PathBuf::from).unwrap_or_else(|| {
                std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| PathBuf::from(home()).join(".config")).join("claude-switch/tokens")
            }),
            settings_file: std::env::var_os("CSA_SETTINGS").map(PathBuf::from).unwrap_or_else(|| {
                std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(home()).join(".claude")).join("settings.json")
            }),
            patches: Some(cs::home().join("Downloads")).filter(|d| d.is_dir()).unwrap_or_else(|| cs::home().to_path_buf()),
            events: crate::hooks::events_path(),
            scans: true,
            switch: if demo { SwitchBy::Never } else { SwitchBy::Run },
            #[cfg(test)]
            broken_shell: false,
        }
    }

    /// A test's: its sessions and trash in `places`, nothing kept, programs listed instead of started.
    #[cfg(test)]
    pub(super) fn test(places: cs::trash::Places) -> Outside {
        let (tokens_dir, settings_file) = (places.claude.with_file_name("tokens"), places.claude.join("settings.json"));
        let (events, patches) = (places.claude.with_file_name("events.jsonl"), places.claude.with_file_name("work"));
        Outside { places, tabs_file: None, write_icons: false, started: Some(vec![]), own_look_file: None, tokens_dir, settings_file, switch: SwitchBy::List, patches, events, scans: false, broken_shell: false }
    }

    /// The saved tokens and the machine's, read now; None when nothing changed since `stamp`.
    pub(super) fn read_tokens(&self, stamp: &mut Option<tokens::Stamp>) -> Option<tokens::Tokens> {
        let now = tokens::stamp(&self.tokens_dir, &self.settings_file);
        if stamp.as_ref() == Some(&now) {
            return None;
        }
        *stamp = Some(now);
        Some(tokens::read(&self.tokens_dir, &self.settings_file))
    }

    pub(super) fn token_file(&self, name: &str) -> PathBuf {
        self.tokens_dir.join(format!("{name}.json"))
    }

    /// Token `value` tried with one `claude -p` call (`tokens::check`) on a thread: the reply through the receiver.
    pub(super) fn check_token(&mut self, value: &str, ctx: &egui::Context) -> std::sync::mpsc::Receiver<Result<(), String>> {
        match self.switch {
            SwitchBy::Run => tokens::check_on_thread(value.to_string(), self.tokens_dir.clone(), ctx.clone()),
            by => {
                if let Some(list) = self.started.as_mut().filter(|_| by == SwitchBy::List) {
                    let last6: String = value.chars().rev().take(6).collect::<Vec<_>>().into_iter().rev().collect();
                    list.push(format!("claude -p (token …{last6})"));
                }
                let (tx, rx) = std::sync::mpsc::channel();
                let _ = tx.send(if by == SwitchBy::List { Ok(()) } else { Err("demo: no token is tried".into()) });
                rx
            }
        }
    }

    /// The whole machine onto token `value` or /login (None) in settings.json (`tokens::set_machine`). Ok: the name a
    /// token no saved one had got on its way out.
    pub(super) fn write_machine(&self, value: Option<&str>) -> Result<Option<String>, String> {
        if self.switch == SwitchBy::Never {
            return Err("demo: the machine's account isn't changed".into());
        }
        tokens::set_machine(&self.tokens_dir, &self.settings_file, value)
    }

    /// Token `value` saved as `name` (`tokens::store`).
    pub(super) fn store_token(&self, name: &str, value: &str) -> Result<(), String> {
        if self.switch == SwitchBy::Never {
            return Err("demo: no token is saved".into());
        }
        tokens::store(&self.tokens_dir, name, value)
    }

    /// The old claude-switch's one token moved into the tokens folder (`tokens::migrate`), as the script does.
    pub(super) fn migrate_tokens(&self) -> Option<String> {
        if self.switch == SwitchBy::Never {
            return None;
        }
        tokens::migrate(&self.tokens_dir)
    }

    /// Opens what the person asked for (a folder, icons.toml) in its program.
    pub(super) fn launch(&mut self, cmd: std::process::Command) {
        match &mut self.started {
            None => {
                term::launch(cmd);
            }
            Some(list) => {
                let args: Vec<String> = cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
                list.push(format!("{} {}", cmd.get_program().to_string_lossy(), args.join(" ")));
            }
        }
    }

    pub(super) fn notify(&mut self, tab: u64, title: &str, body: &str) {
        match &mut self.started {
            None => crate::notify::send(tab, title, body),
            Some(list) => list.push(format!("notify: {body}")),
        }
    }

    /// The program a shell of the tool window runs (plain_shell); a test's: `sh`, listed.
    pub(super) fn shell_program(&mut self, cwd: &str) -> (String, Vec<String>) {
        match &mut self.started {
            None => plain_shell(),
            Some(list) => {
                list.push(format!("shell: {cwd}"));
                #[cfg(test)]
                if self.broken_shell {
                    return ("/no/such/shell".into(), vec![]);
                }
                ("/bin/sh".into(), vec![])
            }
        }
    }

    /// The program a new tab runs, given the claude command (`cmd`): the user's shell running it (shell_for).
    pub(super) fn tab_program(&mut self, cmd: &str) -> (String, Vec<String>) {
        match &mut self.started {
            None => shell_for(cmd),
            Some(list) => {
                list.push(format!("tab: {cmd}"));
                #[cfg(test)]
                if self.broken_shell {
                    return ("/no/such/shell".into(), vec![]);
                }
                ("/bin/cat".into(), vec![])
            }
        }
    }
}

/// The claude command: $CSA_CLAUDE, else the user's `cl` (a fish function; on macOS what a zsh/bash alias `cl`
/// stands for, since the tab's first shell doesn't read the rc files), else `claude`.
pub(super) fn default_claude() -> String {
    if let Ok(c) = std::env::var("CSA_CLAUDE") {
        return c;
    }
    let h = home();
    if !MAC && Path::new(&format!("{h}/.config/fish/functions/cl.fish")).exists() {
        return "cl".into();
    }
    // Linux: an alias or function `cl` in ~/.zshrc / ~/.bashrc; shell_for runs it from an interactive shell
    if !MAC && cs::rc_defines("cl") {
        return "cl".into();
    }
    if MAC && let Some(a) = [".zshrc", ".bashrc", ".bash_profile"].iter().find_map(|f| shell_alias(&format!("{h}/{f}"), "cl")) {
        return a;
    }
    "claude".into()
}

/// An executable `name` in $PATH
pub(super) fn in_path(name: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(name).is_file()))
}

/// `alias NAME='…'` (or "…", or bare) in a shell rc file → what it stands for.
fn shell_alias(file: &str, name: &str) -> Option<String> {
    let text = std::fs::read_to_string(file).ok()?;
    let prefix = format!("alias {name}=");
    let v = text.lines().filter_map(|l| l.trim_start().strip_prefix(&prefix)).next_back()?.trim();
    let v = v.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')).or_else(|| v.strip_prefix('"').and_then(|v| v.strip_suffix('"'))).unwrap_or(v);
    (!v.trim().is_empty()).then(|| v.trim().to_string())
}

/// The shell a tab runs, given the claude command: after claude exits the tab stays a shell in that dir.
/// Linux: fish -C for a fish user, else cs::login_shell_running ($SHELL; claude from an interactive child, so a
/// zsh/bash `cl` function works). macOS: the login shell ($SHELL, zsh by default): a login shell runs claude (PATH from
/// .zshenv/.zprofile, even when the app was started from Finder), then becomes an interactive one. Not an
/// interactive shell that execs another: powerlevel10k's gitstatus breaks when the new shell keeps the pid.
fn shell_for(cmd: &str) -> (String, Vec<String>) {
    if !MAC {
        return if cs::fish_user() { ("fish".into(), vec!["-C".into(), cmd.into()]) } else { cs::login_shell_running(cmd) };
    }
    let sh = std::env::var("SHELL").ok().filter(|s| s.starts_with('/')).unwrap_or_else(|| "/bin/zsh".into());
    if sh.ends_with("/fish") {
        return (sh, vec!["-l".into(), "-C".into(), cmd.into()]);
    }
    let then = format!("{cmd}; exec '{}' -l -i", sh.replace('\'', ""));
    (sh, vec!["-l".into(), "-c".into(), then])
}

/// The shell of the tool window: the user's, as their terminal app starts it (a login shell on macOS: its PATH comes from
/// the profile, also when the app was started from Finder).
pub(super) fn plain_shell() -> (String, Vec<String>) {
    let sh = std::env::var("SHELL").ok().filter(|s| s.starts_with('/')).unwrap_or_else(|| if MAC { "/bin/zsh".into() } else { "/bin/bash".into() });
    match (MAC, cs::fish_user()) {
        (true, _) => (sh, vec!["-l".into()]),
        (false, true) => ("fish".into(), vec![]),
        (false, false) => (sh, vec![]),
    }
}
