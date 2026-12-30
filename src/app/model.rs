//! What the app knows and runs: tabs, sessions, icons, processes, settings. Changed by `apply` and `tick` only.
use crate::app::accounts::SwitchJob;
use crate::app::git_jobs::{GitJob, PATCHING, READING};
use crate::app::outside::{Outside, default_claude};
use crate::app::saved::home;
use crate::app::tab::{Kind, Pane, State, Tab, short};
use crate::app::tick::Scan;
use crate::git::Git;
use crate::hooks::Tail;
use crate::term;
use crate::theme::{Palette, alpha};
use crate::tokens;
use cs::Info;
use eframe::egui;
use std::collections::HashMap;
use std::path::Path;

/// whose a listed process is, as far as the app can tell
pub(super) struct Whose {
    /// "Claude · tab “Lume”", "from tab “Lume”"
    pub(super) label: String,
    /// what killing it means, for the dialog
    pub(super) note: String,
    pub(super) tab: Option<usize>,
    /// this app itself: never killed from here
    pub(super) this_app: bool,
}

/// A part of the model that changes through a shared reference (a channel's receiver takes a message with `&self`,
/// the PTY keeper starts and closes sessions with `&self`): only `&mut` reaches it, so drawing, which holds the
/// model shared, can't take a scan or close a session (CLAUDE.md).
pub(super) struct Owned<T>(T);

impl<T> Owned<T> {
    pub(super) fn get(&mut self) -> &mut T {
        &mut self.0
    }
}

impl Owned<Option<&'static crate::ptyd::Client>> {
    /// the tabs run in a keeper (they outlive the app)
    pub(super) fn is_some(&self) -> bool {
        self.0.is_some()
    }

    /// the keeper's process (the process list says whose it is)
    fn pid(&self) -> Option<u32> {
        self.0.map(|k| k.pid())
    }
}

/// A process told apart from a later one with its pid: (pid, start time).
type PidStart = (u32, u64);

/// The cleanup dialog's quick selections: label, which sessions it picks.
pub(super) type SessionFilter<'a> = (&'a str, &'a dyn Fn(&Info) -> bool);

/// What the app knows and runs (see App::m).
pub(super) struct Model {
    pub(super) pal: Palette,
    pub(super) tpal: term::Palette,
    /// the terminal's look before terminal.toml's colors (Ghostty's or Konsole's), and that file's mtime when last read
    tpal_base: term::Palette,
    own_look_mtime: Option<std::time::SystemTime>,
    pub(super) sessions: Vec<Info>,
    pub(super) elsewhere: HashMap<String, u32>,
    pub(super) last_scan: f64,
    /// a rescan running on its own thread (reading every session file and the process table can take a
    /// while, e.g. after a cold start): its sessions and the claudes running them
    pub(super) scanning: Owned<Option<std::sync::mpsc::Receiver<Scan>>>,
    /// the count on the app's icon: tabs that finished or need you while you weren't looking
    pub(super) badge: usize,
    pub(super) tabs: Vec<Tab>,
    pub(super) next_id: u64,
    /// the PTY keeper the tabs run in, so they outlive the app (None in demo and test runs, or without one)
    pub(super) keeper: Owned<Option<&'static crate::ptyd::Client>>,
    /// where it reads, writes and starts things: the user's, or a test's
    pub(super) out: Outside,
    /// a new build replaced the binary: the status bar offers to restart into it, sessions kept
    pub(super) update_ready: bool,
    /// the window was closed to the tray: the app goes on without it (`wait_hidden`)
    pub(super) hiding: bool,
    /// when the free heap was last given back (mem.rs)
    pub(super) gave_back: f64,
    /// the terminal font named by the Konsole profile, installed again in each new window
    pub(super) font: Option<String>,
    pub(super) tail: Tail,
    /// the first read after start goes on from where the app before stopped: of those events only the tabs taken
    /// back from it count (other ids may be reused by now)
    pub(super) backlog_only: Option<Vec<u64>>,
    kinds: std::cell::RefCell<HashMap<String, Kind>>,
    /// the user said quit: the next close goes through
    pub(super) allow_quit: bool,
    /// sessions whose tab was closed to delete them, when, and the tab's claude (pid, start): moved to the trash
    /// once that claude has quit
    pub(super) close_then_delete: Vec<(String, f64, Option<PidStart>)>,
    pub(super) close_check: f64,
    /// when the trash was last purged (self.clock)
    pub(super) purged: f64,
    pub(super) demo: bool,
    pub(super) claude: String,
    /// the terminal's font size: terminal.toml's, else the look's (`term_font_base`)
    pub(super) term_font: f32,
    term_font_base: f32,
    pub(super) term_thicken: bool,
    pub(super) icons: crate::icons::Icons,
    /// every open tab's sub tasks, read on a thread of its own
    pub(super) watch: crate::subtasks::Watch,
    /// when the claude running each session started (session path → ms, Claude Code's registry): a task begun
    /// before is no longer running
    pub(super) claude_started: HashMap<String, u64>,
    /// screenshots of the demo tabs' real sub tasks, read as the app reads them (CSA_TASKS=real), not made up
    pub(super) real_tasks: bool,
    /// screenshots: the task to show once the selected tab's list is in (CSA_TASK=N)
    pub(super) demo_task: Option<usize>,
    pub(super) last_icon_check: f64,
    pub(super) last_launch_check: f64,
    /// when the shells' jobs were last read (Pane::job)
    pub(super) last_job_check: f64,
    pub(super) clock: std::time::Instant,
    /// the computer's load for the MACHINE section, sampled while the tree is on screen
    pub(super) mon: crate::sysmon::Monitor,
    /// processes asked to quit, and when (wall s): those still running after 3 s get a force-kill question
    pub(super) stopping: Vec<(crate::sysmon::Proc, f64)>,
    pub(super) stop_check: f64,
    /// running claudes: pid → session file, to name them and what they started in the process list
    pub(super) claudes: HashMap<u32, String>,
    /// the saved tokens and what the machine runs on, and the files' times when last read
    pub(super) tokens: tokens::Tokens,
    tokens_stamp: Option<tokens::Stamp>,
    /// a token being tried (one at a time): what it is for, for the status bar; the check and what follows it
    pub(super) switching: Option<String>,
    pub(super) switch_job: Owned<Option<SwitchJob>>,
    /// the selected session's repo (src/git.rs)
    pub(super) git: Git,
    pub(super) git_job: Owned<Option<GitJob>>,
    /// "Committing…", while it does
    pub(super) git_busy: Option<String>,
}

impl Model {
    /// What the app knows when it starts: nothing read yet (App::new starts the first scan). `konsole`: the user's
    /// terminal look; `out`: where it reads, writes and starts things (the user's, or a test's).
    pub(super) fn new(ctx: &egui::Context, konsole: Option<&term::KonsoleLook>, out: Outside, demo: bool, real_tasks: bool) -> Model {
        let pal = Palette::default();
        let write_icons = out.write_icons;
        let tail = Tail::open(out.events.clone(), None, false);
        let tpal = match konsole {
            Some(k) => term::Palette { selection: alpha(pal.accent, 0.32), cursor: pal.accent, ..k.palette.clone() },
            None => term::Palette { bg: pal.term_bg, selection: alpha(pal.accent, 0.32), cursor: pal.accent, ..Default::default() },
        };
        let git = Git::new(ctx, out.started.is_none());
        let mut m = Model {
        pal,
        tpal_base: tpal.clone(),
        tpal,
        own_look_mtime: None,
        sessions: vec![],
        elsewhere: HashMap::new(),
        last_scan: -100.0,
        scanning: Owned(None),
        badge: 0,
        tabs: vec![],
        next_id: 1,
        keeper: Owned(None),
        out,
        update_ready: false,
        hiding: false,
        gave_back: 0.0,
        font: konsole.and_then(|k| k.font.clone()),
        tail,
        backlog_only: None,
        kinds: Default::default(),
        allow_quit: false,
        close_then_delete: vec![],
        close_check: 0.0,
        purged: -3600.0,
        demo,
        claude: default_claude(),
        term_font: konsole.and_then(|k| k.font_px).unwrap_or(13.5),
        term_font_base: konsole.and_then(|k| k.font_px).unwrap_or(13.5),
        term_thicken: konsole.is_some_and(|k| k.thicken),
        icons: crate::icons::Icons::new(write_icons),
        watch: crate::subtasks::Watch::new(ctx, !demo || real_tasks),
        claude_started: HashMap::new(),
        real_tasks,
        demo_task: None,
        last_icon_check: 0.0,
        last_launch_check: 0.0,
        last_job_check: 0.0,
        clock: std::time::Instant::now(),
        mon: crate::sysmon::Monitor::start(),
        stopping: vec![],
        stop_check: 0.0,
        claudes: HashMap::new(),
        tokens: Default::default(),
        tokens_stamp: None,
        switching: None,
        switch_job: Owned(None),
        git,
        git_job: Owned(None),
        git_busy: None,
        };
        m.reload_tokens(true);
        if let Some(Err(e)) = m.reload_own_look() {
            eprintln!("terminal.toml: {e}");
        }
        m
    }

    /// The terminal's colors and font size again when terminal.toml changed (or went) since it was last read: Some
    /// then. An error in it keeps them as they were.
    pub(super) fn reload_own_look(&mut self) -> Option<Result<(), String>> {
        let path = self.out.own_look_file.as_ref()?;
        let mtime = std::fs::metadata(path).and_then(|m| m.modified()).ok();
        if mtime == self.own_look_mtime {
            return None;
        }
        self.own_look_mtime = mtime;
        // gone: the look alone; there but unreadable (not UTF-8, no permission): an error like a bad value
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Some(Err(e.to_string())),
        };
        let mut pal = self.tpal_base.clone();
        let read = term::own_look(&mut pal, &text);
        if let Ok(size) = read {
            self.tpal = pal;
            self.term_font = size.unwrap_or(self.term_font_base);
        }
        Some(read.map(|_| ()))
    }

    /// Reads the tokens again when their files changed (`force`: whatever the times say).
    pub(super) fn reload_tokens(&mut self, force: bool) {
        if force {
            self.tokens_stamp = None;
        }
        if let Some(t) = self.out.read_tokens(&mut self.tokens_stamp) {
            self.tokens = t;
        }
    }

    /// Tabs running on the machine's token that has changed since they started.
    pub(super) fn stale_tabs(&self) -> Vec<usize> {
        let machine = self.tokens.machine_key();
        // a tab with no session can't be resumed, so it is never counted
        (0..self.tabs.len()).filter(|&i| self.tabs[i].session.is_some() && self.tabs[i].stale(&machine)).collect()
    }

    pub(super) fn info(&self, session: &Option<String>) -> Option<&Info> {
        let id = session.as_deref()?;
        self.sessions.iter().find(|s| s.id == id)
    }

    pub(super) fn tab_title(&self, t: &Tab) -> String {
        if let Some(d) = &t.demo_title {
            return d.clone();
        }
        self.info(&t.session).map(cs::title).filter(|s| !s.is_empty()).unwrap_or_else(|| "New session".into())
    }

    /// When the claude running tab `i`'s session started (ms): a task begun before it is no longer running. 0 while the
    /// hooks say Claude works and the scan hasn't found its claude yet; None when no claude runs the session.
    pub(super) fn claude_since(&self, i: usize) -> Option<u64> {
        if self.demo && !self.real_tasks {
            return Some(0);
        }
        let t = self.tabs.get(i)?;
        let started = self.info(&t.session).and_then(|s| self.claude_started.get(&s.path).copied());
        started.or((matches!(t.state, State::Running | State::Background)).then_some(0))
    }

    /// The tab and pane of shell `id`
    pub(super) fn shell(&self, id: u64) -> Option<(usize, &Pane)> {
        self.tabs.iter().enumerate().find_map(|(i, t)| Some((i, t.shells.get(id)?)))
    }

    /// Where a new shell of tab `i` starts: the repo Claude is working in, else the session's folder.
    pub(super) fn shell_dir(&self, i: usize) -> String {
        self.repos(i).first().filter(|r| Path::new(r).is_dir()).unwrap_or(&self.tabs[i].cwd).clone()
    }

    /// The repos tab `i`'s Claude worked in, newest first.
    pub(super) fn repos(&self, i: usize) -> &[String] {
        self.known_repos(i).unwrap_or(&[])
    }

    /// None: its transcript hasn't been read yet.
    fn known_repos(&self, i: usize) -> Option<&[String]> {
        let session = &self.tabs[i].session;
        if session.is_none() {
            return Some(&[]);
        }
        self.watch.repos.get(&self.info(session)?.path).map(Vec::as_slice)
    }

    /// The repo tab `i`'s Git window opens on, to stay there when Claude goes on in another: the one Claude worked in
    /// last, else its folder's (the reader says which). None: not known yet.
    pub(super) fn opens_on(&self, i: usize) -> Option<String> {
        let d = &self.git.data;
        match self.known_repos(i)? {
            [first, ..] => Some(first.clone()),
            [] => d.root.clone().filter(|r| d.tab == self.tabs[i].id && d.repos.first() == Some(r)),
        }
    }

    /// Git is changing a repo: what it is at ("Committing…").
    pub(super) fn git_writes(&self) -> Option<&str> {
        self.git_busy.as_deref().filter(|b| ![READING, PATCHING].contains(b))
    }

    /// Tab `i`'s sub tasks, and its session's transcript they were read from
    pub(super) fn sub_list(&self, i: usize) -> Option<(&cs::tasks::List, &str)> {
        let path = self.info(&self.tabs.get(i)?.session)?.path.as_str();
        Some((self.watch.lists.get(path)?, path))
    }

    pub(super) fn kind(&self, dir: &str) -> Kind {
        if let Some(k) = self.kinds.borrow().get(dir) {
            return *k;
        }
        let p = Path::new(dir);
        let k = if dir == home() {
            Kind::Home
        } else if p.join("Cargo.toml").exists() {
            Kind::Rust
        } else if ["build.gradle", "build.gradle.kts", "settings.gradle", "settings.gradle.kts"].iter().any(|f| p.join(f).exists()) {
            Kind::Android
        } else if p.join("package.json").exists() {
            Kind::Web
        } else {
            Kind::Folder
        };
        self.kinds.borrow_mut().insert(dir.into(), k);
        k
    }

    /// whose a process is: this app, a tab's shell, Claude (in a tab or outside), or something one of them started
    pub(super) fn whose(&self, p: &crate::sysmon::Proc) -> Option<Whose> {
        if p.pid == std::process::id() {
            return Some(Whose { label: "this app".into(), note: String::new(), tab: None, this_app: true });
        }
        if self.keeper.pid() == Some(p.pid) {
            let note = "It holds the tabs' terminals so they outlive a restart of the app.".into();
            return Some(Whose { label: "this app · session keeper".into(), note, tab: None, this_app: true });
        }
        let short = |t: String| short(&t);
        let tab_of = |pid: u32| self.tabs.iter().position(|t| t.term.pid == pid || t.shells.panes().iter().any(|p| p.term.pid == pid));
        let tab_name = |i: usize| short(self.tab_title(&self.tabs[i]));
        let session = |path: &String| self.sessions.iter().find(|s| &s.path == path).map(cs::title).filter(|t| !t.is_empty()).map(short).unwrap_or_else(|| "a session".into());
        let w = |label: String, note: String, tab: Option<usize>| Some(Whose { label, note, tab, this_app: false });
        if let Some(i) = tab_of(p.pid) {
            let t = tab_name(i);
            if self.tabs[i].term.pid != p.pid {
                return w(format!("shell · tab “{t}”"), format!("It is a shell in the terminal of the tab “{t}”: that shell closes."), Some(i));
            }
            return w(format!("shell · tab “{t}”"), format!("It is the shell of the tab “{t}”: the tab closes."), Some(i));
        }
        let in_tab = p.ancestors.iter().find_map(|&a| tab_of(a));
        if let Some(path) = self.claudes.get(&p.pid) {
            return match in_tab {
                Some(i) => {
                    let t = tab_name(i);
                    w(format!("Claude · tab “{t}”"), format!("It is Claude in the tab “{t}”: Claude stops there; the session can be resumed."), Some(i))
                }
                None => {
                    let t = session(path);
                    w(format!("Claude · “{t}”"), format!("It is Claude Code running “{t}” outside this app; the session can be resumed."), None)
                }
            };
        }
        if let Some(i) = in_tab {
            let t = tab_name(i);
            return w(format!("from tab “{t}”"), format!("It was started in the tab “{t}”."), Some(i));
        }
        let path = p.ancestors.iter().find_map(|a| self.claudes.get(a))?;
        let t = session(path);
        w(format!("from Claude · “{t}”"), format!("Claude Code started it in “{t}”, outside this app."), None)
    }
}

#[cfg(test)]
mod color_reload_tests {
    use super::*;
    use eframe::egui::Color32;

    /// terminal.toml is read again when it changes: its colors and font size over the look, an error keeps them,
    /// the file gone leaves the look's own
    #[test]
    fn terminal_look_follows_its_file() {
        let dir = std::env::temp_dir().join(format!("csa-colors-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("terminal.toml");
        let mut out = Outside::test(cs::trash::Places { claude: dir.join("claude"), trash: dir.join("trash") });
        out.own_look_file = Some(file.clone());
        // the mtime moves on the kernel's coarse clock: a few ms apart, so each write is a change
        let write = |text: &str| {
            std::thread::sleep(std::time::Duration::from_millis(20));
            std::fs::write(&file, text).unwrap();
        };
        write("background = \"#181818\"\n");
        let mut m = Model::new(&egui::Context::default(), None, out, false, false);
        let look = m.tpal_base.clone();
        let light = Color32::from_rgb(0xe0, 0xe3, 0xe8);
        assert_eq!(m.tpal.bg, Color32::from_rgb(0x18, 0x18, 0x18), "read at start");
        assert_eq!(m.reload_own_look(), None, "unchanged");
        write("foreground = \"#E0E3E8\"\n");
        assert_eq!(m.reload_own_look(), Some(Ok(())));
        assert_eq!((m.tpal.fg, m.tpal.bg), (light, look.bg), "the background it no longer sets is the look's again");
        assert_eq!(m.term_font, m.term_font_base, "no font-size: the look's");
        write("foreground = \"#E0E3E8\"\nfont-size = 18\n");
        assert_eq!(m.reload_own_look(), Some(Ok(())));
        assert_eq!(m.term_font, 18.0);
        write("foreground = \"#E0E3E8\"\nfont-size = 1\n");
        assert!(matches!(m.reload_own_look(), Some(Err(_))));
        assert_eq!(m.term_font, 18.0, "an error keeps the size");
        write("foreground = ");
        assert!(matches!(m.reload_own_look(), Some(Err(_))));
        assert_eq!(m.tpal.fg, light, "an error keeps the colors");
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(&file, b"# caf\xe9\nforeground = \"#000000\"\n").unwrap();
        assert!(matches!(m.reload_own_look(), Some(Err(_))), "a file that isn't UTF-8 is an error, not an empty file");
        assert_eq!(m.tpal.fg, light);
        std::fs::remove_file(&file).unwrap();
        assert_eq!(m.reload_own_look(), Some(Ok(())));
        assert_eq!((m.tpal.fg, m.tpal.bg, m.term_font), (look.fg, look.bg, m.term_font_base));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
