//! Claude Sessions window: left tree (open terminals + recent sessions, Flutter-style connector lines,
//! details inline under the selected tab), the terminal of the selected tab, a slim status bar.
//! No title bar; drag the window by the tree header.

use crate::hooks::{ENV_TAB, Tail};
use crate::term::{self, Terminal};
use crate::theme::{self, Palette, alpha};
use cs::Info;
use eframe::egui::{self, Align2, Color32, FontId, Key, Modifiers, Rect, Sense, Stroke, pos2, vec2};
use eframe::emath::GuiRounding as _;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const ROW_H: f32 = 56.0;
const ROW_GAP: f32 = 3.0;
const LINE_X: f32 = 18.0; // vertical connector, under the section caret
const ROW_X: f32 = 32.0; // icon column
const ICON: f32 = 34.0;

#[derive(Clone, Copy, PartialEq)]
enum State {
    Idle,
    Running,
    Waiting,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Rust,
    Android,
    Web,
    Home,
    Folder,
}

struct Tab {
    id: u64,
    cwd: String,
    session: Option<String>,
    term: Terminal,
    state: State,
    attention: bool,
    notified: bool,
    demo_title: Option<String>,
    /// Claude has started its session here (SessionStart hook). Until then the app watches for claude
    /// exiting because the folder isn't trusted, to close the tab.
    started: bool,
    claude_seen: bool,
}

#[derive(Serialize, Deserialize)]
struct Saved {
    cwd: String,
    session: Option<String>,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct UiState {
    folded: [bool; 2],
    tree_hidden: bool,
}

struct IconPick {
    key: String,
    title: String,
    cwd: String,
    query: String,
}

struct NewDlg {
    path: String,
    dirs: Vec<String>,
}

struct Shot {
    path: PathBuf,
    frame: u32,
    requested: bool,
}

enum Act {
    Open(String, Option<String>),
    Select(usize),
    Close(usize),
    Compact(usize),
    OpenDir(String),
    NewDlg(Option<String>),
    ToggleTree,
    PickIcon(String, String, String),
    Unpin(String),
}

pub struct App {
    pal: Palette,
    tpal: term::Palette,
    sessions: Vec<Info>,
    elsewhere: HashMap<String, u32>,
    last_scan: f64,
    /// a rescan running on its own thread (reading every session file and the process table can take a
    /// while, e.g. after a cold start): its sessions and the claudes running them
    scanning: Option<std::sync::mpsc::Receiver<(Vec<Info>, HashMap<String, u32>)>>,
    /// the count on the app's icon: tabs that finished or need you while you weren't looking
    badge: usize,
    tabs: Vec<Tab>,
    sel: Option<usize>,
    next_id: u64,
    search: String,
    focus_search: bool,
    tail: Tail,
    kinds: HashMap<String, Kind>,
    new_dlg: Option<NewDlg>,
    confirm: Option<String>,
    /// "Quit?" asked: the window was closed (or ⌘Q) while Claude was working in a tab
    quit_ask: bool,
    /// the user said quit: the next close goes through
    allow_quit: bool,
    /// "Close this terminal?" asked for this tab id: Claude is working in it
    close_ask: Option<u64>,
    toast: Option<(String, f64)>,
    shot: Option<Shot>,
    demo: bool,
    claude: String,
    term_font: f32,
    term_thicken: bool,
    ui: UiState,
    icons: crate::icons::Icons,
    icon_pick: Option<IconPick>,
    last_icon_check: f64,
    last_launch_check: f64,
    clock: std::time::Instant,
}

fn home() -> String {
    std::env::var("HOME").unwrap_or_default()
}

fn ui_file() -> PathBuf {
    PathBuf::from(home()).join(".local/state/claude-sessions/ui.json")
}

fn state_file() -> PathBuf {
    PathBuf::from(home()).join(".local/state/claude-sessions/tabs.json")
}

/// macOS: the window has no title bar of its own, the traffic-light buttons sit over the top-left corner.
const MAC: bool = cfg!(target_os = "macos");
/// room left of the tree title / above the rail for the traffic lights
const LIGHTS_W: f32 = 78.0;
const LIGHTS_H: f32 = 28.0;

/// Shortcut names in this platform's keys: on macOS ⌘ stands in for Ctrl+Shift and Alt.
fn k(s: &str) -> String {
    if MAC { s.replace("Ctrl+Shift+", "⌘").replace("Alt+", "⌘").replace("Alt ", "⌘") } else { s.to_string() }
}

/// The claude command: $CSA_CLAUDE, else the user's `cl` (a fish function; on macOS what a zsh/bash alias `cl`
/// stands for, since the tab's first shell doesn't read the rc files), else `claude`.
fn default_claude() -> String {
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
    if MAC {
        if let Some(a) = [".zshrc", ".bashrc", ".bash_profile"].iter().find_map(|f| shell_alias(&format!("{h}/{f}"), "cl")) {
            return a;
        }
    }
    "claude".into()
}

/// An executable `name` in $PATH
fn in_path(name: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(name).is_file()))
}

/// `alias NAME='…'` (or "…", or bare) in a shell rc file → what it stands for.
fn shell_alias(file: &str, name: &str) -> Option<String> {
    let text = std::fs::read_to_string(file).ok()?;
    let prefix = format!("alias {name}=");
    let v = text.lines().filter_map(|l| l.trim_start().strip_prefix(&prefix)).last()?.trim();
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

/// Ctrl+Shift+key, or ⌘+key on macOS (extra Shift allowed: ⌘⇧T works too).
fn hit(i: &mut egui::InputState, key: Key) -> bool {
    i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, key) || (MAC && i.consume_key(Modifiers::MAC_CMD, key))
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
        let pal = Palette::default();
        theme::apply(&cc.egui_ctx, &pal);
        let demo = shot.is_some() || std::env::var_os("CSA_DEMO").is_some();
        let claude = default_claude();
        let mut app = Self {
            pal,
            tpal: match &konsole {
                Some(k) => term::Palette { selection: alpha(pal.accent, 0.32), cursor: pal.accent, ..k.palette.clone() },
                None => term::Palette { bg: pal.term_bg, selection: alpha(pal.accent, 0.32), cursor: pal.accent, ..Default::default() },
            },
            sessions: vec![],
            elsewhere: HashMap::new(),
            last_scan: -100.0,
            scanning: None,
            badge: 0,
            tabs: vec![],
            sel: None,
            next_id: 1,
            search: String::new(),
            focus_search: false,
            tail: Tail::new(),
            kinds: HashMap::new(),
            new_dlg: None,
            confirm: None,
            quit_ask: false,
            allow_quit: false,
            close_ask: None,
            toast: None,
            shot: shot.map(|path| Shot { path, frame: 0, requested: false }),
            demo,
            claude,
            term_font: konsole.as_ref().and_then(|k| k.font_px).unwrap_or(13.5),
            term_thicken: konsole.as_ref().is_some_and(|k| k.thicken),
            icons: crate::icons::Icons::new(!demo),
            icon_pick: None,
            last_icon_check: 0.0,
            last_launch_check: 0.0,
            clock: std::time::Instant::now(),
            ui: std::fs::read(ui_file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default(),
        };
        app.rescan();
        if demo {
            app.ui = UiState { tree_hidden: std::env::var("CSA_TREE").as_deref() == Ok("hidden"), ..Default::default() };
        }
        #[cfg(target_os = "macos")]
        quit_guard::install(&cc.egui_ctx);
        if !demo && std::env::var_os("CSA_OPEN").is_none() {
            crate::notify::init(&cc.egui_ctx);
        }
        if demo {
            app.demo_tabs(&cc.egui_ctx);
            if let (Ok(q), Some(t)) = (std::env::var("CSA_PICK"), app.tabs.first()) {
                let title = app.tab_title(t);
                app.icon_pick = Some(IconPick { key: "demo".into(), title, cwd: t.cwd.clone(), query: q });
            }
            // screenshots of the confirmations: CSA_ASK=quit or close (the first tab)
            match std::env::var("CSA_ASK").as_deref() {
                Ok("quit") => app.quit_ask = true,
                Ok("close") => app.close_ask = app.tabs.first().map(|t| t.id),
                _ => {}
            }
        } else if let Some((dir, id)) = std::env::var("CSA_OPEN").ok().as_deref().and_then(|v| v.split_once('|')) {
            // testing aid: open just this session (DIR|ID; empty ID = new session), tabs.json untouched
            let resume = (!id.is_empty()).then(|| id.to_string());
            app.demo = true; // before open(): it saves tabs.json, which a test must not touch
            app.open(&cc.egui_ctx, dir.to_string(), resume, true);
        } else if let Ok(b) = std::fs::read(state_file()) {
            let saved: Vec<Saved> = serde_json::from_slice(&b).unwrap_or_default();
            for s in saved.into_iter().filter(|s| s.session.is_some() && Path::new(&s.cwd).is_dir()) {
                app.open(&cc.egui_ctx, s.cwd, s.session, false);
            }
            if !app.tabs.is_empty() {
                app.sel = Some(0);
            }
        }
        app
    }

    /// at startup, so the first frame already has the list
    fn rescan(&mut self) {
        let sessions = cs::load_sessions();
        let running = cs::running(&sessions);
        self.apply_scan(sessions, running);
    }

    /// later rescans run off the UI thread; the result arrives in logic()
    fn rescan_in_background(&mut self, ctx: &egui::Context) {
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let sessions = cs::load_sessions();
            let running = cs::running(&sessions);
            let _ = tx.send((sessions, running));
            ctx.request_repaint();
        });
        self.scanning = Some(rx);
    }

    fn apply_scan(&mut self, sessions: Vec<Info>, running: HashMap<String, u32>) {
        self.sessions = sessions;
        let open: Vec<&str> = self.tabs.iter().filter_map(|t| t.session.as_deref()).collect();
        self.elsewhere = running.into_iter().filter(|(path, _)| !open.iter().any(|id| path.contains(id))).collect();
    }

    fn info(&self, session: &Option<String>) -> Option<&Info> {
        let id = session.as_deref()?;
        self.sessions.iter().find(|s| s.id == id)
    }

    fn kind(&mut self, dir: &str) -> Kind {
        if let Some(k) = self.kinds.get(dir) {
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
        self.kinds.insert(dir.into(), k);
        k
    }

    fn save_tabs(&self) {
        if self.demo {
            return;
        }
        let saved: Vec<Saved> = self.tabs.iter().map(|t| Saved { cwd: t.cwd.clone(), session: t.session.clone() }).collect();
        let path = state_file();
        let _ = std::fs::create_dir_all(path.parent().unwrap());
        if let Ok(b) = serde_json::to_vec_pretty(&saved) {
            let _ = std::fs::write(path, b);
        }
    }

    fn open(&mut self, ctx: &egui::Context, cwd: String, resume: Option<String>, select: bool) {
        if let Some(id) = &resume {
            if let Some(i) = self.tabs.iter().position(|t| t.session.as_deref() == Some(id)) {
                self.sel = Some(i);
                return;
            }
        }
        let id = self.next_id;
        self.next_id += 1;
        let cmd = match &resume {
            Some(s) => format!("{} --resume {}", self.claude, s),
            None => self.claude.clone(),
        };
        let mut env = HashMap::new();
        env.insert(ENV_TAB.to_string(), id.to_string());
        if MAC {
            let local_bin = format!("{}/.local/bin", home());
            let path = std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin:/usr/sbin:/sbin".into());
            if !path.split(':').any(|p| p == local_bin) {
                env.insert("PATH".into(), format!("{local_bin}:{path}"));
            }
        }
        let (shell, args) = shell_for(&cmd);
        match Terminal::spawn(ctx, &shell, &args, &cwd, env) {
            Ok(term) => {
                self.tabs.push(Tab { id, cwd, session: resume, term, state: State::Idle, attention: false, notified: false, demo_title: None, started: false, claude_seen: false });
                if select || self.sel.is_none() {
                    self.sel = Some(self.tabs.len() - 1);
                }
                self.save_tabs();
            }
            Err(e) => self.toast(format!("couldn't open a terminal: {e}"), ctx),
        }
    }

    /// Close a tab, asking first when Claude is working in it (closing stops it mid-turn)
    fn request_close(&mut self, i: usize) {
        let Some(t) = self.tabs.get(i) else { return };
        if t.state == State::Running && !self.demo {
            self.close_ask = Some(t.id);
        } else {
            self.close(i);
        }
    }

    fn close(&mut self, i: usize) {
        if i >= self.tabs.len() {
            return;
        }
        self.tabs.remove(i); // drop → SIGHUP to the shell and claude
        self.sel = if self.tabs.is_empty() { None } else { Some(i.min(self.tabs.len() - 1)) };
        self.save_tabs();
    }

    fn toggle_fold(&mut self, k: usize) {
        self.ui.folded[k] = !self.ui.folded[k];
        self.save_ui();
    }

    fn save_ui(&self) {
        if self.demo {
            return;
        }
        let path = ui_file();
        let _ = std::fs::create_dir_all(path.parent().unwrap());
        let _ = std::fs::write(path, serde_json::to_vec(&self.ui).unwrap_or_default());
    }

    fn toast(&mut self, msg: String, ctx: &egui::Context) {
        self.toast = Some((msg, ctx.input(|i| i.time)));
    }

    fn tab_title(&self, t: &Tab) -> String {
        if let Some(d) = &t.demo_title {
            return d.clone();
        }
        self.info(&t.session).map(cs::title).filter(|s| !s.is_empty()).unwrap_or_else(|| "New session".into())
    }

    /// Answering "No, exit" to Claude's trust question ends claude before its session starts and leaves
    /// a bare shell in the tab: close such tabs. Only when claude has exited without a SessionStart AND
    /// said the folder isn't trusted; any other early exit (bad id, crash) keeps the tab so its error stays readable.
    fn close_untrusted(&mut self, ctx: &egui::Context) {
        if self.tabs.iter().all(|t| t.started || t.term.exited) {
            return;
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(300));
        let now = self.clock.elapsed().as_secs_f64();
        if now - self.last_launch_check < 0.25 {
            return;
        }
        self.last_launch_check = now;
        let mut closed = 0;
        for t in &mut self.tabs {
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
            self.toast("Folder not trusted, so Claude didn't start: tab closed".into(), ctx);
        }
    }

    fn hook_events(&mut self, ctx: &egui::Context) {
        // you can see the window: focused, and not covered or minimized (macOS keeps a covered window focused)
        let focused = ctx.input(|i| i.viewport().focused.unwrap_or(true) && i.viewport().visible() != Some(false));
        for ev in self.tail.poll() {
            let Some(i) = self.tabs.iter().position(|t| t.id == ev.tab) else { continue };
            let visible = focused && self.sel == Some(i);
            let mut alert = None;
            {
                let t = &mut self.tabs[i];
                if !ev.session.is_empty() && t.session.as_deref() != Some(ev.session.as_str()) {
                    t.session = Some(ev.session.clone());
                    self.last_scan = -100.0;
                }
                match ev.event.as_str() {
                    "UserPromptSubmit" => {
                        t.state = State::Running;
                        t.attention = false;
                        t.notified = false;
                    }
                    "Stop" => {
                        t.state = State::Waiting;
                        if !visible {
                            t.attention = true;
                            alert = Some("Claude is done and waiting for you".to_string());
                        }
                    }
                    "Notification" => {
                        // a permission prompt, or Claude's "waiting for your input" a minute after Stop
                        t.state = State::Waiting;
                        if !visible {
                            t.attention = true;
                        }
                        alert = Some(if ev.msg.is_empty() { "Claude needs you".into() } else { ev.msg.clone() });
                    }
                    "SessionStart" => t.started = true,
                    "SessionEnd" => t.state = State::Idle,
                    _ => {}
                }
            }
            self.save_tabs();
            if let Some(body) = alert {
                // one desktop notification per turn, only when you can't see that tab
                if !visible && !self.tabs[i].notified && !self.demo {
                    self.tabs[i].notified = true;
                    let title = self.tab_title(&self.tabs[i]);
                    crate::notify::send(self.tabs[i].id, &title, &body);
                    if !focused {
                        // the Dock icon bounces once (macOS); the taskbar entry asks for attention (Linux)
                        ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational));
                    }
                }
            }
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context, acts: &mut Vec<Act>) {
        // read the terminal before entering egui's input lock: never lock a terminal inside an egui closure
        let plain_shell = self.sel.filter(|&s| !self.tabs[s].term.alt_screen());
        let mut scroll = None;
        ctx.input_mut(|i| {
            if hit(i, Key::T) {
                acts.push(Act::NewDlg(None));
            }
            if hit(i, Key::W) {
                if let Some(s) = self.sel {
                    acts.push(Act::Close(s));
                }
            }
            if hit(i, Key::K) {
                self.focus_search = true;
                if self.ui.tree_hidden {
                    acts.push(Act::ToggleTree);
                }
            }
            if hit(i, Key::B) {
                acts.push(Act::ToggleTree);
            }
            if hit(i, Key::J) {
                let start = self.sel.map_or(0, |s| s + 1);
                let n = self.tabs.len();
                if let Some(k) = (0..n).map(|k| (start + k) % n.max(1)).find(|&k| self.tabs[k].state == State::Waiting) {
                    acts.push(Act::Select(k));
                }
            }
            let mac_next = MAC && [Key::CloseBracket, Key::CloseCurlyBracket].into_iter().any(|k| i.consume_key(Modifiers::MAC_CMD | Modifiers::SHIFT, k));
            let mac_prev = MAC && [Key::OpenBracket, Key::OpenCurlyBracket].into_iter().any(|k| i.consume_key(Modifiers::MAC_CMD | Modifiers::SHIFT, k));
            if (mac_next || i.consume_key(Modifiers::CTRL, Key::PageDown)) && !self.tabs.is_empty() {
                acts.push(Act::Select(self.sel.map_or(0, |s| (s + 1) % self.tabs.len())));
            }
            if (mac_prev || i.consume_key(Modifiers::CTRL, Key::PageUp)) && !self.tabs.is_empty() {
                acts.push(Act::Select(self.sel.map_or(0, |s| (s + self.tabs.len() - 1) % self.tabs.len())));
            }
            let nums = [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6, Key::Num7, Key::Num8, Key::Num9];
            for (k, key) in nums.iter().enumerate() {
                // macOS: ⌘1–9 (Option+digit types a character there)
                let tab_mods = if MAC { Modifiers::MAC_CMD } else { Modifiers::ALT };
                if i.consume_key(tab_mods, *key) && k < self.tabs.len() {
                    acts.push(Act::Select(k));
                }
            }
            // scrollback keys only for a plain shell; Claude's fullscreen UI handles them itself
            if let Some(s) = plain_shell {
                if i.consume_key(Modifiers::SHIFT, Key::PageUp) {
                    scroll = Some((s, alacritty_terminal::grid::Scroll::PageUp));
                }
                if i.consume_key(Modifiers::SHIFT, Key::PageDown) {
                    scroll = Some((s, alacritty_terminal::grid::Scroll::PageDown));
                }
            }
        });
        if let Some((s, dir)) = scroll {
            self.tabs[s].term.scroll(dir);
        }
    }

    fn apply(&mut self, ctx: &egui::Context, acts: Vec<Act>) {
        for a in acts {
            match a {
                Act::Open(cwd, id) => self.open(ctx, cwd, id, true),
                Act::Select(i) => {
                    if i < self.tabs.len() {
                        self.sel = Some(i);
                        self.tabs[i].term.focus_next = true;
                    }
                }
                Act::Close(i) => self.request_close(i),
                Act::Compact(i) => {
                    if let Some(t) = self.tabs.get_mut(i) {
                        t.term.paste("/compact");
                        t.term.write("\r");
                        t.term.focus_next = true;
                    }
                }
                Act::OpenDir(d) => {
                    // the file manager this was written with (~/Desktop/DE/file-manager) when installed, else the desktop's
                    let fm = if MAC { "open" } else if in_path("file-manager") { "file-manager" } else { "xdg-open" };
                    let _ = std::process::Command::new(fm).arg(&d).spawn();
                }
                Act::PickIcon(key, title, cwd) => self.icon_pick = Some(IconPick { key, title, cwd, query: String::new() }),
                Act::Unpin(key) => self.icons.pin(&key, None),
                Act::ToggleTree => {
                    self.ui.tree_hidden = !self.ui.tree_hidden;
                    self.save_ui();
                }
                Act::NewDlg(dir) => {
                    let mut dirs: Vec<String> = vec![];
                    for s in &self.sessions {
                        if let Some(c) = &s.cwd {
                            if !dirs.contains(c) && Path::new(c).is_dir() {
                                dirs.push(c.clone());
                            }
                        }
                        if dirs.len() >= 12 {
                            break;
                        }
                    }
                    self.new_dlg = Some(NewDlg { path: dir.map(|d| cs::tilde(&d)).unwrap_or_default(), dirs });
                }
            }
        }
    }

    // ------------------------------------------------------------ demo (screenshots, CSA_DEMO)

    fn demo_tabs(&mut self, ctx: &egui::Context) {
        let script = r#"printf '%b' '\033[48;2;38;38;40m\033[38;2;242;242;242m> build a GUI app too, in Rust, with the full session list and the numbers that matter \033[0m\n\n\033[37m●\033[0m Ok, I'\''ll make a mockup first for you to look at.\n\n\033[38;2;63;178;127m●\033[0m \033[1mBash\033[0m(cd ~/Desktop/DE/file-manager && outline .)\n\033[38;2;140;140;140m  ⎿  outline .: 33 source files\n     ./src/app.rs (2284L)\n     … +31 lines (ctrl+o to expand)\033[0m\n\n\033[37m●\033[0m The file manager is egui/eframe 0.37 with its own theme.rs; this app reuses its palette,\n  fonts and tree drawing. The terminal is alacritty_terminal, the engine Zed uses.\n\n\033[38;2;224;137;107m✻ Building claude-sessions… (1m 12s · ↓ 2.4k tokens)\033[0m\n\n\033[38;2;58;58;61m╭──────────────────────────────────────────────────────────────────────────╮\033[0m\n\033[38;2;58;58;61m│\033[0m > type here                                                              \033[38;2;58;58;61m│\033[0m\n\033[38;2;58;58;61m╰──────────────────────────────────────────────────────────────────────────╯\033[0m\n\033[38;2;140;140;140m  Opus 5.5 · ctx \033[38;2;242;139;130m457k (46%)\033[0m\n'; sleep 3600"#;
        let picks: Vec<(String, String, Option<String>)> = self
            .sessions
            .iter()
            .take(3)
            .map(|s| (s.cwd.clone().unwrap_or_else(home), cs::title(s), Some(s.id.clone())))
            .collect();
        for (k, (cwd, title, sid)) in picks.into_iter().enumerate() {
            let id = self.next_id;
            self.next_id += 1;
            if let Ok(term) = Terminal::spawn(ctx, "sh", &["-c".into(), script.into()], &cwd, HashMap::new()) {
                let state = [State::Running, State::Waiting, State::Idle][k % 3];
                self.tabs.push(Tab { id, cwd, session: sid, term, state, attention: state == State::Waiting, notified: false, demo_title: Some(title), started: true, claude_seen: false });
            }
        }
        self.sel = if self.tabs.is_empty() { None } else { Some(0) };
    }
}

// ---------------------------------------------------------------- drawing helpers

fn elided(ui: &egui::Ui, text: &str, font: FontId, color: Color32, max_w: f32) -> Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::single_section(text.to_string(), egui::TextFormat::simple(font, color));
    job.wrap.max_width = max_w.max(10.0);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    job.wrap.overflow_character = Some('…');
    ui.fonts_mut(|f| f.layout_job(job))
}

/// A confirmation: title, body, a muted hint, then Cancel and the action (focused, so Enter confirms).
/// Some(true) = confirmed, Some(false) = cancelled (Cancel, Esc, a click outside), None = still open.
fn confirm(ctx: &egui::Context, pal: &Palette, id: &str, title: &str, body: &str, hint: &str, action: &str) -> Option<bool> {
    let mut answer = None;
    let resp = egui::Modal::new(egui::Id::unique(("confirm", id))).show(ctx, |ui| {
        ui.set_width(420.0);
        ui.label(egui::RichText::new(title).size(15.0).color(pal.fg_strong));
        ui.add_space(4.0);
        ui.label(egui::RichText::new(body).color(pal.fg));
        ui.label(egui::RichText::new(hint).size(12.0).color(pal.fg_muted));
        ui.add_space(10.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let go = ui.add(egui::Button::new(egui::RichText::new(action).color(pal.fg_strong)).fill(alpha(pal.danger, 0.22)).min_size(vec2(72.0, 26.0)));
            // the action holds the keyboard focus: Enter confirms, and the terminal under the dialog gets no keys
            go.request_focus();
            if go.clicked() {
                answer = Some(true);
            }
            if ui.add(egui::Button::new("Cancel").min_size(vec2(72.0, 26.0))).clicked() {
                answer = Some(false);
            }
        });
    });
    if answer.is_none() && resp.should_close() {
        answer = Some(false);
    }
    answer
}

/// macOS: ⌘Q, the Dock's Quit and logout end the app through NSApplication's terminate:, past the window's close
/// request. An applicationShouldTerminate: added to winit's app delegate cancels it while Claude works in a tab
/// and has the app ask instead (App::logic shows the dialog); once the user says quit, it lets it through.
#[cfg(target_os = "macos")]
mod quit_guard {
    use std::ffi::{c_char, c_void};
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    /// tabs where Claude is working, from App::logic
    pub static RUNNING: AtomicUsize = AtomicUsize::new(0);
    /// the user confirmed quitting
    pub static ALLOW: AtomicBool = AtomicBool::new(false);
    /// a quit was cancelled: App::logic shows the dialog
    pub static ASKED: AtomicBool = AtomicBool::new(false);
    static CTX: OnceLock<eframe::egui::Context> = OnceLock::new();

    #[link(name = "objc")]
    unsafe extern "C" {
        fn objc_getClass(name: *const c_char) -> *mut c_void;
        fn sel_registerName(name: *const c_char) -> *mut c_void;
        fn class_addMethod(cls: *mut c_void, sel: *mut c_void, imp: *const c_void, types: *const c_char) -> bool;
    }

    /// -applicationShouldTerminate: → NSTerminateCancel (0) or NSTerminateNow (1)
    extern "C" fn should_terminate(_this: *mut c_void, _cmd: *mut c_void, _app: *mut c_void) -> usize {
        if ALLOW.load(Ordering::Relaxed) || RUNNING.load(Ordering::Relaxed) == 0 {
            return 1;
        }
        ASKED.store(true, Ordering::Relaxed);
        if let Some(ctx) = CTX.get() {
            ctx.request_repaint();
        }
        0
    }

    pub fn install(ctx: &eframe::egui::Context) {
        let _ = CTX.set(ctx.clone());
        // winit's delegate class exists once the event loop does (before the app is created); it has no
        // applicationShouldTerminate: of its own, so adding one doesn't replace anything
        unsafe {
            let cls = objc_getClass(c"WinitApplicationDelegate".as_ptr());
            if !cls.is_null() {
                let imp = should_terminate as extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> usize;
                class_addMethod(cls, sel_registerName(c"applicationShouldTerminate:".as_ptr()), imp as *const c_void, c"Q@:@".as_ptr());
            }
        }
    }
}

/// "claude-opus-5-5" → "Opus 5.5", "claude-sonnet-5-20261101" → "Sonnet 5"
fn model_name(id: &str) -> String {
    let parts: Vec<&str> = id.trim_start_matches("claude-").split('-').collect();
    let name: Vec<String> = parts.iter().take_while(|p| !p.chars().all(|c| c.is_ascii_digit())).map(|w| {
        let mut c = w.chars();
        c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
    }).collect();
    let ver: Vec<&str> = parts.iter().skip(name.len()).filter(|p| p.len() <= 2 && p.chars().all(|c| c.is_ascii_digit())).copied().collect();
    format!("{} {}", name.join(" "), ver.join(".")).trim().to_string()
}

fn kind_color(k: Kind) -> Color32 {
    match k {
        Kind::Rust => theme::hex(0xe0896b),
        Kind::Android => theme::hex(0x3fb27f),
        Kind::Web => theme::hex(0x3d8bfd),
        Kind::Home => theme::hex(0x8e9aa6),
        Kind::Folder => theme::hex(0x5294e2),
    }
}

fn paint_icon(p: &egui::Painter, r: Rect, k: Kind, dim: bool) {
    let bg = kind_color(k);
    p.rect_filled(r, 7.0, if dim { bg.gamma_multiply(0.72) } else { bg });
    let s = Stroke::new(1.8, Color32::WHITE);
    let c = r.center();
    let u = r.width() / 24.0;
    let at = |x: f32, y: f32| pos2(r.left() + x * u, r.top() + y * u);
    match k {
        Kind::Home => {
            p.line(vec![at(5.0, 12.0), at(12.0, 5.5), at(19.0, 12.0)], s);
            p.line(vec![at(7.0, 10.5), at(7.0, 18.5), at(17.0, 18.5), at(17.0, 10.5)], s);
        }
        Kind::Rust => {
            p.circle_stroke(c, 3.2 * u, s);
            for k in 0..8 {
                let a = k as f32 * std::f32::consts::TAU / 8.0;
                let d = vec2(a.cos(), a.sin());
                p.line_segment([c + d * 5.6 * u, c + d * 8.4 * u], s);
            }
        }
        Kind::Android => {
            let pts: Vec<_> = (0..=16).map(|k| {
                let a = std::f32::consts::PI * (1.0 + k as f32 / 16.0);
                at(12.0 + 7.0 * a.cos(), 16.0 + 7.0 * a.sin())
            }).collect();
            let mut head = pts.clone();
            head.push(at(5.0, 16.0));
            p.line(head, s);
            p.line_segment([at(8.0, 9.0), at(6.4, 6.4)], s);
            p.line_segment([at(16.0, 9.0), at(17.6, 6.4)], s);
        }
        Kind::Web => {
            p.line(vec![at(9.0, 7.0), at(4.5, 12.0), at(9.0, 17.0)], s);
            p.line(vec![at(15.0, 7.0), at(19.5, 12.0), at(15.0, 17.0)], s);
        }
        Kind::Folder => {
            p.line(vec![at(4.5, 7.0), at(10.0, 7.0), at(11.5, 9.0), at(19.5, 9.0), at(19.5, 17.5), at(4.5, 17.5), at(4.5, 7.0)], s);
        }
    }
}

/// A row's box (hover, selection) inside its allocated rect
fn row_bg(rect: Rect) -> Rect {
    Rect::from_min_max(pos2(rect.left() + ROW_X - 7.0, rect.top() + 2.0), pos2(rect.right() - 8.0, rect.bottom() - 2.0))
}

/// How a row's top-right text is drawn
#[derive(Clone, Copy, PartialEq)]
enum Tag {
    /// muted text (the time of a recent session)
    Plain,
    /// text after a dot in its color
    Dot,
    /// a pill: text in its color on a faint fill of it, in a rounded border
    Pill,
}

struct RowData<'a> {
    kind: Kind,
    /// Papirus icon (file:// URI); the vector fallback is drawn without it
    icon: Option<String>,
    title: &'a str,
    sub: String,
    /// line 1, right: status ("Running" pill, "Waiting" with a dot) or the time for recent sessions
    top_right: Option<(String, Color32, Tag)>,
    /// line 2, right: context size when worth showing
    ctx: Option<u64>,
    /// shown on hover only (Alt+N)
    chip: Option<String>,
    selected: bool,
    dim: bool,
}

impl App {
    fn row(&self, ui: &mut egui::Ui, d: &RowData) -> (egui::Response, f32) {
        let pal = &self.pal;
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::click());
        ui.add_space(ROW_GAP);
        let p = ui.painter();
        let bg = row_bg(rect);
        // selected: the open-tab list draws one card around the row and its details
        if !d.selected && resp.hovered() {
            p.rect_filled(bg, 8.0, Color32::from_white_alpha(10));
        }
        let mid = rect.center().y;
        let icon = Rect::from_center_size(pos2(rect.left() + ROW_X + ICON / 2.0 + 2.0, mid), vec2(ICON, ICON));
        match &d.icon {
            Some(uri) => {
                let img = egui::Image::new(uri.clone());
                let img = if d.dim && !d.selected { img.tint(Color32::from_white_alpha(225)) } else { img };
                img.paint_at(ui, icon);
            }
            None => paint_icon(ui.painter(), icon, d.kind, d.dim && !d.selected),
        }
        let p = ui.painter();
        let x = icon.right() + 12.0;
        let right_edge = bg.right() - 10.0;
        let (y1, y2) = (mid - 18.0, mid + 3.0);
        // line 1: title … status / time (chip on hover)
        let mut rx = right_edge;
        if let Some((t, col, tag)) = &d.top_right {
            if *tag == Tag::Pill {
                let g = elided(ui, t, FontId::proportional(11.5), *col, 110.0);
                // centred on the title line (14 px text, ~18 px high)
                let r = Rect::from_center_size(pos2(rx - g.size().x / 2.0 - 8.0, y1 + 9.0), vec2(g.size().x + 16.0, 19.0)).round_to_pixels(ui.pixels_per_point());
                p.rect_filled(r, 9.5, alpha(*col, 0.14));
                p.rect_stroke(r, 9.5, Stroke::new(1.0, alpha(*col, 0.6)), egui::StrokeKind::Inside);
                p.galley(pos2(r.left() + 8.0, r.center().y - g.size().y / 2.0), g, *col);
                rx = r.left() - 8.0;
            } else {
                let g = elided(ui, t, FontId::proportional(12.0), *col, 110.0);
                p.galley(pos2(rx - g.size().x, y1 + 1.0), g.clone(), *col);
                rx -= g.size().x;
                if *tag == Tag::Dot {
                    p.circle_filled(pos2(rx - 7.0, y1 + 1.0 + g.size().y / 2.0), 3.5, *col);
                    rx -= 12.0;
                }
                rx -= 10.0;
            }
        }
        if let (Some(chip), true) = (&d.chip, resp.hovered()) {
            let g = elided(ui, chip, FontId::proportional(10.5), pal.fg_dim, 60.0);
            let r = Rect::from_min_size(pos2(rx - g.size().x - 8.0, y1 + 1.0), vec2(g.size().x + 8.0, 16.0));
            p.rect_stroke(r, 3.0, Stroke::new(1.0, pal.border_input), egui::StrokeKind::Inside);
            p.galley(r.min + vec2(4.0, (16.0 - g.size().y) / 2.0), g, pal.fg_dim);
            rx = r.left() - 8.0;
        }
        let tcol = if d.dim && !d.selected { pal.fg } else { pal.fg_strong };
        let tg = elided(ui, d.title, FontId::proportional(14.0), tcol, rx - x);
        p.galley(pos2(x, y1), tg, tcol);
        // line 2: dir · branch … ctx
        let mut rx2 = right_edge;
        if let Some(c) = d.ctx {
            let col = pal.ctx_color(c);
            let g = elided(ui, &format!("{}k", (c + 500) / 1000), FontId::proportional(12.0), col, 60.0);
            p.galley(pos2(rx2 - g.size().x, y2 + 1.0), g.clone(), col);
            rx2 -= g.size().x + 10.0;
        }
        let sg = elided(ui, &d.sub, FontId::proportional(12.0), pal.fg_dim, rx2 - x);
        p.galley(pos2(x, y2 + 1.0), sg, pal.fg_dim);
        (resp, mid)
    }

    /// Section header; clicking it folds the section. Returns (bottom y, clicked).
    fn section(&self, ui: &mut egui::Ui, label: &str, badge: Option<(String, Color32)>, folded: bool) -> (f32, bool) {
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::click());
        let p = ui.painter();
        if resp.hovered() {
            p.rect_filled(rect.shrink2(vec2(6.0, 2.0)), 6.0, Color32::from_white_alpha(8));
        }
        let c = pos2(rect.left() + LINE_X, rect.center().y);
        let tri = if folded {
            vec![c + vec2(-2.5, -4.0), c + vec2(-2.5, 4.0), c + vec2(2.5, 0.0)]
        } else {
            vec![c + vec2(-4.0, -2.5), c + vec2(4.0, -2.5), c + vec2(0.0, 2.5)]
        };
        p.add(egui::Shape::convex_polygon(tri, self.pal.header, Stroke::NONE));
        p.text(pos2(rect.left() + LINE_X + 12.0, rect.center().y), Align2::LEFT_CENTER, label, FontId::proportional(11.5), self.pal.header);
        if let Some((t, col)) = badge {
            let g = elided(ui, &t, FontId::proportional(11.0), col, 120.0);
            let r = Rect::from_min_size(pos2(rect.right() - g.size().x - 22.0, rect.center().y - 9.0), vec2(g.size().x + 14.0, 18.0));
            p.rect_filled(r, 9.0, alpha(col, 0.16));
            p.galley(r.min + vec2(7.0, (18.0 - g.size().y) / 2.0), g, col);
        }
        ui.add_space(2.0);
        (rect.bottom() - 6.0, resp.clicked())
    }

    fn connectors(&self, ui: &egui::Ui, top: f32, mids: &[(f32, Color32)]) {
        let Some(&(last, _)) = mids.last() else { return };
        let x = ui.max_rect().left() + LINE_X;
        let p = ui.painter();
        p.line_segment([pos2(x, top), pos2(x, last)], Stroke::new(1.5, self.pal.guide));
        // the branch leading to the selected tab, in the accent
        if let Some(&(y, _)) = mids.iter().find(|(_, c)| *c == self.pal.accent) {
            p.line_segment([pos2(x, top), pos2(x, y)], Stroke::new(2.0, self.pal.accent));
        }
        for (y, col) in mids {
            let w = if *col == self.pal.guide { 1.5 } else { 2.0 };
            p.line_segment([pos2(x, *y), pos2(ui.max_rect().left() + ROW_X - 3.0, *y)], Stroke::new(w, *col));
            if *col != self.pal.guide {
                p.circle_filled(pos2(x, *y), 2.5, *col);
            }
        }
    }

    // ------------------------------------------------------------ panels

    fn tree(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
        let pal = self.pal;
        // header: title + buttons; empty space drags the window (no title bar)
        let (hrect, hresp) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::click_and_drag());
        if hresp.drag_started() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        let title_x = if MAC { LIGHTS_W } else { 14.0 };
        ui.painter().text(pos2(hrect.left() + title_x, hrect.center().y), Align2::LEFT_CENTER, "CLAUDE SESSIONS", FontId::proportional(12.0), pal.header);
        let btn = |ui: &mut egui::Ui, r: Rect, label: &str, tip: &str| -> bool {
            let resp = ui.interact(r, egui::Id::unique(("tree-btn", label)), Sense::click()).on_hover_text(tip);
            if resp.hovered() {
                ui.painter().rect_filled(r, 6.0, Color32::from_white_alpha(18));
            }
            ui.painter().text(r.center(), Align2::CENTER_CENTER, label, FontId::proportional(16.0), pal.fg_muted);
            resp.clicked()
        };
        let b0 = Rect::from_center_size(pos2(hrect.right() - 84.0, hrect.center().y), vec2(28.0, 28.0));
        let b1 = Rect::from_center_size(pos2(hrect.right() - 52.0, hrect.center().y), vec2(28.0, 28.0));
        let b2 = Rect::from_center_size(pos2(hrect.right() - 20.0, hrect.center().y), vec2(28.0, 28.0));
        if btn(ui, b0, "«", &k("Hide tree (Ctrl+Shift+B)")) {
            acts.push(Act::ToggleTree);
        }
        if btn(ui, b1, "+", &k("New session (Ctrl+Shift+T)")) {
            acts.push(Act::NewDlg(None));
        }
        if btn(ui, b2, "⟳", "Refresh list") {
            self.last_scan = -100.0;
        }
        // search
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            let te = egui::TextEdit::singleline(&mut self.search)
                .hint_text(k("Search sessions, folders, branches…  (Ctrl+Shift+K)"))
                .desired_width(ui.available_width() - 12.0)
                .margin(vec2(8.0, 5.0));
            let r = ui.add(te);
            if self.focus_search {
                r.request_focus();
                self.focus_search = false;
            }
            if r.has_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
                self.search.clear();
                r.surrender_focus();
            }
        });
        ui.add_space(6.0);

        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.set_max_width(ui.available_width()); // nothing may widen the tree past the panel
            ui.spacing_mut().item_spacing.y = 0.0;
            let waiting = self.tabs.iter().filter(|t| t.state == State::Waiting).count();
            let badge = (waiting > 0).then(|| (format!("{waiting} waiting"), pal.wait));
            let (top, click) = self.section(ui, &format!("OPEN · {}", self.tabs.len()), badge, self.ui.folded[0]);
            if click {
                self.toggle_fold(0);
            }
            let mut mids = vec![];
            let n = if self.ui.folded[0] { 0 } else { self.tabs.len() };
            for i in 0..n {
                let (kind, title, sub, ctx, status, selected, sid, pid, cwd) = {
                    let cwd = self.tabs[i].cwd.clone();
                    let kind = self.kind(&cwd);
                    let t = &self.tabs[i];
                    let info = self.info(&t.session);
                    let branch = info.and_then(|s| s.branch.clone()).map(|b| format!(" · {b}")).unwrap_or_default();
                    let status = match t.state {
                        State::Running => Some(("Running".to_string(), pal.run, Tag::Pill)),
                        State::Waiting => Some(("Waiting".to_string(), pal.wait, Tag::Pill)),
                        State::Idle => None, // nothing to say: less text
                    };
                    (kind, self.tab_title(t), format!("{}{branch}", cs::tilde(&cwd)), info.map(|s| s.ctx).filter(|c| *c > 0), status,
                     self.sel == Some(i), t.session.clone(), t.term.pid, cwd)
                };
                let chip = (i < 9).then(|| k(&format!("Alt {}", i + 1)));
                let key = sid.clone().unwrap_or_else(|| format!("tab-{}", self.tabs[i].id));
                let icon = self.icons.for_session(&key, &cwd, &title);
                let d = RowData { kind, icon, title: &title, sub, top_right: status, ctx, chip, selected, dim: false };
                // the selected tab's card goes under its row and details, painted once their height is known
                let card = ui.painter().add(egui::Shape::Noop);
                let (resp, mid) = self.row(ui, &d);
                let row_rect = resp.rect;
                let blink = self.tabs[i].attention && (ui.input(|i| i.time) * 2.0) as i64 % 2 == 0;
                let stub = if selected { pal.accent } else if self.tabs[i].state == State::Waiting && (blink || !self.tabs[i].attention) { pal.wait } else { pal.guide };
                mids.push((mid, stub));
                if resp.clicked() {
                    acts.push(Act::Select(i));
                }
                let pinned = self.icons.pinned(&key).is_some();
                resp.context_menu(|ui| {
                    if ui.button("Change icon…").clicked() {
                        acts.push(Act::PickIcon(key.clone(), title.clone(), cwd.clone()));
                    }
                    if pinned && ui.button("Remove custom icon").clicked() {
                        acts.push(Act::Unpin(key.clone()));
                    }
                    ui.separator();
                    if ui.button(if MAC { "Show in Finder" } else { "Open folder in file manager" }).clicked() {
                        acts.push(Act::OpenDir(cwd.clone()));
                    }
                    if ui.button("Close terminal").clicked() {
                        acts.push(Act::Close(i));
                    }
                });
                if selected {
                    let bg = row_bg(row_rect);
                    let bottom = self.details(ui, i, bg, sid, pid, &cwd, acts);
                    let r = Rect::from_min_max(bg.min, pos2(bg.right(), bottom));
                    let stroke = Stroke::new(1.0, alpha(pal.accent, 0.65));
                    ui.painter().set(card, egui::epaint::RectShape::new(r, 8.0, alpha(pal.accent, 0.12), stroke, egui::StrokeKind::Inside));
                }
            }
            self.connectors(ui, top, &mids);
            if self.tabs.iter().any(|t| t.attention) {
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
            }

            // recent sessions not open here
            ui.add_space(8.0);
            let q: Vec<String> = cs::fold(&self.search).split_whitespace().map(String::from).collect();
            let open_ids: Vec<String> = self.tabs.iter().filter_map(|t| t.session.clone()).collect();
            let list: Vec<Info> = self
                .sessions
                .iter()
                .filter(|s| !open_ids.contains(&s.id))
                .filter(|s| {
                    if q.is_empty() {
                        return true;
                    }
                    let hay = cs::fold(&format!(
                        "{} {} {} {}",
                        cs::title(s),
                        cs::tilde(s.cwd.as_deref().unwrap_or("")),
                        s.branch.as_deref().unwrap_or(""),
                        s.last_prompt.as_deref().unwrap_or("")
                    ));
                    q.iter().all(|t| hay.contains(t.as_str()))
                })
                .take(200)
                .cloned()
                .collect();
            ui.add_space(6.0);
            let (top, click) = self.section(ui, &format!("RECENT · {}", list.len()), None, self.ui.folded[1]);
            if click {
                self.toggle_fold(1);
            }
            let list: Vec<Info> = if self.ui.folded[1] { vec![] } else { list };
            let now = chrono::Utc::now().timestamp();
            let mut mids = vec![];
            for s in &list {
                let cwd = s.cwd.clone().unwrap_or_default();
                let kind = self.kind(&cwd);
                let branch = s.branch.clone().map(|b| format!(" · {b}")).unwrap_or_default();
                let elsewhere = self.elsewhere.contains_key(&s.path);
                let top_right = if elsewhere {
                    Some(("open".to_string(), pal.run, Tag::Dot))
                } else {
                    Some((cs::ago(&s.last_ts, now), pal.fg_dim, Tag::Plain))
                };
                let title = cs::title(s);
                // context only when it matters (≥200k): less text in the list
                let ctx = Some(s.ctx).filter(|c| *c >= 200_000);
                let icon = self.icons.for_session(&s.id, &cwd, &title);
                let d = RowData { kind, icon, title: &title, sub: format!("{}{branch}", cs::tilde(&cwd)), top_right, ctx, chip: None, selected: false, dim: true };
                let (resp, mid) = self.row(ui, &d);
                mids.push((mid, pal.guide));
                let resp = resp.on_hover_text(s.last_prompt.clone().unwrap_or_default());
                if resp.clicked() {
                    if elsewhere && self.confirm.as_deref() != Some(&s.id) {
                        self.confirm = Some(s.id.clone());
                        let pid = self.elsewhere[&s.path];
                        self.toast(format!("This session is open in another window (pid {pid}). Click again to open it anyway."), ui.ctx());
                    } else {
                        self.confirm = None;
                        acts.push(Act::Open(cwd.clone(), Some(s.id.clone())));
                    }
                }
                let pinned = self.icons.pinned(&s.id).is_some();
                resp.context_menu(|ui| {
                    if ui.button("Change icon…").clicked() {
                        acts.push(Act::PickIcon(s.id.clone(), title.clone(), cwd.clone()));
                    }
                    if pinned && ui.button("Remove custom icon").clicked() {
                        acts.push(Act::Unpin(s.id.clone()));
                    }
                    ui.separator();
                    if ui.button("New session in this folder").clicked() {
                        acts.push(Act::Open(cwd.clone(), None));
                    }
                    if ui.button(if MAC { "Show in Finder" } else { "Open folder in file manager" }).clicked() {
                        acts.push(Act::OpenDir(cwd.clone()));
                    }
                });
            }
            self.connectors(ui, top, &mids);
            ui.add_space(12.0);
        });
    }

    /// The selected tab's details, under its row in the same card (`bg` = the row's box; the caller paints the
    /// card from its top to the returned bottom): a hairline, then model, context bar and buttons.
    fn details(&self, ui: &mut egui::Ui, i: usize, bg: Rect, sid: Option<String>, pid: u32, cwd: &str, acts: &mut Vec<Act>) -> f32 {
        let pal = self.pal;
        let info = self.info(&sid);
        let left = bg.left() + 1.0;
        let width = bg.width() - 2.0;
        let frame = egui::Frame::new().inner_margin(egui::Margin { left: 9, right: 9, top: 0, bottom: 10 });
        // a hairline across the card between the row and its details, which start about as far below it as the
        // row's text ends above it
        ui.painter().hline(bg.left() + 10.0..=bg.right() - 10.0, bg.bottom(), Stroke::new(1.0, alpha(pal.accent, 0.3)));
        let place = egui::UiBuilder::new()
            .max_rect(Rect::from_min_size(pos2(left, bg.bottom() + 8.0), vec2(width, f32::INFINITY)))
            .layout(egui::Layout::top_down(egui::Align::Min));
        let panel = ui
            .scope_builder(place, |ui| {
                    frame.show(ui, |ui| {
                        ui.set_width(width - 20.0);
                        ui.spacing_mut().item_spacing.y = 8.0;
                        let small = |t: String, c: Color32| egui::Label::new(egui::RichText::new(t).size(11.5).color(c)).truncate();
                        if let Some(s) = info {
                            let model = model_name(s.model.as_deref().unwrap_or("?"));
                            ui.add(small(format!("{model} · {} prompts · {:.1} MB", s.prompts, s.size as f64 / 1e6), pal.fg_muted));
                            // context bar; id, pid and the hint live in its tooltip
                            let (bar, bar_resp) = ui.allocate_exact_size(vec2(ui.available_width(), 16.0), Sense::hover());
                            let col = pal.ctx_color(s.ctx);
                            let track = Rect::from_min_size(pos2(bar.left(), bar.center().y - 3.0), vec2(bar.width() - 74.0, 6.0));
                            ui.painter().rect_filled(track, 3.0, pal.border);
                            let frac = (s.ctx as f32 / 1_000_000.0).clamp(0.0, 1.0);
                            ui.painter().rect_filled(Rect::from_min_size(track.min, vec2(track.width() * frac, 6.0)), 3.0, col);
                            ui.painter().text(pos2(bar.right(), bar.center().y), Align2::RIGHT_CENTER, format!("{}k / 1M", (s.ctx + 500) / 1000), FontId::proportional(12.0), col);
                            let now = chrono::Utc::now().timestamp();
                            let mut tip = format!("Last turn's context: {}k tokens\nSession {} · pid {pid}\nStarted {} · active {} ago", (s.ctx + 500) / 1000, s.id, cs::local(&s.first_ts), cs::ago(&s.last_ts, now));
                            if s.ctx >= 400_000 {
                                tip.push_str("\nEvery turn resends the whole context: /compact or a new session costs less");
                            }
                            bar_resp.on_hover_text(tip);
                        } else {
                            ui.add(small(format!("new session · {}", cs::tilde(cwd)), pal.fg_muted));
                        }
                        ui.add_space(2.0);
                        // wraps instead of clipping when the tree is narrow
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = vec2(5.0, 5.0);
                            ui.spacing_mut().button_padding = vec2(6.0, 3.0);
                            let b = |t: &str| egui::Button::new(egui::RichText::new(t).size(11.5)).min_size(vec2(0.0, 24.0));
                            if ui.add(b("/compact")).on_hover_text("Send /compact to Claude in this tab").clicked() {
                                acts.push(Act::Compact(i));
                            }
                            if ui.add(b("New session")).on_hover_text("New Claude session in the same folder").clicked() {
                                acts.push(Act::Open(cwd.to_string(), None));
                            }
                            if ui.add(b("Folder")).on_hover_text(if MAC { "Show in Finder" } else { "Open folder in file manager" }).clicked() {
                                acts.push(Act::OpenDir(cwd.to_string()));
                            }
                            if ui.add(b("Close").fill(alpha(pal.danger, 0.12))).on_hover_text(k("Close terminal (Ctrl+Shift+W)")).clicked() {
                                acts.push(Act::Close(i));
                            }
                        });
                    })
                    .response
                    .rect
            })
            .inner;
        ui.add_space(6.0);
        panel.bottom()
    }

    /// Collapsed tree: a narrow rail with the open tabs' icons (status dot, selected bar), » to expand, + new.
    fn rail(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
        let pal = self.pal;
        let w = ui.available_width();
        let lights = if MAC { LIGHTS_H } else { 0.0 };
        let (top, resp) = ui.allocate_exact_size(vec2(w, 40.0 + lights), Sense::click_and_drag());
        if resp.drag_started() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        let b = Rect::from_center_size(top.center() + vec2(0.0, lights / 2.0), vec2(30.0, 28.0));
        let br = ui.interact(b, egui::Id::unique("rail-expand"), Sense::click()).on_hover_text(k("Show tree (Ctrl+Shift+B)"));
        if br.hovered() {
            ui.painter().rect_filled(b, 6.0, Color32::from_white_alpha(18));
        }
        ui.painter().text(b.center(), Align2::CENTER_CENTER, "»", FontId::proportional(17.0), pal.fg_muted);
        if br.clicked() {
            acts.push(Act::ToggleTree);
        }
        ui.add_space(6.0);
        for i in 0..self.tabs.len() {
            let (rect, r) = ui.allocate_exact_size(vec2(w, 50.0), Sense::click());
            let selected = self.sel == Some(i);
            let title = self.tab_title(&self.tabs[i]);
            let cwd = self.tabs[i].cwd.clone();
            let key = self.tabs[i].session.clone().unwrap_or_else(|| format!("tab-{}", self.tabs[i].id));
            let icon = self.icons.for_session(&key, &cwd, &title);
            let kind = self.kind(&cwd);
            let cell = Rect::from_center_size(rect.center(), vec2(44.0, 44.0));
            if selected {
                ui.painter().rect_filled(cell, 8.0, alpha(pal.accent, 0.18));
                ui.painter().rect_filled(Rect::from_min_size(pos2(rect.left(), cell.top() + 6.0), vec2(3.0, cell.height() - 12.0)), 2.0, pal.accent);
            } else if r.hovered() {
                ui.painter().rect_filled(cell, 8.0, Color32::from_white_alpha(12));
            }
            let ir = Rect::from_center_size(rect.center(), vec2(ICON, ICON));
            match icon {
                Some(uri) => egui::Image::new(uri).paint_at(ui, ir),
                None => paint_icon(ui.painter(), ir, kind, false),
            }
            let dot = match self.tabs[i].state {
                State::Running => Some(pal.run),
                State::Waiting => Some(pal.wait),
                State::Idle => None,
            };
            if let Some(c) = dot {
                let at = ir.right_top() + vec2(-1.0, 1.0);
                ui.painter().circle_filled(at, 5.5, pal.bg_side);
                ui.painter().circle_filled(at, 4.0, c);
            }
            let tip = format!("{title}\n{} · {}", cs::tilde(&cwd), k(&format!("Alt+{}", i + 1)));
            let r = r.on_hover_text(tip);
            if r.clicked() {
                acts.push(Act::Select(i));
            }
            let pinned = self.icons.pinned(&key).is_some();
            r.context_menu(|ui| {
                if ui.button("Change icon…").clicked() {
                    acts.push(Act::PickIcon(key.clone(), title.clone(), cwd.clone()));
                }
                if pinned && ui.button("Remove custom icon").clicked() {
                    acts.push(Act::Unpin(key.clone()));
                }
            });
        }
        let (rect, r) = ui.allocate_exact_size(vec2(w, 44.0), Sense::click());
        let b = Rect::from_center_size(rect.center(), vec2(30.0, 28.0));
        if r.hovered() {
            ui.painter().rect_filled(b, 6.0, Color32::from_white_alpha(18));
        }
        ui.painter().text(b.center(), Align2::CENTER_CENTER, "+", FontId::proportional(18.0), pal.fg_muted);
        if r.on_hover_text(&k("New session (Ctrl+Shift+T)")).clicked() {
            acts.push(Act::NewDlg(None));
        }
    }

    fn status_bar(&self, ui: &mut egui::Ui) {
        let pal = self.pal;
        ui.horizontal_centered(|ui| {
            ui.add_space(10.0);
            ui.spacing_mut().item_spacing.x = 16.0;
            let t = |s: String, c: Color32| egui::RichText::new(s).size(11.5).color(c);
            ui.label(t(format!("{} terminal", self.tabs.len()), pal.fg_muted));
            let waiting = self.tabs.iter().filter(|t| t.state == State::Waiting).count();
            if waiting > 0 {
                ui.label(t(format!("{waiting} waiting"), pal.wait));
            }
            ui.label(t(k("Ctrl+Shift+B tree · Ctrl+Shift+K search · Ctrl+Shift+J next waiting · Ctrl+Shift+T new session · Alt+1–9 switch tab"), pal.fg_dim));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(10.0);
                ui.label(t(format!("{} sessions", self.sessions.len()), pal.fg_muted));
            });
        });
    }

    fn icon_picker(&mut self, ctx: &egui::Context) {
        let Some(mut pick) = self.icon_pick.take() else { return };
        let pal = self.pal;
        let mut done = false;
        let mut chosen: Option<Option<String>> = None;
        // candidates: the rules' icons when nothing is typed, else name search over every Papirus icon
        let q = cs::fold(pick.query.trim());
        let mut names: Vec<String> = if q.is_empty() {
            let mut v = self.icons.rules.names();
            for extra in ["utilities-terminal", "konsole", "kate", "brave-browser", "slack", "figma", "android-sdk", "google-play", "telegram", "security-high", "preferences-system", "applications-games"] {
                if !v.iter().any(|n| n == extra) {
                    v.push(extra.into());
                }
            }
            v
        } else {
            self.icons.all_names().iter().filter(|n| cs::fold(n).contains(&q)).take(160).cloned().collect()
        };
        names.retain(|n| self.icons.uri(n).is_some());
        let uris: Vec<(String, String)> = names.iter().filter_map(|n| self.icons.uri(n).map(|u| (n.clone(), u))).collect();
        let auto = self.icons.name_for("\u{0}none", &pick.cwd, &pick.title);
        let pinned = self.icons.pinned(&pick.key).map(String::from);
        let resp = egui::Modal::new(egui::Id::unique("icon-picker")).show(ctx, |ui| {
            ui.set_width(560.0);
            ui.label(egui::RichText::new("Change icon").size(15.0).color(pal.fg_strong));
            ui.label(egui::RichText::new(&pick.title).size(12.0).color(pal.fg_muted));
            ui.add_space(6.0);
            let te = ui.add(egui::TextEdit::singleline(&mut pick.query).hint_text("Search Papirus icons by name: phone, git, music, android…").desired_width(f32::INFINITY));
            if ui.input(|i| i.key_pressed(Key::Escape)) {
                done = true;
            }
            te.request_focus();
            ui.add_space(4.0);
            egui::ScrollArea::vertical().max_height(330.0).show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                    for (name, uri) in &uris {
                        let img = egui::Image::new(uri.clone()).fit_to_exact_size(vec2(36.0, 36.0));
                        let selected = pinned.as_deref() == Some(name.as_str());
                        let b = egui::Button::image(img).min_size(vec2(48.0, 48.0)).selected(selected);
                        if ui.add(b).on_hover_text(name.as_str()).clicked() {
                            chosen = Some(Some(name.clone()));
                        }
                    }
                });
                if uris.is_empty() {
                    ui.label(egui::RichText::new("No matching icons").color(pal.fg_dim));
                }
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let label = format!("Automatic ({auto})");
                if ui.add_enabled(pinned.is_some(), egui::Button::new(label)).on_hover_text("Drop the custom icon, back to the icons.toml rules").clicked() {
                    chosen = Some(None);
                }
                if ui.button("Edit icons.toml rules").clicked() {
                    let path = crate::icons::Icons::config_path();
                    let _ = if MAC { std::process::Command::new("open").arg("-t").arg(path).spawn() } else { std::process::Command::new("xdg-open").arg(path).spawn() };
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Close").clicked() {
                        done = true;
                    }
                });
            });
        });
        if resp.should_close() {
            done = true;
        }
        if let Some(c) = chosen {
            self.icons.pin(&pick.key, c);
            done = true;
        }
        if !done {
            self.icon_pick = Some(pick);
        }
    }

    fn new_dialog(&mut self, ctx: &egui::Context, acts: &mut Vec<Act>) {
        let Some(dlg) = self.new_dlg.as_mut() else { return };
        let mut close = false;
        let mut pick: Option<String> = None;
        let resp = egui::Modal::new(egui::Id::unique("new-session")).show(ctx, |ui| {
            ui.set_width(460.0);
            ui.label(egui::RichText::new("New Claude session").size(15.0).color(self.pal.fg_strong));
            ui.add_space(4.0);
            let te = ui.add(egui::TextEdit::singleline(&mut dlg.path).hint_text("Folder, e.g. ~/android.repo/blood-sugar").desired_width(f32::INFINITY));
            te.request_focus();
            if te.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) && !dlg.path.trim().is_empty() {
                pick = Some(dlg.path.trim().to_string());
            }
            ui.add_space(6.0);
            ui.label(egui::RichText::new("RECENT FOLDERS").size(11.0).color(self.pal.header));
            for d in &dlg.dirs {
                if ui.add(egui::Button::new(cs::tilde(d)).frame(false)).clicked() {
                    pick = Some(d.clone());
                }
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.button("Open").clicked() && !dlg.path.trim().is_empty() {
                    pick = Some(dlg.path.trim().to_string());
                }
                if ui.button("Cancel").clicked() {
                    close = true;
                }
            });
        });
        if resp.should_close() {
            close = true;
        }
        if let Some(p) = pick {
            let p = if let Some(rest) = p.strip_prefix("~") { format!("{}{rest}", home()) } else { p };
            if Path::new(&p).is_dir() {
                acts.push(Act::Open(p, None));
                close = true;
            } else {
                self.toast(format!("no such folder: {p}"), ctx);
            }
        }
        if close {
            self.new_dlg = None;
        }
    }
}

impl App {
    /// Show the "Quit?" dialog, bringing the window back if it is minimized or behind others
    fn ask_quit(&mut self, ctx: &egui::Context) {
        self.quit_ask = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        ctx.request_repaint();
    }

    /// "Quit?" and "Close this terminal?" while Claude is working: Enter confirms, Esc or Cancel keeps it running
    fn confirm_dialogs(&mut self, ctx: &egui::Context) {
        let pal = self.pal;
        if self.quit_ask {
            let busy: Vec<String> = self.tabs.iter().filter(|t| t.state == State::Running).map(|t| self.tab_title(t)).collect();
            let (body, hint) = match busy.len() {
                0 => ("Claude has finished in every tab.".to_string(), "Nothing will be interrupted."),
                1 => (format!("Claude is still working in “{}”.", busy[0]), "Quitting stops it mid-turn; the session can be resumed later."),
                n => (format!("Claude is still working in {n} tabs: {}.", busy.join(", ")), "Quitting stops them mid-turn; the sessions can be resumed later."),
            };
            match confirm(ctx, &pal, "quit", "Quit Claude Sessions?", &body, hint, "Quit") {
                Some(true) => {
                    self.quit_ask = false;
                    self.allow_quit = true;
                    #[cfg(target_os = "macos")]
                    quit_guard::ALLOW.store(true, std::sync::atomic::Ordering::Relaxed);
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                Some(false) => {
                    self.quit_ask = false;
                    self.refocus_terminal();
                }
                None => {}
            }
        } else if let Some(id) = self.close_ask {
            let Some(i) = self.tabs.iter().position(|t| t.id == id) else {
                self.close_ask = None;
                return;
            };
            let body = format!("Claude is still working in “{}”.", self.tab_title(&self.tabs[i]));
            match confirm(ctx, &pal, "close", "Close this terminal?", &body, "Closing stops it mid-turn; the session can be resumed later.", "Close") {
                Some(true) => {
                    self.close_ask = None;
                    self.close(i);
                    self.refocus_terminal();
                }
                Some(false) => {
                    self.close_ask = None;
                    self.refocus_terminal();
                }
                None => {}
            }
        }
    }

    fn refocus_terminal(&mut self) {
        if let Some(t) = self.sel.and_then(|s| self.tabs.get_mut(s)) {
            t.term.focus_next = true;
        }
    }
}

impl eframe::App for App {
    /// egui's memory (the tree's width) is saved with the window; demo and test runs keep the user's untouched
    fn persist_egui_memory(&self) -> bool {
        !self.demo
    }

    /// Runs before every ui() and also while the window is hidden (covered, minimized, another Space on macOS),
    /// when eframe skips ui(): hook events, notifications and tab cleanup must not wait for the window to show.
    /// Times from the wall clock: egui's input time stands still while the window is hidden.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let now = self.clock.elapsed().as_secs_f64();
        if let Some(rx) = &self.scanning {
            match rx.try_recv() {
                Ok((sessions, running)) => {
                    self.scanning = None;
                    self.apply_scan(sessions, running);
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.scanning = None,
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        // one at a time; a rescan asked for meanwhile (last_scan reset) starts when this one is in
        if self.scanning.is_none() && now - self.last_scan > 3.0 {
            self.last_scan = now;
            self.rescan_in_background(ctx);
        }
        ctx.request_repaint_after(std::time::Duration::from_secs(1));
        // every tab's terminal events (a background tab's exit or the replies its shell waits for), and only
        // the tab on screen draws frames for its output
        let window_shown = ctx.input(|i| i.viewport().visible() != Some(false));
        for (i, t) in self.tabs.iter_mut().enumerate() {
            t.term.drain_events(ctx, &self.tpal);
            t.term.set_shown(window_shown && self.sel == Some(i));
        }
        self.hook_events(ctx);
        // a click on a tab's notification: that tab, in front
        for id in crate::notify::take_clicked() {
            if let Some(i) = self.tabs.iter().position(|t| t.id == id) {
                self.sel = Some(i);
                self.tabs[i].attention = false;
                self.refocus_terminal();
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
        }
        self.close_untrusted(ctx);
        // tabs whose shell exited (`exit`, or the terminal died) go away
        let before = self.tabs.len();
        self.tabs.retain(|t| !t.term.exited);
        if self.tabs.len() != before {
            self.sel = if self.tabs.is_empty() { None } else { Some(self.sel.unwrap_or(0).min(self.tabs.len() - 1)) };
            self.save_tabs();
        }
        let badge = if self.demo { 0 } else { self.tabs.iter().filter(|t| t.attention).count() };
        if badge != self.badge {
            self.badge = badge;
            crate::notify::set_badge(badge);
        }
        // quitting while Claude works in a tab stops it mid-turn: ask first. A window close (close button, Alt+F4)
        // is cancelled here; ⌘Q, the Dock's Quit and logout by quit_guard (macOS). The dialog is drawn in ui().
        let running = if self.demo { 0 } else { self.tabs.iter().filter(|t| t.state == State::Running).count() };
        #[cfg(target_os = "macos")]
        {
            quit_guard::RUNNING.store(running, std::sync::atomic::Ordering::Relaxed);
            if quit_guard::ASKED.swap(false, std::sync::atomic::Ordering::Relaxed) {
                self.ask_quit(ctx);
            }
        }
        if ctx.input(|i| i.viewport().close_requested()) && !self.allow_quit && running > 0 {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.ask_quit(ctx);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let now = ctx.input(|i| i.time);
        if now - self.last_icon_check > 2.0 {
            self.last_icon_check = now;
            match self.icons.reload_if_changed() {
                Some(Ok(())) => self.toast("Reloaded the icon rules (icons.toml)".into(), &ctx),
                Some(Err(e)) => self.toast(e, &ctx),
                None => {}
            }
        }
        if let Some(s) = self.sel {
            if ctx.input(|i| i.viewport().focused.unwrap_or(true)) {
                self.tabs[s].attention = false;
            }
        }
        let mut acts = vec![];
        self.shortcuts(&ctx, &mut acts);
        let pal = self.pal;

        egui::Panel::bottom("status")
            .exact_size(26.0)
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(pal.bg_title).stroke(Stroke::new(1.0, pal.border)))
            .show(ui, |ui| self.status_bar(ui));
        if self.ui.tree_hidden {
            egui::Panel::left("rail")
                .exact_size(if MAC { 72.0 } else { 56.0 })
                .resizable(false)
                .frame(egui::Frame::new().fill(pal.bg_side))
                .show(ui, |ui| self.rail(ui, &mut acts));
        } else {
            egui::Panel::left("tree")
                .resizable(true)
                .default_size(340.0)
                .size_range(260.0..=560.0)
                .frame(egui::Frame::new().fill(pal.bg_side))
                .show(ui, |ui| self.tree(ui, &mut acts));
        }
        egui::CentralPanel::default().frame(egui::Frame::new().fill(self.tpal.bg)).show(ui, |ui| {
            let font = theme::mono(self.term_font);
            let bold = theme::mono_bold(self.term_font);
            match self.sel {
                Some(s) if s < self.tabs.len() => {
                    let tpal = &self.tpal;
                    self.tabs[s].term.ui(ui, &font, &bold, tpal, self.term_thicken);
                }
                _ => {
                    let r = ui.max_rect();
                    ui.painter().text(r.center(), Align2::CENTER_CENTER, k("Pick a session on the left, or Ctrl+Shift+T for a new one"), FontId::proportional(14.0), pal.fg_dim);
                }
            }
            // files dropped from the file manager → their paths, quoted, into the terminal
            let hovering = ctx.input(|i| !i.raw.hovered_files.is_empty());
            if hovering {
                let r = ui.max_rect().shrink(12.0);
                ui.painter().rect_filled(r, 10.0, alpha(pal.accent, 0.14));
                ui.painter().rect_stroke(r, 10.0, Stroke::new(1.5, pal.accent), egui::StrokeKind::Inside);
                ui.painter().text(r.center(), Align2::CENTER_CENTER, "Drop to paste the path into the terminal", FontId::proportional(16.0), pal.fg_strong);
            }
            let dropped: Vec<String> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_string_lossy().to_string()).collect());
            if !dropped.is_empty() {
                if let Some(s) = self.sel {
                    let quoted: Vec<String> = dropped.iter().map(|p| format!("'{}'", p.replace('\'', "'\\''"))).collect();
                    self.tabs[s].term.paste(&(quoted.join(" ") + " "));
                    self.tabs[s].term.focus_next = true;
                }
            }
        });
        self.new_dialog(&ctx, &mut acts);
        self.icon_picker(&ctx);
        self.confirm_dialogs(&ctx);
        if let Some((msg, t)) = &self.toast {
            if now - t < 4.0 {
                egui::Area::new(egui::Id::unique("toast")).anchor(Align2::CENTER_BOTTOM, vec2(0.0, -40.0)).show(&ctx, |ui| {
                    egui::Frame::new().fill(pal.bg_menu).stroke(Stroke::new(1.0, pal.border_input)).corner_radius(8).inner_margin(10).show(ui, |ui| {
                        ui.label(egui::RichText::new(msg).color(pal.fg_strong));
                    });
                });
                ctx.request_repaint_after(std::time::Duration::from_millis(300));
            } else {
                self.toast = None;
            }
        }
        self.apply(&ctx, acts);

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
                    if let Some(buf) = image::RgbaImage::from_raw(w as u32, h as u32, bytes) {
                        if let Err(e) = buf.save(&path) {
                            eprintln!("screenshot failed: {e}");
                        }
                    }
                    c.send_viewport_cmd(egui::ViewportCommand::Close);
                    c.request_repaint();
                });
                ctx.request_repaint();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn model_names() {
        assert_eq!(super::model_name("claude-opus-5-5"), "Opus 5.5");
        assert_eq!(super::model_name("claude-sonnet-5-20261101"), "Sonnet 5");
        assert_eq!(super::model_name("claude-haiku-5-5"), "Haiku 5.5");
    }
}
