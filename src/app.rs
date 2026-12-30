//! Claude Sessions window: left tree (open terminals + recent sessions, Flutter-style connector lines,
//! details inline under the selected tab), the terminal of the selected tab, a slim status bar.
//! No title bar in TRE (other desktops add theirs); drag the window by the tree header.

use crate::hooks::{ENV_TAB, Tail};
use crate::git::{self, Git, Push};
use crate::gitui::{self, DiffView, GitView};
use crate::beside::{self, Beside, What};
use crate::md::Md;
use crate::page::PageView;
use crate::shells::{HasId, SavedShells, Shells};
use crate::term::{self, Terminal};
use crate::toolwin::{self, Glyph};
use crate::theme::{self, Palette, alpha};
use crate::tokens::{self, Account};
use cs::Info;
use cs::tasks::Status;
use eframe::egui::{self, Align2, Color32, FontId, Key, Modifiers, Rect, Sense, Stroke, pos2, vec2};
use eframe::emath::GuiRounding as _;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const ROW_H: f32 = 56.0;
const ROW_GAP: f32 = 3.0;
const LINE_X: f32 = 18.0; // vertical connector, under the section caret
/// height of the gap between two sidebar sections, its hairline in the middle
const DIVIDER_H: f32 = 13.0;
const ROW_X: f32 = 32.0; // icon column
const ICON: f32 = 34.0;
/// a tab's sub tasks under its row: the line saying what runs (and "N earlier"), and each task's row
const SUB_HEAD_H: f32 = 22.0;
const SUB_ROW_H: f32 = 24.0;
/// earlier sub tasks listed per click on "N earlier"
const MORE: usize = 10;

#[derive(Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
enum State {
    #[default]
    Idle,
    Running,
    /// Claude finished its turn and waits for you (background jobs may still run: see Tab::bg)
    Waiting,
    /// Claude stopped but carries on by itself: its subagents or workflows are working, or a wakeup is scheduled
    Background,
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
    /// the PTY keeper's id of its session (src/ptyd.rs); None: the terminal lives inside the app (demo tabs,
    /// no keeper) and ends with it
    sid: Option<u64>,
    cwd: String,
    session: Option<String>,
    term: Terminal,
    state: State,
    attention: bool,
    notified: bool,
    /// its last turn died on an API error, and nothing has come from a later one
    failed: bool,
    demo_title: Option<String>,
    /// Claude has started its session here (SessionStart hook). Until then the app watches for claude
    /// exiting because the folder isn't trusted, to close the tab.
    started: bool,
    claude_seen: bool,
    /// when the tab was opened (egui time), for the loading line's seconds
    opened: f64,
    /// its program has drawn something; until then the terminal shows a loading line
    loaded: bool,
    /// background work the last Stop left running (a server, a training run, subagents…)
    bg: Vec<crate::hooks::BgTask>,
    /// wakeups the last Stop left scheduled
    crons: usize,
    /// when Claude last took a prompt, stopped or asked for you (ms): a status of its own from before is stale
    changed_ms: u64,
    /// the token its claude was started on (Machine: whatever the whole machine used then)
    account: Account,
    /// what that was called when it started ("login", a token's name…); None: not known (a tab from before)
    started_with: Option<String>,
    /// which token that was, for telling a change from a rename: "login", or the token's last 6 characters; None: not known
    started_key: Option<String>,
    /// its claude was asked to end and the same session starts again on another account once the terminal has exited
    reopening: Option<Reopening>,
    /// the session's own shells, in the tool window beside Claude (src/toolwin.rs)
    shells: Shells<Pane>,
    /// what is open at the right of Claude
    tools: Tools,
    /// the keyboard was last in its shells, not in Claude's terminal: where it goes back to (pass_refocus)
    in_shell: bool,
    /// the repo the Git window shows: picked by hand
    git_pick: Option<String>,
    /// else the one Claude worked in when it was opened: it stays while the window is open, a message is typed for it
    git_at: Option<String>,
}

/// A shell of a session's, in its tool window.
struct Pane {
    id: u64,
    /// the PTY keeper's id of it, as a tab's (Tab::sid)
    sid: Option<u64>,
    /// the folder it started in
    cwd: String,
    term: Terminal,
    /// the program running in it now, read once a second (tick); None: it waits at its prompt
    job: Option<String>,
}

impl Pane {
    /// What its tab is called: the program running in it, else the folder it started in.
    fn name(&self) -> String {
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
struct Tools {
    git: bool,
    terminal: bool,
    max: Option<Tool>,
}

impl Tools {
    fn on(self, tool: Tool) -> bool {
        match tool {
            Tool::Git => self.git,
            Tool::Terminal => self.terminal,
        }
    }

    /// Open, and not behind the other one maximized.
    fn shown(self, tool: Tool) -> bool {
        self.on(tool) && self.max.is_none_or(|m| m == tool)
    }

    fn set(&mut self, tool: Tool, on: bool) {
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
struct Reopening {
    account: Account,
    /// when it was asked (`term::clock`)
    since: f64,
    /// "still waiting" said
    told: bool,
}

/// The Add token dialog's token field
const TOKEN_FIELD: &str = "add-token-field";

fn token_field() -> egui::Id {
    egui::Id::unique(TOKEN_FIELD)
}

/// The account in use in a token menu (the key menu's, a tab's): a green border across the menu's width. Called
/// after the menu's last item, so the width is the one those items give it.
fn mark_in_use(ui: &egui::Ui, row: Option<Rect>, col: Color32) {
    if let Some(row) = row {
        let r = Rect::from_x_y_ranges(ui.min_rect().x_range(), row.y_range()).expand2(vec2(4.0, 3.0)).round_to_pixels(ui.pixels_per_point());
        ui.painter().rect_stroke(r, 5.0, Stroke::new(1.0, col), egui::StrokeKind::Inside);
    }
}

/// How long a reopening tab waits for its claude to end before saying so
const REOPEN_WAIT: f64 = 10.0;

impl Tab {
    /// Runs on the machine's token and the machine has changed since it started (`machine`: its key). A tab that doesn't
    /// know what it started on isn't stale.
    fn stale(&self, machine: &str) -> bool {
        self.account == Account::Machine && self.started_key.as_deref().is_some_and(|k| k != machine)
    }

    /// background jobs that don't wake Claude soon: shells (servers, training), monitors
    fn jobs(&self) -> usize {
        self.bg.iter().filter(|t| !t.wakes_claude()).count()
    }
    /// counted on the app's icon. Not while Claude works: it went on by itself after an API error (a queued prompt)
    fn waits(&self) -> bool {
        self.attention && self.state != State::Running
    }
    /// what closing this tab would end: Claude's work and the programs running in its shells
    fn would_end(&self) -> Option<String> {
        let jobs: Vec<&str> = self.shells.panes().iter().filter_map(|p| p.job.as_deref()).collect();
        let shells = (!jobs.is_empty()).then(|| format!("in its terminal: {}", jobs.join(", ")));
        match (self.at_stake(), shells) {
            (Some(a), Some(b)) => Some(format!("{a}; {b}")),
            (a, b) => a.or(b),
        }
    }
    /// what stopping its Claude would stop, for the confirmations; None when nothing
    fn at_stake(&self) -> Option<String> {
        let work = self.bg.iter().map(|t| t.what.clone()).collect::<Vec<_>>().join(", ");
        match (self.state == State::Running, self.bg.is_empty()) {
            (true, true) => Some("Claude is working".into()),
            (true, false) => Some(format!("Claude is working; background: {work}")),
            (false, false) => Some(format!("background: {work}")),
            (false, true) => None,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Saved {
    cwd: String,
    session: Option<String>,
    /// the tab's id and its keeper session: a restarted app takes the session back into this tab
    #[serde(default)]
    tab: u64,
    #[serde(default)]
    sid: Option<u64>,
    /// Claude started at least once in this tab (a fresh "New session" tab is `false`: nothing to resume)
    #[serde(default)]
    seen: bool,
    /// the token the tab runs on, and what the machine's was called when it started (old files have neither)
    #[serde(default)]
    account: Account,
    #[serde(default)]
    started_with: Option<String>,
    /// unknown (an old file) is not stale
    #[serde(default)]
    started_key: Option<String>,
    #[serde(default)]
    window: SavedWindow,
}

/// A tab's tool window as it was.
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct SavedWindow {
    /// its shells, which the keeper holds
    shells: SavedShells,
    tools: Tools,
    /// what the first builds with them wrote (30-12-2026), when only one showed at a time
    #[serde(skip_serializing)]
    tool: Option<Tool>,
    #[serde(skip_serializing)]
    tool_max: bool,
    git_pick: Option<String>,
}

/// A tab's own state across a restart (with its screen, in the keeper's snapshot): what the hooks had said.
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct Kept {
    cwd: String,
    session: Option<String>,
    state: State,
    attention: bool,
    failed: bool,
    started: bool,
    claude_seen: bool,
    bg: Vec<crate::hooks::BgTask>,
    crons: usize,
    #[serde(alias = "stopped_ms")] // its name before 24-12-2026
    changed_ms: u64,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct UiPrefs {
    folded: [bool; 2],
    tree_hidden: bool,
    /// the MACHINE section (above OPEN) folded to its one-line summary
    machine_folded: bool,
    /// the tool window's width, px (0: never dragged; toolwin::width)
    tool_w: f32,
    /// Git's share of its height, with the shells under it (0: never dragged; toolwin::upper)
    git_share: f32,
    /// the Git window's columns
    git: gitui::Cols,
    /// the folder the last patch file was put in
    patch_dir: Option<String>,
    /// repo → the commit message being written in it
    drafts: HashMap<String, String>,
}

/// the MACHINE section's process list, by what it's sorted
#[derive(Clone, Copy, PartialEq)]
enum Sort {
    Cpu,
    Mem,
}

/// "Delete this session?" asked: its id, and the open tab it is in (the tab closes first), if any
struct DeleteAsk {
    id: String,
    tab: Option<u64>,
}

/// The Clean up dialog (Act::Cleanup): the recent sessions to pick from, moved to the trash at once; and the trash
struct Cleanup {
    trash_tab: bool,
    picked: HashSet<String>,
    by_size: bool,
    /// sessions a claude or a background job uses (cs::busy, read when the dialog opened): not pickable
    busy: HashMap<String, &'static str>,
    trash: Vec<cs::trash::Entry>,
    /// "Empty the trash?" asked, in the dialog's footer
    empty_ask: bool,
}

/// How long the Undo of a delete stays on screen, s
const UNDO_SECS: f64 = 10.0;

/// The Create Patch dialog
struct PatchDlg {
    root: String,
    of: git::PatchOf,
    /// the file, as typed (`~` form)
    path: String,
    /// why the last try made none
    why: String,
    browse: Option<std::sync::mpsc::Receiver<Picked>>,
}

/// "Kill this process?" asked; force: it didn't quit when asked, SIGKILL
struct KillAsk {
    p: crate::sysmon::Proc,
    force: bool,
}

/// whose a listed process is, as far as the app can tell
struct Whose {
    /// "Claude · tab “Lume”", "from tab “Lume”"
    label: String,
    /// what killing it means, for the dialog
    note: String,
    tab: Option<usize>,
    /// this app itself: never killed from here
    this_app: bool,
}

/// The session log (Act::Log), drawn in place of its tab's terminal (App::draw): Close, Esc or a click on a tab (that
/// one too) brings the terminal back. "View more" shows a row whole in a popup over it (log_detail). The app opens no
/// window of its own besides the main one: TRE shows one window of a desk at a time, and the main one hidden stood
/// still (and the whole app with it).
struct LogView {
    /// the tab it was opened from: a /clear there moves the log to the tab's new session
    tab: u64,
    sid: String,
    path: String,
    /// the newest copy from its reader (read_log), and whether one came yet
    log: cs::log::Log,
    loaded: bool,
    err: Option<String>,
    reader: LogReader,
    /// scroll to the newest row on the next frame (egui keeps a scroll area's position from the last open)
    to_end: bool,
    /// the row shown whole in the popup ("View more"), and the popup to scroll back to its top
    detail: Option<usize>,
    detail_top: bool,
    /// Claude's reply in it, as markdown
    md: Md,
    /// screenshots (CSA_LOG_OPEN): the last row in the popup once read
    demo_detail: bool,
    /// an Esc press was the log's: it closes on that Esc's release (log_list)
    esc_armed: bool,
}

impl LogView {
    /// Takes the newest copy its reader left.
    fn poll(&mut self) {
        let Some((log, err)) = self.reader.take() else {
            if self.reader.thread.is_finished() && self.err.is_none() {
                self.err = Some(format!("reading {} failed", cs::tilde(&self.path)));
            }
            return;
        };
        // another file, read again from the start: the old row numbers mean nothing
        let reset = self.loaded && log.resets != self.log.resets;
        let first = !self.loaded;
        (self.log, self.err, self.loaded) = (log, err, true);
        if first && self.demo_detail {
            self.detail = self.log.rows.len().checked_sub(1);
        }
        if reset {
            self.detail = None;
            self.to_end = true;
        }
    }
}

/// See App::raw_input_hook: KWin's empty preedits, meaningless while nothing is being composed.
fn drop_idle_preedits(events: &mut Vec<egui::Event>, composing: bool) {
    if !composing {
        events.retain(|e| !matches!(e, egui::Event::Ime(egui::ImeEvent::Preedit { text, .. }) if text.is_empty()));
    }
}

/// See App::raw_input_hook: a mouse's notch is a line at least.
#[cfg(any(target_os = "macos", test))]
fn whole_notches(events: &mut [egui::Event]) {
    for e in events {
        if let egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Line, delta, .. } = e {
            for d in [&mut delta.x, &mut delta.y] {
                if *d != 0.0 && d.abs() < 1.0 {
                    *d = d.signum();
                }
            }
        }
    }
}

/// The log's reader (src/reader.rs): a thread of its own owns the Log, reads what Claude appends once a second, and
/// leaves a copy in its slot after each change. It runs until `stop` gets a message (App::drop_log_view) or is dropped.
type LogReader = crate::reader::Reader<cs::log::Log>;

fn read_log(path: String, ctx: egui::Context) -> LogReader {
    crate::reader::read(path, ctx, cs::log::Log::update)
}

/// a log row's height: two lines (the request, the reply's first line). Every row is as tall, so only the rows on
/// screen are laid out: the log costs the same with 20 requests or 2000.
pub(crate) const LOG_ROW_H: f32 = 40.0;

struct IconPick {
    key: String,
    title: String,
    cwd: String,
    query: String,
    /// the All icons tab (else Suggested), with its pictures once opened
    all_tab: bool,
    all: Option<crate::icon_grid::AllTab>,
}

impl IconPick {
    fn new(key: String, title: String, cwd: String, query: String) -> Self {
        Self { key, title, cwd, query, all_tab: false, all: None }
    }
}

struct NewDlg {
    path: String,
    /// recent session folders, newest first, `~` form
    dirs: Vec<String>,
    /// rows under the field for `shown_for` (recomputed when the field changes)
    shown: Vec<cs::folders::Suggestion>,
    shown_for: Option<String>,
    /// row picked with ↑↓ (Enter opens it)
    sel: Option<usize>,
    /// the field was filled in code: put the cursor at its end
    cursor_end: bool,
    /// the system's folder picker (Browse…) while it is open
    browse: Option<std::sync::mpsc::Receiver<Picked>>,
}

/// What the system's folder picker gave back.
enum Picked {
    Folder(String),
    Cancelled,
    /// no picker to run (Linux without tre-filemanager, a desktop portal, kdialog or zenity)
    Unavailable,
}

/// Runs the system's folder picker starting at `start`, on a thread of its own (it waits for the user), and
/// sends back what was picked: macOS `choose folder` (osascript); elsewhere tre-filemanager's when it's
/// installed, else the desktop portal's (the dialog of Plasma, GNOME, or of the session's portal.conf), else
/// kdialog or zenity.
/// `prompt`: what it is for.
fn pick_folder(prompt: &'static str, start: String, ctx: egui::Context) -> std::sync::mpsc::Receiver<Picked> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        #[cfg(not(target_os = "macos"))]
        if let Some(picked) = tre_filemanager_pick(prompt, &start).or_else(|| portal::pick_folder(prompt, &start)) {
            let _ = tx.send(picked);
            ctx.request_repaint();
            return;
        }
        let run = |cmd: &str, args: &[String]| std::process::Command::new(cmd).args(args).output();
        let out = if cfg!(target_os = "macos") {
            let start = start.replace('\\', "\\\\").replace('"', "\\\"");
            let script = format!("POSIX path of (choose folder with prompt \"{prompt}\" default location (POSIX file \"{start}\"))");
            run("osascript", &["-e".into(), script])
        } else {
            run("kdialog", &["--getexistingdirectory".into(), start.clone()])
                .or_else(|_| run("zenity", &["--file-selection".into(), "--directory".into(), format!("--filename={start}/")]))
        };
        let picked = match out {
            Ok(o) if o.status.success() => {
                let p = String::from_utf8_lossy(&o.stdout).trim().to_string();
                if p.is_empty() { Picked::Cancelled } else { Picked::Folder(p) }
            }
            Ok(_) => Picked::Cancelled,
            Err(_) => Picked::Unavailable,
        };
        let _ = tx.send(picked);
        ctx.request_repaint();
    });
    rx
}

/// tre-filemanager's folder picker (`--pick-folder`), when it's on PATH and has one. None: no such picker, or it
/// failed (no display…), so the next one is tried.
#[cfg(not(target_os = "macos"))]
fn tre_filemanager_pick(prompt: &str, start: &str) -> Option<Picked> {
    let path = std::env::var_os("PATH")?;
    let exe = std::env::split_paths(&path).map(|d| d.join("tre-filemanager")).find(|p| p.is_file())?;
    pick_with_tre_filemanager(&exe, prompt, start)
}

/// `exe --pick-folder`: it prints the folder chosen and exits 0, or exits 1 when cancelled. A build from before
/// the picker would take the flag for a folder to open and stay up as a File Manager window, so the binary is
/// looked through for the flag first (its `--help` text holds it; tre-filemanager's tests/cli.rs checks).
#[cfg(not(target_os = "macos"))]
fn pick_with_tre_filemanager(exe: &Path, prompt: &str, start: &str) -> Option<Picked> {
    const FLAG: &str = "--pick-folder";
    let file = std::fs::File::open(exe).ok()?;
    // SAFETY: read only; an update replaces the binary with a new file (install.sh renames over it)
    let map = unsafe { memmap2::Mmap::map(&file) }.ok()?;
    if !map.windows(FLAG.len()).any(|w| w == FLAG.as_bytes()) {
        return None;
    }
    drop(map);
    let out = std::process::Command::new(exe).args([FLAG, "--title", prompt, start]).output().ok()?;
    let printed = String::from_utf8_lossy(&out.stdout);
    let folder = printed.strip_suffix('\n').unwrap_or(&printed);
    match out.status.code() {
        Some(0) if !folder.is_empty() => Some(Picked::Folder(folder.to_string())),
        Some(1) => Some(Picked::Cancelled),
        _ => None,
    }
}

/// org.freedesktop.portal.FileChooser: the folder picker of whatever desktop runs, kdialog or zenity not needed
#[cfg(not(target_os = "macos"))]
mod portal {
    use super::Picked;
    use std::collections::HashMap;
    use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

    const DESKTOP: &str = "org.freedesktop.portal.Desktop";

    /// None when there is no portal to ask (or it failed before showing anything): the caller tries kdialog and zenity
    pub fn pick_folder(prompt: &str, start: &str) -> Option<Picked> {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let bus = zbus::blocking::Connection::session().ok()?;
        // the Request's path follows from our bus name and the token: listen on it before asking, or a fast
        // answer would come before the listener
        let token = format!("claude_sessions_{}_{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        let sender = bus.unique_name()?.as_str().trim_start_matches(':').replace('.', "_");
        let path = format!("/org/freedesktop/portal/desktop/request/{sender}/{token}");
        let proxy = |path: &str, iface: &'static str| {
            zbus::blocking::proxy::Builder::<zbus::blocking::Proxy>::new(&bus)
                .destination(DESKTOP)
                .and_then(|b| b.path(path.to_string()))
                .and_then(|b| b.interface(iface))
                .map(|b| b.cache_properties(zbus::proxy::CacheProperties::No))
                .and_then(|b| b.build())
                .ok()
        };
        let mut responses = proxy(&path, "org.freedesktop.portal.Request")?.receive_signal("Response").ok()?;
        let mut folder = start.as_bytes().to_vec();
        folder.push(0);
        let options: HashMap<&str, Value> = HashMap::from([
            ("handle_token", Value::from(token.as_str())),
            ("directory", Value::from(true)),
            ("modal", Value::from(true)),
            ("current_folder", Value::from(folder)),
        ]);
        let chooser = proxy("/org/freedesktop/portal/desktop", "org.freedesktop.portal.FileChooser")?;
        let _: OwnedObjectPath = chooser.call("OpenFile", &("", prompt, options)).ok()?;
        let (code, results): (u32, HashMap<String, OwnedValue>) = responses.next()?.body().deserialize().ok()?;
        match code {
            0 => {
                let uris: Vec<String> = results.get("uris").and_then(|v| v.try_clone().ok()).and_then(|v| v.try_into().ok()).unwrap_or_default();
                Some(uris.first().and_then(|u| file_path(u)).map_or(Picked::Cancelled, Picked::Folder))
            }
            1 => Some(Picked::Cancelled),
            _ => None,
        }
    }

    /// file:///home/me/My%20Folder → /home/me/My Folder
    pub(super) fn file_path(uri: &str) -> Option<String> {
        let rest = uri.strip_prefix("file://")?;
        let rest = &rest[rest.find('/')?..];
        let (mut out, b) = (Vec::with_capacity(rest.len()), rest.as_bytes());
        let mut i = 0;
        while i < b.len() {
            let hex = |c: u8| (c as char).to_digit(16);
            match (b[i], b.get(i + 1).copied().and_then(hex), b.get(i + 2).copied().and_then(hex)) {
                (b'%', Some(h), Some(l)) => {
                    out.push((h * 16 + l) as u8);
                    i += 3;
                }
                (c, ..) => {
                    out.push(c);
                    i += 1;
                }
            }
        }
        String::from_utf8(out).ok()
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn portal_uris_become_paths() {
            assert_eq!(super::file_path("file:///home/me/My%20Folder").as_deref(), Some("/home/me/My Folder"));
            assert_eq!(super::file_path("file:///home/me/D%E1%BB%B1%20%C3%A1n").as_deref(), Some("/home/me/Dự án"));
            assert_eq!(super::file_path("file://localhost/tmp/x").as_deref(), Some("/tmp/x"));
            assert_eq!(super::file_path("/tmp/x"), None);
        }

        /// tre-filemanager's picker: a folder (exit 0), cancelled (exit 1), or not asked at all when the binary
        /// has no `--pick-folder` (an older build would open a File Manager window instead).
        #[test]
        fn tre_filemanager_picks_only_when_it_can() {
            use std::os::unix::fs::PermissionsExt;
            let dir = std::env::temp_dir().join(format!("csa-tre-pick-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let fake = |name: &str, body: &str| {
                let p = dir.join(name);
                std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
                std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
                p
            };
            let picks = |p: &std::path::Path| super::super::pick_with_tre_filemanager(p, "Pick", "/tmp");
            // the start folder is the last argument
            let chosen = fake("chosen", r#"[ "$1" = --pick-folder ] && [ "$4" = /tmp ] && echo "/home/me/Dự án " && exit 0; exit 2"#);
            assert!(matches!(picks(&chosen), Some(super::Picked::Folder(f)) if f == "/home/me/Dự án "));
            assert!(matches!(picks(&fake("cancelled", "# --pick-folder\nexit 1")), Some(super::Picked::Cancelled)));
            assert!(picks(&fake("failed", "# --pick-folder\nexit 2")).is_none(), "a failure goes on to the next picker");
            assert!(picks(&fake("old", "echo /home/me; exit 0")).is_none(), "no picker in it: not run");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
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

pub struct App {
    /// what the app knows and runs: tabs, sessions, icons, processes, settings. Changed by `apply` (the Acts a frame
    /// recorded) and `tick`; drawing only reads it
    m: Model,
    /// what is on screen: the selection, dialogs, folds, the search. Drawing keeps it
    v: View,
    shot: Option<Shot>,
}

/// What the app reads, writes and starts outside itself: the user's own (`Outside::user`), or a test's
/// (`Outside::test`: a folder of its own, and the programs it would start listed instead).
struct Outside {
    /// the sessions (~/.claude) and their trash
    places: cs::trash::Places,
    /// where the open tabs are kept for the next start (None: not kept, as in demo runs)
    tabs_file: Option<PathBuf>,
    /// pins and the first rules written to the user's files (not in demo runs and tests)
    write_icons: bool,
    /// None: the programs run (a tab's shell, the file manager, the editor). Some: they're listed here instead, and
    /// a tab runs `cat`
    started: Option<Vec<String>>,
    /// the terminal's own colors and font size (terminal.toml), read at start and again when it changes; None: the
    /// look alone
    own_look_file: Option<PathBuf>,
    /// the saved tokens (claude-switch's folder, read and written as the script does) and Claude's settings.json
    /// (what the machine runs on)
    tokens_dir: PathBuf,
    settings_file: PathBuf,
    /// what a token check and the writes after it do
    switch: SwitchBy,
    /// where a patch file is put, until another folder is chosen
    patches: PathBuf,
    /// what Claude's hooks append to
    events: PathBuf,
    /// whether the session list is read again as the app runs (tests keep the one they made)
    scans: bool,
    /// tests: a tab's program that can't start
    #[cfg(test)]
    broken_shell: bool,
}

/// What a token check (`claude -p`) and the writes after it do.
#[derive(Clone, Copy, PartialEq)]
enum SwitchBy {
    /// the check runs (on a thread); the files are written
    Run,
    /// the check is listed in `Outside::started` and passes; the files (a test's) are written
    List,
    /// nothing runs or is written: a demo or screenshot must never change the machine
    Never,
}

impl Outside {
    fn user(demo: bool) -> Outside {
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
    fn test(places: cs::trash::Places) -> Outside {
        let (tokens_dir, settings_file) = (places.claude.with_file_name("tokens"), places.claude.join("settings.json"));
        let (events, patches) = (places.claude.with_file_name("events.jsonl"), places.claude.with_file_name("work"));
        Outside { places, tabs_file: None, write_icons: false, started: Some(vec![]), own_look_file: None, tokens_dir, settings_file, switch: SwitchBy::List, patches, events, scans: false, broken_shell: false }
    }

    /// The saved tokens and the machine's, read now; None when nothing changed since `stamp`.
    fn read_tokens(&self, stamp: &mut Option<tokens::Stamp>) -> Option<tokens::Tokens> {
        let now = tokens::stamp(&self.tokens_dir, &self.settings_file);
        if stamp.as_ref() == Some(&now) {
            return None;
        }
        *stamp = Some(now);
        Some(tokens::read(&self.tokens_dir, &self.settings_file))
    }

    fn token_file(&self, name: &str) -> PathBuf {
        self.tokens_dir.join(format!("{name}.json"))
    }

    /// Token `value` tried with one `claude -p` call (`tokens::check`) on a thread: the reply through the receiver.
    fn check_token(&mut self, value: &str, ctx: &egui::Context) -> std::sync::mpsc::Receiver<Result<(), String>> {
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
    fn write_machine(&self, value: Option<&str>) -> Result<Option<String>, String> {
        if self.switch == SwitchBy::Never {
            return Err("demo: the machine's account isn't changed".into());
        }
        tokens::set_machine(&self.tokens_dir, &self.settings_file, value)
    }

    /// Token `value` saved as `name` (`tokens::store`).
    fn store_token(&self, name: &str, value: &str) -> Result<(), String> {
        if self.switch == SwitchBy::Never {
            return Err("demo: no token is saved".into());
        }
        tokens::store(&self.tokens_dir, name, value)
    }

    /// The old claude-switch's one token moved into the tokens folder (`tokens::migrate`), as the script does.
    fn migrate_tokens(&self) -> Option<String> {
        if self.switch == SwitchBy::Never {
            return None;
        }
        tokens::migrate(&self.tokens_dir)
    }

    /// Opens what the person asked for (a folder, icons.toml) in its program.
    fn launch(&mut self, cmd: std::process::Command) {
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

    fn notify(&mut self, tab: u64, title: &str, body: &str) {
        match &mut self.started {
            None => crate::notify::send(tab, title, body),
            Some(list) => list.push(format!("notify: {body}")),
        }
    }

    /// The program a shell of the tool window runs (plain_shell); a test's: `sh`, listed.
    fn shell_program(&mut self, cwd: &str) -> (String, Vec<String>) {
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
    fn tab_program(&mut self, cmd: &str) -> (String, Vec<String>) {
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

/// A part of the model that changes through a shared reference (a channel's receiver takes a message with `&self`,
/// the PTY keeper starts and closes sessions with `&self`): only `&mut` reaches it, so drawing, which holds the
/// model shared, can't take a scan or close a session (CLAUDE.md).
struct Owned<T>(T);

impl<T> Owned<T> {
    fn get(&mut self) -> &mut T {
        &mut self.0
    }
}

impl Owned<Option<&'static crate::ptyd::Client>> {
    /// the tabs run in a keeper (they outlive the app)
    fn is_some(&self) -> bool {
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
type SessionFilter<'a> = (&'a str, &'a dyn Fn(&Info) -> bool);

/// What the app knows and runs (see App::m).
struct Model {
    pal: Palette,
    tpal: term::Palette,
    /// the terminal's look before terminal.toml's colors (Ghostty's or Konsole's), and that file's mtime when last read
    tpal_base: term::Palette,
    own_look_mtime: Option<std::time::SystemTime>,
    sessions: Vec<Info>,
    elsewhere: HashMap<String, u32>,
    last_scan: f64,
    /// a rescan running on its own thread (reading every session file and the process table can take a
    /// while, e.g. after a cold start): its sessions and the claudes running them
    scanning: Owned<Option<std::sync::mpsc::Receiver<Scan>>>,
    /// the count on the app's icon: tabs that finished or need you while you weren't looking
    badge: usize,
    tabs: Vec<Tab>,
    next_id: u64,
    /// the PTY keeper the tabs run in, so they outlive the app (None in demo and test runs, or without one)
    keeper: Owned<Option<&'static crate::ptyd::Client>>,
    /// where it reads, writes and starts things: the user's, or a test's
    out: Outside,
    /// a new build replaced the binary: the status bar offers to restart into it, sessions kept
    update_ready: bool,
    /// the window was closed to the tray: the app goes on without it (`wait_hidden`)
    hiding: bool,
    /// when the free heap was last given back (mem.rs)
    gave_back: f64,
    /// the terminal font named by the Konsole profile, installed again in each new window
    font: Option<String>,
    tail: Tail,
    /// the first read after start goes on from where the app before stopped: of those events only the tabs taken
    /// back from it count (other ids may be reused by now)
    backlog_only: Option<Vec<u64>>,
    kinds: std::cell::RefCell<HashMap<String, Kind>>,
    /// the user said quit: the next close goes through
    allow_quit: bool,
    /// sessions whose tab was closed to delete them, when, and the tab's claude (pid, start): moved to the trash
    /// once that claude has quit
    close_then_delete: Vec<(String, f64, Option<PidStart>)>,
    close_check: f64,
    /// when the trash was last purged (self.clock)
    purged: f64,
    demo: bool,
    claude: String,
    /// the terminal's font size: terminal.toml's, else the look's (`term_font_base`)
    term_font: f32,
    term_font_base: f32,
    term_thicken: bool,
    icons: crate::icons::Icons,
    /// every open tab's sub tasks, read on a thread of its own
    watch: crate::subtasks::Watch,
    /// when the claude running each session started (session path → ms, Claude Code's registry): a task begun
    /// before is no longer running
    claude_started: HashMap<String, u64>,
    /// screenshots of the demo tabs' real sub tasks, read as the app reads them (CSA_TASKS=real), not made up
    real_tasks: bool,
    /// screenshots: the task to show once the selected tab's list is in (CSA_TASK=N)
    demo_task: Option<usize>,
    last_icon_check: f64,
    last_launch_check: f64,
    /// when the shells' jobs were last read (Pane::job)
    last_job_check: f64,
    clock: std::time::Instant,
    /// the computer's load for the MACHINE section, sampled while the tree is on screen
    mon: crate::sysmon::Monitor,
    /// processes asked to quit, and when (wall s): those still running after 3 s get a force-kill question
    stopping: Vec<(crate::sysmon::Proc, f64)>,
    stop_check: f64,
    /// running claudes: pid → session file, to name them and what they started in the process list
    claudes: HashMap<u32, String>,
    /// the saved tokens and what the machine runs on, and the files' times when last read
    tokens: tokens::Tokens,
    tokens_stamp: Option<tokens::Stamp>,
    /// a token being tried (one at a time): what it is for, for the status bar; the check and what follows it
    switching: Option<String>,
    switch_job: Owned<Option<SwitchJob>>,
    /// the selected session's repo (src/git.rs)
    git: Git,
    git_job: Owned<Option<GitJob>>,
    /// "Committing…", while it does
    git_busy: Option<String>,
}

/// A token being tried with a `claude -p` call, and what is done with it once it works.
struct SwitchJob {
    rx: std::sync::mpsc::Receiver<Result<(), String>>,
    then: Then,
}

/// A commit or a push going on, on a thread of its own: the repo, and its answer.
struct GitJob {
    rx: std::sync::mpsc::Receiver<GitDone>,
    root: String,
}

/// Git busy with nothing that changes a repo
const READING: &str = "Reading…";
const PATCHING: &str = "Making the patch…";

enum GitDone {
    /// not pushed: this branch has moved since the push was shown, and what one sends now
    Moved(String, Result<Push, String>),
    /// its message; the new commit; and, when it was to be pushed, what that sends
    Commit(git::ToCommit, Result<String, String>, Option<Result<Push, String>>),
    Plan(Result<Push, String>),
    /// saved there, or (None) for the clipboard
    Patch(git::PatchOf, Option<PathBuf>, Result<Vec<u8>, String>),
    Push(Push, Result<(), String>),
}

/// What a token that works is for. The value is held only while it is tried.
enum Then {
    /// the whole machine onto a saved token
    Machine { value: String },
    /// saved as `name`
    Add { name: String, value: String },
}

/// What is on screen (see App::v).
struct View {
    sel: Option<usize>,
    search: String,
    focus_search: bool,
    new_dlg: Option<NewDlg>,
    confirm: Option<String>,
    /// "Quit?" asked: the window was closed (or ⌘Q) while Claude was working in a tab
    quit_ask: bool,
    /// "Close this terminal?" asked for this tab id: Claude is working in it
    close_ask: Option<u64>,
    /// "Close this shell?" asked for these shells (their ids): a program runs in them
    shell_ask: Option<Vec<u64>>,
    delete_ask: Option<DeleteAsk>,
    cleanup: Option<Cleanup>,
    /// what the last delete moved to the trash, and when (term::clock): Undo for UNDO_SECS
    undo: Option<(Vec<cs::trash::Entry>, f64)>,
    toast: Option<(String, f64)>,
    ui: UiPrefs,
    icon_pick: Option<IconPick>,
    /// every installed icon, read on a thread the first time a picker opens
    icon_catalog: crate::icon_grid::Catalog,
    log_view: Option<LogView>,
    /// one of a tab's sub tasks in place of its terminal (src/subtasks.rs), as the log is; the two never show at once
    task_view: Option<crate::subtasks::TaskView>,
    /// a tab's sub tasks unfolded (true) or folded (false) by hand, by tab id; else unfolded while one runs
    sub_open: HashMap<u64, bool>,
    /// how many of a tab's earlier sub tasks (earlier requests', newest first) are listed too, by tab id
    sub_more: HashMap<u64, usize>,
    /// nothing held Esc when the last frame ended: an Esc now closes the log (log_list)
    esc_free: bool,
    /// the selected tab's terminal is to take the keyboard back (a dialog closed): App::draw passes it on
    refocus: bool,
    /// the Git window's state, by repo: its filters, what is ticked, the message typed
    git: HashMap<String, GitView>,
    /// the file whose diff is open over a tab's (its id) terminal
    beside: HashMap<u64, Beside>,
    /// "Push 3 commits to origin/main?" asked for this repo
    push_ask: Option<(String, Push)>,
    patch_dlg: Option<PatchDlg>,
    /// Esc pressed in the Git window: on its release the keyboard goes back to Claude
    git_esc: bool,
    /// the shell that had the keyboard when the last frame ended: ⌘W closes it rather than the session
    shell_focus: Option<u64>,
    /// or Claude's terminal has it
    claude_focus: bool,
    /// a demo or screenshot run (a log or a task opens with its detail when asked to)
    demo: bool,
    /// where the folds are kept (None: not kept, as in demo runs and tests)
    ui_file: Option<PathBuf>,
    /// the top processes listed under MACHINE (clicking CPU or RAM), sorted by that
    procs: Option<Sort>,
    /// the processes on screen and their sort: kept while the pointer is over the list (or its menu is open), so
    /// nothing moves under a click
    proc_view: Vec<crate::sysmon::Proc>,
    proc_view_sort: Option<Sort>,
    /// where the list was last frame, and whether it was held then
    proc_rect: Rect,
    proc_held: bool,
    kill_ask: Option<KillAsk>,
    /// "Reopen with another token?" asked: the tab (id), the account, while Claude works in it
    reopen_ask: Option<(u64, Account)>,
    /// the Add token dialog
    add_dlg: Option<AddDlg>,
    /// the status bar's list of branches is open; it has just closed, and the keyboard goes back to the terminal
    branch_menu: bool,
    branch_menu_left: bool,
    /// screenshots (CSA_TOKEN_UI): branch = the status bar's list of branches open, chip = the status bar's popup open, menu = the selected tab's menu (right-clicked), submenu = its Token
    /// submenu shown in it, add = the Add token dialog
    demo_ui: Option<String>,
    /// where the selected tab's row was last drawn: the menu and submenu screenshots right-click it
    demo_row: Option<egui::Pos2>,
}

/// The Add token dialog: the name and the token being typed (the token is cleared when it is submitted).
#[derive(Default)]
struct AddDlg {
    name: String,
    token: String,
}

impl Model {
    /// What the app knows when it starts: nothing read yet (App::new starts the first scan). `konsole`: the user's
    /// terminal look; `out`: where it reads, writes and starts things (the user's, or a test's).
    fn new(ctx: &egui::Context, konsole: Option<&term::KonsoleLook>, out: Outside, demo: bool, real_tasks: bool) -> Model {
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
    fn reload_own_look(&mut self) -> Option<Result<(), String>> {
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
    fn reload_tokens(&mut self, force: bool) {
        if force {
            self.tokens_stamp = None;
        }
        if let Some(t) = self.out.read_tokens(&mut self.tokens_stamp) {
            self.tokens = t;
        }
    }

    /// Tabs running on the machine's token that has changed since they started.
    fn stale_tabs(&self) -> Vec<usize> {
        let machine = self.tokens.machine_key();
        // a tab with no session can't be resumed, so it is never counted
        (0..self.tabs.len()).filter(|&i| self.tabs[i].session.is_some() && self.tabs[i].stale(&machine)).collect()
    }

    fn info(&self, session: &Option<String>) -> Option<&Info> {
        let id = session.as_deref()?;
        self.sessions.iter().find(|s| s.id == id)
    }

    fn tab_title(&self, t: &Tab) -> String {
        if let Some(d) = &t.demo_title {
            return d.clone();
        }
        self.info(&t.session).map(cs::title).filter(|s| !s.is_empty()).unwrap_or_else(|| "New session".into())
    }

    /// When the claude running tab `i`'s session started (ms): a task begun before it is no longer running. 0 while the
    /// hooks say Claude works and the scan hasn't found its claude yet; None when no claude runs the session.
    fn claude_since(&self, i: usize) -> Option<u64> {
        if self.demo && !self.real_tasks {
            return Some(0);
        }
        let t = self.tabs.get(i)?;
        let started = self.info(&t.session).and_then(|s| self.claude_started.get(&s.path).copied());
        started.or((matches!(t.state, State::Running | State::Background)).then_some(0))
    }

    /// The tab and pane of shell `id`
    fn shell(&self, id: u64) -> Option<(usize, &Pane)> {
        self.tabs.iter().enumerate().find_map(|(i, t)| Some((i, t.shells.get(id)?)))
    }

    /// Where a new shell of tab `i` starts: the repo Claude is working in, else the session's folder.
    fn shell_dir(&self, i: usize) -> String {
        self.repos(i).first().filter(|r| Path::new(r).is_dir()).unwrap_or(&self.tabs[i].cwd).clone()
    }

    /// The repos tab `i`'s Claude worked in, newest first.
    fn repos(&self, i: usize) -> &[String] {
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
    fn opens_on(&self, i: usize) -> Option<String> {
        let d = &self.git.data;
        match self.known_repos(i)? {
            [first, ..] => Some(first.clone()),
            [] => d.root.clone().filter(|r| d.tab == self.tabs[i].id && d.repos.first() == Some(r)),
        }
    }

    /// Git is changing a repo: what it is at ("Committing…").
    fn git_writes(&self) -> Option<&str> {
        self.git_busy.as_deref().filter(|b| ![READING, PATCHING].contains(b))
    }

    /// Tab `i`'s sub tasks, and its session's transcript they were read from
    fn sub_list(&self, i: usize) -> Option<(&cs::tasks::List, &str)> {
        let path = self.info(&self.tabs.get(i)?.session)?.path.as_str();
        Some((self.watch.lists.get(path)?, path))
    }

    fn kind(&self, dir: &str) -> Kind {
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
    fn whose(&self, p: &crate::sysmon::Proc) -> Option<Whose> {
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

impl View {
    /// Nothing open yet; the folds as last kept (`ui`), kept in `ui_file` from now on (None: not kept).
    fn new(mut ui: UiPrefs, ui_file: Option<PathBuf>, demo: bool) -> View {
        let git = std::mem::take(&mut ui.drafts).into_iter().map(|(r, m)| (r, GitView::with(m))).collect();
        View {
        sel: None,
        search: String::new(),
        focus_search: false,
        new_dlg: None,
        confirm: None,
        quit_ask: false,
        close_ask: None,
        shell_ask: None,
        delete_ask: None,
        cleanup: None,
        undo: None,
        toast: None,
        icon_pick: None,
        icon_catalog: Default::default(),
        log_view: None,
        task_view: None,
        sub_open: HashMap::new(),
        sub_more: HashMap::new(),
        esc_free: true,
        refocus: false,
        shell_focus: None,
        claude_focus: false,
        git,
        beside: HashMap::new(),
        push_ask: None,
        patch_dlg: None,
        git_esc: false,
        demo,
        procs: None,
        proc_view: vec![],
        proc_view_sort: None,
        proc_rect: Rect::NOTHING,
        proc_held: false,
        kill_ask: None,
        reopen_ask: None,
        add_dlg: None,
            branch_menu: false,
            branch_menu_left: false,
        demo_ui: None,
        demo_row: None,
        ui,
        ui_file,
        }
    }
    fn toast(&mut self, msg: String, _ctx: &egui::Context) {
        self.toast = Some((msg, term::clock()));
    }

    fn toggle_fold(&mut self, k: usize) {
        self.ui.folded[k] = !self.ui.folded[k];
        self.save_ui();
    }

    fn toggle_procs(&mut self, sort: Sort) {
        self.procs = if self.procs == Some(sort) { None } else { Some(sort) };
    }

    fn save_ui(&mut self) {
        let Some(path) = &self.ui_file else { return };
        self.ui.drafts = self.git.iter().filter_map(|(r, v)| Some((r.clone(), v.draft()?.to_string()))).collect();
        let _ = std::fs::create_dir_all(path.parent().unwrap());
        let _ = std::fs::write(path, serde_json::to_vec(&self.ui).unwrap_or_default());
    }

    /// Stops the log's reader and lets the log go: its tab shows the terminal again.
    fn drop_log_view(&mut self) {
        if let Some(v) = self.log_view.take() {
            let _ = v.reader.stop.send(());
        }
    }

    fn drop_task_view(&mut self) {
        if let Some(mut v) = self.task_view.take() {
            v.stop();
        }
    }

    /// The log or a task, whichever shows in place of a terminal, goes: the terminal again.
    fn drop_panes(&mut self) {
        self.drop_log_view();
        self.drop_task_view();
    }

    /// A dialog of the app's is open (it takes Esc).
    fn dialog_open(&self) -> bool {
        self.new_dlg.is_some()
            || self.icon_pick.is_some()
            || self.close_ask.is_some()
            || self.shell_ask.is_some()
            || self.push_ask.is_some()
            || self.patch_dlg.is_some()
            || self.delete_ask.is_some()
            || self.cleanup.is_some()
            || self.kill_ask.is_some()
            || self.reopen_ask.is_some()
            || self.add_dlg.is_some()
            || self.quit_ask
    }

    /// the selected tab's terminal takes the keyboard back (App::draw passes it on before drawing it)
    fn refocus_terminal(&mut self) {
        self.refocus = true;
    }

    /// The log is shown in place of tab `i`'s terminal (log_follow keeps it on the selected tab).
    fn log_covers(&self, m: &Model, i: usize) -> bool {
        self.log_view.as_ref().is_some_and(|v| m.tabs.get(i).is_some_and(|t| t.id == v.tab))
    }

    /// The log, a task, a diff or the maximized tool window is shown in place of tab `i`'s terminal.
    fn covered(&self, m: &Model, i: usize) -> bool {
        if m.tabs.get(i).is_some_and(|t| t.tools.max.is_some() || self.beside.get(&t.id).is_some_and(|b| b.front)) {
            return true;
        }
        self.log_covers(m, i) || self.task_view.as_ref().is_some_and(|v| m.tabs.get(i).is_some_and(|t| t.id == v.tab))
    }

    /// Shows the tab's session log in place of its terminal; already showing it, nothing changes.
    fn open_log(&mut self, m: &Model, i: usize, ctx: &egui::Context) {
        let Some(t) = m.tabs.get(i) else { return };
        let tab = t.id;
        let Some(s) = m.info(&t.session) else { return };
        if self.log_view.as_ref().is_some_and(|v| v.sid == s.id) {
            return;
        }
        let (sid, path) = (s.id.clone(), s.path.clone());
        let reader = read_log(path.clone(), ctx.clone());
        let demo_detail = self.demo && std::env::var_os("CSA_LOG_OPEN").is_some();
        self.drop_task_view();
        self.drop_log_view();
        self.log_view = Some(LogView {
            tab, sid, path, log: cs::log::Log::default(), loaded: false, err: None, reader,
            to_end: true, detail: None, detail_top: false,
            md: Md::default(), demo_detail, esc_armed: false,
        });
    }

    /// Shows one of tab `i`'s sub tasks in place of its terminal (the log goes); already showing it, nothing changes.
    fn open_task(&mut self, m: &Model, i: usize, tool_use: String) {
        let Some(t) = m.tabs.get(i) else { return };
        let Some(path) = m.info(&t.session).map(|s| s.path.clone()) else { return };
        if self.task_view.as_ref().is_some_and(|v| v.tab == t.id && v.tool_use == tool_use) {
            return;
        }
        let id = t.id;
        self.drop_panes();
        let demo_detail = self.demo && std::env::var_os("CSA_TASK_OPEN").is_some();
        self.task_view = Some(crate::subtasks::TaskView::new(id, path, tool_use, demo_detail));
    }

    /// Keeps the log on its tab: another tab picked (or its own gone) closes it, a /clear there moves it to the tab's
    /// new session.
    fn log_follow(&mut self, m: &Model, ctx: &egui::Context) {
        let Some(v) = &self.log_view else { return };
        let Some(i) = self.sel.filter(|&i| m.tabs.get(i).is_some_and(|t| t.id == v.tab)) else {
            return self.drop_log_view();
        };
        if m.tabs[i].session.as_deref() != Some(v.sid.as_str()) && m.info(&m.tabs[i].session).is_some() {
            self.open_log(m, i, ctx);
        }
    }

    /// Keeps the task view on its tab: another tab picked, its own gone, or its session changed (/clear) closes it.
    fn task_follow(&mut self, m: &Model) {
        let Some(v) = &self.task_view else { return };
        let here = self.sel.and_then(|i| m.tabs.get(i)).is_some_and(|t| t.id == v.tab && m.info(&t.session).is_some_and(|s| s.path == v.session));
        if !here {
            self.drop_task_view();
        }
    }
}

/// One frame's drawing (App::draw lends it the model and the view): it reads the model, keeps what is on screen in
/// the view, and records what the person did as Acts, applied after the frame. It holds the model shared, so the
/// compiler keeps it from changing tabs, sessions or settings (CLAUDE.md).
struct Draw<'a> {
    m: &'a Model,
    v: &'a mut View,
}

impl Draw<'_> {
    /// Clean up: the recent sessions with their size and age, picked with a quick filter or one by one, moved to the
    /// trash at once (then Undo, as for one); the trash, to restore a session from or to empty.
    fn cleanup_dialog(&mut self, ctx: &egui::Context, acts: &mut Vec<Act>) {
        let Some(mut c) = self.v.cleanup.take() else { return };
        let pal = self.m.pal;
        let now = jiff::Timestamp::now().as_second();
        let age = |s: &Info| s.last_ts.as_deref().and_then(|t| t.parse::<jiff::Timestamp>().ok()).map_or(0, |t| now - t.as_second());
        let open: HashSet<&str> = self.m.tabs.iter().filter_map(|t| t.session.as_deref()).collect();
        let mut list: Vec<Info> = self.m.sessions.iter().filter(|s| !open.contains(s.id.as_str())).cloned().collect();
        if c.by_size {
            list.sort_by_key(|s| std::cmp::Reverse(s.size));
        } else {
            list.sort_by(|a, b| a.last_ts.cmp(&b.last_ts));
        }
        let (mut delete, mut restore, mut empty, mut close) = (false, None, false, false);
        let muted = |t: String| egui::RichText::new(t).size(12.0).color(pal.fg_muted);
        let resp = egui::Modal::new(egui::Id::unique("cleanup")).show(ctx, |ui| {
            ui.set_width(640.0);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Clean up sessions").size(15.0).color(pal.fg_strong));
                ui.add_space(14.0);
                ui.selectable_value(&mut c.trash_tab, false, format!("Sessions · {}", list.len()));
                ui.selectable_value(&mut c.trash_tab, true, format!("Trash · {}", c.trash.len()));
            });
            ui.add_space(6.0);
            if !c.trash_tab {
                ui.horizontal_wrapped(|ui| {
                    ui.label(muted("Select".into()));
                    let day = 86_400;
                    let filters: [SessionFilter; 4] = [
                        ("Unused 30+ days", &|s| age(s) > 30 * day),
                        ("Unused 7+ days", &|s| age(s) > 7 * day),
                        ("0–1 request", &|s| s.prompts <= 1),
                        ("Over 50 MB", &|s| s.size > 50_000_000),
                    ];
                    for (label, f) in filters {
                        if ui.button(label).clicked() {
                            c.picked = list.iter().filter(|s| f(s) && !c.busy.contains_key(&s.id)).map(|s| s.id.clone()).collect();
                        }
                    }
                    if ui.button("None").clicked() {
                        c.picked.clear();
                    }
                    ui.add_space(10.0);
                    ui.label(muted("Sort".into()));
                    ui.selectable_value(&mut c.by_size, false, "Oldest first");
                    ui.selectable_value(&mut c.by_size, true, "Largest first");
                });
                ui.add_space(6.0);
                egui::ScrollArea::vertical().max_height(420.0).auto_shrink([false, true]).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for s in &list {
                        let busy = c.busy.get(&s.id).copied();
                        let on = c.picked.contains(&s.id);
                        let n = s.prompts;
                        let sub = format!("{} · {n} request{} · {}", cs::tilde(s.cwd.as_deref().unwrap_or("")), if n == 1 { "" } else { "s" }, cs::ago(&s.last_ts, now));
                        let right = busy.map_or_else(|| mb(s.size), |why| format!("in use: {why}"));
                        if pick_row(ui, &pal, busy.is_none().then_some(on), &cs::title(s), &sub, &right).clicked() && busy.is_none() {
                            if on {
                                c.picked.remove(&s.id);
                            } else {
                                c.picked.insert(s.id.clone());
                            }
                        }
                    }
                });
                ui.add_space(8.0);
                let picked: Vec<&Info> = list.iter().filter(|s| c.picked.contains(&s.id)).collect();
                ui.horizontal(|ui| {
                    let bytes = picked.iter().map(|s| s.size).sum();
                    ui.label(egui::RichText::new(format!("{} selected · {}", picked.len(), mb(bytes))).color(pal.fg));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let go = cta(ui, &pal, format!("Delete {}", picked.len())).min_size(vec2(84.0, 26.0));
                        delete = ui.add_enabled(!picked.is_empty(), go).on_hover_text(format!("To the trash: Undo, or restore them within {} days", cs::trash::KEEP_DAYS)).clicked();
                        close = ui.add(plain(&pal, "Close").min_size(vec2(72.0, 26.0))).clicked();
                    });
                });
            } else {
                ui.label(muted(format!("Deleted sessions stay here {} days, then go for good.", cs::trash::KEEP_DAYS)));
                ui.add_space(6.0);
                egui::ScrollArea::vertical().max_height(420.0).auto_shrink([false, true]).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    if c.trash.is_empty() {
                        ui.add_space(20.0);
                        ui.label(egui::RichText::new("The trash is empty.").color(pal.fg_dim));
                        ui.add_space(20.0);
                    }
                    for e in &c.trash {
                        let sub = format!("{} · deleted {} ago · {}", cs::tilde(&e.cwd), cs::ago_secs(now - e.deleted as i64), mb(e.size));
                        let r = pick_row(ui, &pal, None, &e.title, &sub, "");
                        let b = Rect::from_min_size(pos2(r.rect.right() - 84.0, r.rect.center().y - 13.0), vec2(76.0, 26.0));
                        if ui.put(b, plain(&pal, "Restore")).clicked() {
                            restore = Some(e.clone());
                        }
                    }
                });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let bytes: u64 = c.trash.iter().map(|e| e.size).sum();
                    if c.empty_ask {
                        ui.label(egui::RichText::new(format!("Delete {} sessions ({}) for good?", c.trash.len(), mb(bytes))).color(pal.fg_strong));
                    } else {
                        ui.label(egui::RichText::new(format!("{} sessions · {}", c.trash.len(), mb(bytes))).color(pal.fg));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let go = |ui: &egui::Ui, t: &str| cta(ui, &pal, t).min_size(vec2(84.0, 26.0));
                        if c.empty_ask {
                            empty = ui.add(go(ui, "Empty trash")).clicked();
                            if ui.add(plain(&pal, "Cancel").min_size(vec2(72.0, 26.0))).clicked() {
                                c.empty_ask = false;
                            }
                        } else {
                            if ui.add_enabled(!c.trash.is_empty(), go(ui, "Empty trash…")).clicked() {
                                c.empty_ask = true;
                            }
                            close = ui.add(plain(&pal, "Close").min_size(vec2(72.0, 26.0))).clicked();
                        }
                    });
                });
            }
        });
        close |= resp.should_close();
        if delete {
            acts.push(Act::Trash(list.iter().filter(|s| c.picked.contains(&s.id)).map(|s| s.id.clone()).collect()));
            // the dialog goes, so the Undo under it shows
            close = true;
        }
        if let Some(e) = restore {
            acts.push(Act::Restore(vec![e]));
        }
        if empty {
            acts.push(Act::EmptyTrash(c.trash.clone()));
            c.empty_ask = false;
        }
        if close {
            self.v.refocus_terminal();
        } else {
            self.v.cleanup = Some(c);
        }
    }

    /// "Quit?" and "Close this terminal?" while Claude is working: Enter confirms, Esc or Cancel keeps it running.
    /// What a confirmation decides goes into `acts`.
    fn confirm_dialogs(&mut self, ctx: &egui::Context, acts: &mut Vec<Act>) {
        let pal = self.m.pal;
        if self.v.quit_ask {
            let mut busy: Vec<String> = self.m.tabs.iter().filter_map(|t| Some(format!("•  “{}”: {}", self.m.tab_title(t), t.would_end()?))).collect();
            busy.extend(self.m.git_writes().map(|w| format!("•  Git: {w}")));
            let (body, hint) = match busy.len() {
                0 => ("Claude has finished in every tab.".to_string(), "Nothing will be interrupted."),
                _ => (
                    format!("Still going on:\n{}", busy.join("\n")),
                    "Quitting stops all of it: background jobs end with their tab. The sessions can be resumed later.",
                ),
            };
            match confirm(ctx, &pal, "quit", "Quit Claude Sessions?", &body, hint, "Quit", Enter::Confirms) {
                Some(true) => {
                    self.v.quit_ask = false;
                    acts.push(Act::QuitNow);
                }
                Some(false) => {
                    self.v.quit_ask = false;
                    self.v.refocus_terminal();
                }
                None => {}
            }
        } else if let Some(id) = self.v.close_ask {
            let Some(i) = self.m.tabs.iter().position(|t| t.id == id) else {
                self.v.close_ask = None;
                return;
            };
            let t = &self.m.tabs[i];
            let body = format!("“{}”: {}.", self.m.tab_title(t), t.would_end().unwrap_or_else(|| "nothing running".into()));
            let shells = t.shells.panes().iter().any(|p| p.job.is_some());
            let hint = if t.bg.is_empty() && !shells {
                "Closing stops Claude mid-turn; the session can be resumed later."
            } else if t.at_stake().is_none() {
                "Closing ends its shells and what runs in them. The session can be resumed later."
            } else {
                "Closing stops it all: background jobs end with the tab. The session can be resumed later."
            };
            match confirm(ctx, &pal, "close", "Close this terminal?", &body, hint, "Close", Enter::Confirms) {
                Some(true) => {
                    self.v.close_ask = None;
                    acts.push(Act::CloseNow(id));
                    self.v.refocus_terminal();
                }
                Some(false) => {
                    self.v.close_ask = None;
                    self.v.refocus_terminal();
                }
                None => {}
            }
        } else if let Some(ids) = self.v.shell_ask.take() {
            let panes: Vec<&Pane> = ids.iter().filter_map(|&id| Some(self.m.shell(id)?.1)).collect();
            if panes.is_empty() {
                return; // ended meanwhile
            }
            let body: Vec<String> = panes.iter().filter_map(|p| Some(format!("“{}” is running in {}.", p.job.as_deref()?, cs::tilde(&p.cwd)))).collect();
            let body = if body.is_empty() { "What ran in it has finished.".into() } else { body.join("\n") };
            let title = if panes.len() > 1 { format!("Close these {} shells?", panes.len()) } else { "Close this shell?".into() };
            match confirm(ctx, &pal, "shell", &title, &body, "Closing ends what runs in it too.", "Close", Enter::Confirms) {
                Some(yes) => {
                    if yes {
                        acts.push(Act::ShellCloseNow(ids));
                    }
                    self.v.refocus_terminal();
                }
                None => self.v.shell_ask = Some(ids),
            }
        } else if let Some((root, p)) = self.v.push_ask.take() {
            const SHOWN: usize = 12;
            let n = p.commits.len();
            let title = match n {
                0 => format!("Push “{}” to {}?", p.branch, p.remote),
                _ => format!("Push {n}{} commit{} to {}/{}?", if n == git::PUSHED { "+" } else { "" }, if n == 1 { "" } else { "s" }, p.remote, p.to),
            };
            let mut body: Vec<String> = p.commits.iter().take(SHOWN).map(|c| format!("•  {}", short(c))).collect();
            if n > SHOWN {
                body.push(format!("…and {} more", n - SHOWN));
            }
            if n == 0 {
                body.push("Its commits are all there already.".into());
            }
            let hint = match (&p.follows, p.new) {
                (Some(f), _) => format!("“{}” follows {f}; it isn't pushed there but to a branch of its own, {}/{}, which it follows from now on.", p.branch, p.remote, p.to),
                (None, true) => format!("“{}” follows {}/{} from now on.", p.branch, p.remote, p.to),
                (None, false) => format!("From {}.", cs::tilde(&root)),
            };
            match confirm(ctx, &pal, "push", &title, &body.join("\n"), &hint, "Push", Enter::Nothing) {
                Some(yes) => {
                    if yes {
                        acts.push(Act::PushNow(root, p));
                    }
                    self.v.refocus_terminal();
                }
                None => self.v.push_ask = Some((root, p)),
            }
        } else if let Some(DeleteAsk { id, tab }) = self.v.delete_ask.take() {
            let tab_i = tab.and_then(|t| self.m.tabs.iter().position(|x| x.id == t));
            // gone meanwhile (deleted, or its tab closed)
            let Some(s) = self.m.sessions.iter().find(|s| s.id == id).cloned().filter(|_| tab.is_none() || tab_i.is_some()) else { return };
            let title = cs::title(&s);
            let now = jiff::Timestamp::now().as_second();
            let n = s.prompts;
            let body = format!(
                "“{title}”\n{} · {n} request{} · {} · {}",
                cs::tilde(s.cwd.as_deref().unwrap_or("")),
                if n == 1 { "" } else { "s" },
                mb(s.size),
                cs::ago(&s.last_ts, now)
            );
            let hint = format!(
                "{}It goes to the trash: Undo right after, or restore it from Clean up… → Trash for {} days.",
                if tab.is_some() { "The terminal closes first, which stops Claude. " } else { "" },
                cs::trash::KEEP_DAYS
            );
            let (q, action) = if tab.is_some() { ("Close and delete this session?", "Close and delete") } else { ("Delete this session?", "Delete") };
            match confirm(ctx, &pal, "delete", q, &body, &hint, action, Enter::Cancels) {
                Some(true) => {
                    acts.push(Act::DeleteNow(id, tab));
                    self.v.refocus_terminal();
                }
                Some(false) => self.v.refocus_terminal(),
                None => self.v.delete_ask = Some(DeleteAsk { id, tab }),
            }
        } else if let Some(k) = self.v.kill_ask.take() {
            let name = &k.p.name;
            let title = if k.force { format!("Force kill “{name}”?") } else { format!("Kill “{name}”?") };
            let mut body = format!("pid {}", k.p.pid);
            if !k.p.args.is_empty() {
                let args: String = k.p.args.chars().take(160).collect();
                body += &format!(" · {args}{}", if args.len() < k.p.args.len() { "…" } else { "" });
            }
            if let Some(w) = self.m.whose(&k.p).filter(|w| !w.note.is_empty()) {
                body += &format!("\n{}", w.note);
            }
            let hint = if k.force {
                "It didn't quit when asked. Force kill (SIGKILL) ends it at once: it can't save or clean up."
            } else {
                "Asks it to quit (SIGTERM). If it's still running 3 s later, you can force kill it."
            };
            match confirm(ctx, &pal, "kill", &title, &body, hint, if k.force { "Force kill" } else { "Kill" }, Enter::Confirms) {
                Some(true) => {
                    acts.push(Act::Kill(k.p.clone(), k.force));
                    self.v.refocus_terminal();
                }
                Some(false) => self.v.refocus_terminal(),
                None => self.v.kill_ask = Some(k),
            }
        } else if let Some((id, account)) = self.v.reopen_ask.take() {
            let Some(t) = self.m.tabs.iter().find(|t| t.id == id) else { return };
            let to = tokens::label_of(&account, &self.m.tokens);
            let body = format!("“{}”: {}.", self.m.tab_title(t), t.at_stake().unwrap_or_else(|| "nothing running".into()));
            let hint = format!("Reopening on {to} ends Claude here, background jobs included, and resumes the session. The terminal keeps its place.");
            match confirm(ctx, &pal, "reopen", &format!("Reopen this terminal on {to}?"), &body, &hint, "Reopen", Enter::Confirms) {
                Some(true) => {
                    acts.push(Act::ReopenNow(id, account));
                    self.v.refocus_terminal();
                }
                Some(false) => self.v.refocus_terminal(),
                None => self.v.reopen_ask = Some((id, account)),
            }
        }
    }

    /// The Create Patch dialog: where the file goes, or the clipboard. It stays until the patch is made.
    fn patch_dialog(&mut self, ctx: &egui::Context, acts: &mut Vec<Act>) {
        let Some(mut d) = self.v.patch_dlg.take() else { return };
        let (pal, busy) = (self.m.pal, self.m.git_busy.is_some());
        let (mut make, mut cancel) = (None, false);
        let ready = !busy && !d.path.trim().is_empty();
        let resp = egui::Modal::new(egui::Id::unique("patch")).show(ctx, |ui| {
            ui.set_width(520.0);
            ui.label(egui::RichText::new(format!("Create patch file of {}", gitui::what(&d.of))).size(15.0).color(pal.fg_strong));
            ui.add_space(4.0);
            let about = match &d.of {
                git::PatchOf::Commits(_) => "With authors and messages: `git am` makes the same commits elsewhere, `git apply` or an IDE takes the changes alone.",
                git::PatchOf::Local(_) => "The ticked files as they are on disk, against the last commit; for `git apply` or an IDE.",
            };
            ui.label(egui::RichText::new(about).size(12.0).color(pal.fg_muted));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let wide = ui.available_width() - 96.0;
                let t = ui.add(egui::TextEdit::singleline(&mut d.path).id(egui::Id::unique("patch path")).hint_text("File").desired_width(wide));
                if t.changed() {
                    d.why.clear();
                }
                // Enter in the field makes it
                if t.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) && ready {
                    make = Some(Some(d.path.clone()));
                } else if !t.has_focus() && ui.memory(|m| m.focused().is_none()) {
                    t.request_focus();
                }
                if ui.add_enabled(d.browse.is_none(), plain(&pal, "Browse…").min_size(vec2(80.0, 26.0))).on_hover_text("Another folder").clicked() {
                    let at = PathBuf::from(cs::folders::expand(&d.path, &cs::home()));
                    let start = at.parent().filter(|p| p.is_dir()).map(Path::to_path_buf).unwrap_or_else(|| cs::home().to_path_buf());
                    d.browse = Some(pick_folder("Folder for the patch file", start.to_string_lossy().into_owned(), ctx.clone()));
                }
            });
            if !d.why.is_empty() {
                ui.label(egui::RichText::new(&d.why).size(12.0).color(pal.danger));
            }
            ui.add_space(10.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let go = cta(ui, &pal, "Create").min_size(vec2(72.0, 26.0));
                if ui.add_enabled(ready, go).clicked() {
                    make = Some(Some(d.path.clone()));
                }
                if ui.add_enabled(!busy, plain(&pal, "Copy to clipboard").min_size(vec2(72.0, 26.0))).clicked() {
                    make = Some(None);
                }
                cancel = ui.add(plain(&pal, "Cancel").min_size(vec2(72.0, 26.0))).clicked();
                if busy {
                    ui.add(egui::Spinner::new().size(13.0).color(pal.accent));
                }
            });
        });
        if let Some(rx) = &d.browse {
            match rx.try_recv() {
                Ok(Picked::Folder(p)) => {
                    let name = Path::new(&d.path).file_name().map_or("changes.patch".into(), |n| n.to_string_lossy().into_owned());
                    d.path = cs::tilde(&Path::new(&p).join(name).to_string_lossy());
                    d.why.clear();
                    d.browse = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Ok(Picked::Unavailable) => {
                    d.browse = None;
                    d.why = "No folder picker here: write the path".into();
                }
                _ => d.browse = None,
            }
        }
        if let Some(to) = make {
            acts.push(Act::PatchMake(d.root.clone(), d.of.clone(), to));
        } else if cancel || resp.should_close() {
            self.v.refocus_terminal();
            return;
        }
        self.v.patch_dlg = Some(d);
    }

    /// The Add token dialog: a name and the token (masked). Add hands both to `add_token` (an Act); the dialog
    /// clears its own copy, and the text field's state (egui keeps typed text and its undo history under the widget's id)
    /// is removed when the dialog closes.
    fn add_dialog(&mut self, ctx: &egui::Context, acts: &mut Vec<Act>) {
        let Some(mut d) = self.v.add_dlg.take() else { return };
        let pal = self.m.pal;
        let name = d.name.trim().to_string();
        let name_ok = tokens::valid_name(&name);
        let replaces = self.m.tokens.get(&name).is_some();
        let ready = name_ok && !d.token.trim().is_empty();
        let (mut add, mut cancel) = (false, false);
        let resp = egui::Modal::new(egui::Id::unique("add-token")).show(ctx, |ui| {
            ui.set_width(420.0);
            ui.label(egui::RichText::new("Add token").size(15.0).color(pal.fg_strong));
            ui.add_space(4.0);
            ui.label(egui::RichText::new("From `claude setup-token`. Tried with one claude call, then saved where claude-switch keeps its tokens.").size(12.0).color(pal.fg_muted));
            ui.add_space(8.0);
            let n = ui.add(egui::TextEdit::singleline(&mut d.name).hint_text("Name (work, personal…)").desired_width(f32::INFINITY));
            if d.name.is_empty() && d.token.is_empty() && ui.memory(|m| m.focused().is_none()) {
                n.request_focus();
            }
            let hint = if name.is_empty() {
                String::new()
            } else if !name_ok {
                "Letters, digits, . _ - ; up to 32, starting with a letter or digit".to_string()
            } else if replaces {
                format!("“{name}” exists: its token is replaced")
            } else {
                String::new()
            };
            ui.label(egui::RichText::new(hint).size(12.0).color(if name_ok { pal.wait } else { pal.danger }));
            let t = ui.add(egui::TextEdit::singleline(&mut d.token).id(token_field()).password(true).hint_text("Token (sk-ant-oat…)").desired_width(f32::INFINITY));
            if t.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) && ready {
                add = true;
            }
            ui.add_space(10.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let go = cta(ui, &pal, "Add").min_size(vec2(72.0, 26.0));
                add |= ui.add_enabled(ready, go).clicked();
                cancel = ui.add(plain(&pal, "Cancel").min_size(vec2(72.0, 26.0))).clicked();
            });
        });
        if add {
            acts.push(Act::AddToken(name, std::mem::take(&mut d.token)));
        } else if !cancel && !resp.should_close() {
            self.v.add_dlg = Some(d);
            return;
        }
        // closed: nothing typed stays, nor in the field's own state
        d.token.clear();
        ctx.data_mut(|data| data.remove::<egui::text_edit::TextEditState>(token_field()));
        self.v.refocus_terminal();
    }

    /// The "Token" submenu of an open tab's menu: the whole machine's, the /login account and each saved token, the
    /// tab's checked; picking another reopens the tab on it. A Machine tab started before the machine changed
    /// gets "Reopen with …".
    fn token_menu(&self, ui: &mut egui::Ui, i: usize, acts: &mut Vec<Act>) {
        let t = &self.m.tabs[i];
        if t.session.is_none() {
            ui.add_enabled(false, egui::Button::new("Token")).on_disabled_hover_text("No session yet: the tab can be reopened on another token once Claude has started it");
            return;
        }
        let machine = self.m.tokens.label();
        let stale = t.stale(&self.m.tokens.machine_key());
        let items = |ui: &mut egui::Ui, acts: &mut Vec<Act>| {
            let mut rows = vec![(Account::Machine, format!("Whole machine ({machine})")), (Account::Login, self.m.tokens.login_entry())];
            rows.extend(self.m.tokens.list.iter().map(|k| (Account::Token(k.name.clone()), format!("{} …{}", k.name, k.last6))));
            let mut in_use = None;
            for (a, text) in rows {
                let on = t.account == a;
                let r = ui.radio(on, text);
                if on {
                    in_use = Some(r.rect);
                }
                if r.clicked() && !on {
                    acts.push(Act::Reopen(i, a));
                }
            }
            if stale {
                ui.separator();
                if ui.button(egui::RichText::new(format!("Reopen with {machine}")).color(self.m.pal.wait)).clicked() {
                    acts.push(Act::Reopen(i, Account::Machine));
                }
            }
            mark_in_use(ui, in_use, self.m.pal.accent);
        };
        if self.v.demo_ui.as_deref() == Some("submenu") {
            // a screenshot can't hover: the submenu's items in the menu itself
            ui.label(egui::RichText::new(format!("Token · {}", self.tab_token(t))).size(11.5).color(self.m.pal.header));
            items(ui, acts);
        } else {
            ui.menu_button(format!("Token · {}", self.tab_token(t)), |ui| items(ui, acts));
        }
    }

    /// What a tab runs on, for its menu and details: "login", "name …last6", "name (machine)".
    fn tab_token(&self, t: &Tab) -> String {
        let named = |n: &str| self.m.tokens.get(n).map_or_else(|| n.to_string(), |k| format!("{n} …{}", k.last6));
        match &t.account {
            Account::Login => tokens::label_of(&Account::Login, &self.m.tokens),
            Account::Token(n) => named(n),
            Account::Machine => format!("{} (machine)", t.started_with.clone().unwrap_or_else(|| self.m.tokens.label())),
        }
    }

    fn connectors(&self, ui: &egui::Ui, top: f32, mids: &[(f32, Color32)]) {
        let Some(&(last, _)) = mids.last() else { return };
        let x = ui.max_rect().left() + LINE_X;
        let p = ui.painter();
        p.line_segment([pos2(x, top), pos2(x, last)], Stroke::new(1.5, self.m.pal.guide));
        // the branch leading to the selected tab, in the accent
        if let Some(&(y, _)) = mids.iter().find(|(_, c)| *c == self.m.pal.accent) {
            p.line_segment([pos2(x, top), pos2(x, y)], Stroke::new(2.0, self.m.pal.accent));
        }
        for (y, col) in mids {
            let w = if *col == self.m.pal.guide { 1.5 } else { 2.0 };
            p.line_segment([pos2(x, *y), pos2(ui.max_rect().left() + ROW_X - 3.0, *y)], Stroke::new(w, *col));
            if *col != self.m.pal.guide {
                p.circle_filled(pos2(x, *y), 2.5, *col);
            }
        }
    }

    /// The selected tab's details, under its row in the same card (`bg` = the row's box; the caller paints the
    /// card from its top to the returned bottom): a hairline, then model, context bar and buttons.
    fn details(&self, ui: &mut egui::Ui, i: usize, bg: Rect, acts: &mut Vec<Act>) -> f32 {
        let pal = self.m.pal;
        let t = &self.m.tabs[i];
        let (pid, cwd) = (t.term.pid, t.cwd.as_str());
        let info = self.m.info(&t.session);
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
                            ui.add(small(format!("{model} · {} request{} · {:.1} MB", s.prompts, if s.prompts == 1 { "" } else { "s" }, s.size as f64 / 1e6), pal.fg_muted));
                            // context bar; id, pid and the hint live in its tooltip
                            let (bar, bar_resp) = ui.allocate_exact_size(vec2(ui.available_width(), 16.0), Sense::hover());
                            let window = if s.window == 0 { cs::FULL_CONTEXT } else { s.window };
                            let col = pal.ctx_color(s.ctx, window);
                            let track = Rect::from_min_size(pos2(bar.left(), bar.center().y - 3.0), vec2(bar.width() - 74.0, 6.0));
                            ui.painter().rect_filled(track, 3.0, pal.border);
                            let frac = (s.ctx as f32 / window as f32).clamp(0.0, 1.0);
                            ui.painter().rect_filled(Rect::from_min_size(track.min, vec2(track.width() * frac, 6.0)), 3.0, col);
                            ui.painter().text(pos2(bar.right(), bar.center().y), Align2::RIGHT_CENTER, format!("{}k / {}", (s.ctx + 500) / 1000, cs::tokens_short(window)), FontId::proportional(12.0), col);
                            let now = jiff::Timestamp::now().as_second();
                            let mut tip = format!(
                                "Last turn's context: {}k tokens\nAuto-compact window: {} (Claude Code settings)\nSession {} · pid {pid}\nStarted {} · active {} ago",
                                (s.ctx + 500) / 1000,
                                cs::tokens_short(window),
                                s.id,
                                cs::local(&s.first_ts),
                                cs::ago(&s.last_ts, now)
                            );
                            if cs::ctx_level(s.ctx, window) == 2 {
                                tip.push_str("\nEvery turn resends the whole context: /compact or a new session costs less");
                            }
                            bar_resp.on_hover_text(tip);
                        } else {
                            ui.add(small(format!("new session · {}", cs::tilde(cwd)), pal.fg_muted));
                        }
                        let t = &self.m.tabs[i];
                        if !t.bg.is_empty() {
                            let what: Vec<&str> = t.bg.iter().map(|b| b.what.as_str()).collect();
                            ui.add(small(format!("Background: {}", what.join(" · ")), pal.bg_work));
                        } else if t.crons > 0 {
                            ui.add(small(format!("{} scheduled wakeup{}", t.crons, if t.crons == 1 { "" } else { "s" }), pal.bg_work));
                        }
                        let machine = self.m.tokens.label();
                        let machine_key = self.m.tokens.machine_key();
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.add(small(format!("Token · {}", self.tab_token(t)), pal.fg_muted));
                            if t.stale(&machine_key) {
                                ui.label(egui::RichText::new("old token").size(11.5).color(pal.wait))
                                    .on_hover_text(format!("The whole machine is on {machine} now; this tab started on {}. Right-click → Token → Reopen with {machine}.", t.started_with.as_deref().unwrap_or("?")));
                            }
                        });
                        ui.add_space(2.0);
                        // wraps instead of clipping when the tree is narrow
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = vec2(5.0, 5.0);
                            ui.spacing_mut().button_padding = vec2(6.0, 3.0);
                            let b = |t: &str| egui::Button::new(egui::RichText::new(t).size(11.5)).min_size(vec2(0.0, 24.0));
                            if ui.add(b("/compact")).on_hover_text("Send /compact to Claude in this tab").clicked() {
                                acts.push(Act::Compact(i));
                            }
                            let log_tip = "This session's requests and Claude's replies, in place of the terminal, following the session (read from its file: no tokens)";
                            let log = ui.add_enabled(info.is_some(), b("Log")).on_hover_text(log_tip).on_disabled_hover_text("No session file yet: Claude writes it with the first prompt");
                            if log.clicked() {
                                acts.push(Act::Log(i));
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
                            let del = ui
                                .add_enabled(info.is_some(), b("Delete").fill(alpha(pal.danger, 0.12)))
                                .on_hover_text("Close this terminal and delete its session (to the trash: Undo, or restore it within a week)")
                                .on_disabled_hover_text("No session file yet: nothing to delete");
                            if del.clicked() {
                                acts.push(Act::CloseDelete(i));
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

    /// The hairline between two sections (MACHINE, OPEN, RECENT), across the tree's full width, with the same
    /// room above and below it: the sections stay evenly apart, folded or not.
    fn divider(&self, ui: &mut egui::Ui) {
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), DIVIDER_H), Sense::hover());
        let ppp = ui.pixels_per_point();
        // on a pixel row's center, so the 1 px line stays sharp
        let y = ((r.center().y * ppp).floor() + 0.5) / ppp;
        ui.painter().hline(r.x_range(), y, Stroke::new(1.0 / ppp, self.m.pal.border_input));
    }

    fn icon_picker(&mut self, ctx: &egui::Context, acts: &mut Vec<Act>) {
        let Some(mut pick) = self.v.icon_pick.take() else { return };
        let pal = self.m.pal;
        let mut done = false;
        let mut chosen: Option<Option<String>> = None;
        let q = cs::fold(pick.query.trim());
        // what the session's clues point to, strongest first (the first is Automatic), its own pin left out
        let mut cands = self.m.icons.candidates("\u{0}none", &pick.cwd, &pick.title);
        let auto = cands.first().cloned();
        let pinned = self.m.icons.pinned(&pick.key).map(String::from);
        if let Some(p) = &pinned {
            cands.retain(|c| c.icon != *p);
            cands.insert(0, crate::icons::Candidate { icon: p.clone(), why: "pinned to this session".into(), strength: 100 });
        }
        // Suggested: the clues' icons, then the rules' ones (nothing typed), else a name search over every icon
        let (for_session, more): (Vec<(String, String)>, Vec<String>) = if q.is_empty() {
            let mut v = self.m.icons.rules.names();
            for extra in ["utilities-terminal", "konsole", "kate", "brave-browser", "slack", "figma", "android-sdk", "google-play", "telegram", "security-high", "preferences-system", "applications-games"] {
                if !v.iter().any(|n| n == extra) {
                    v.push(extra.into());
                }
            }
            v.retain(|n| !cands.iter().any(|c| c.icon == *n));
            (cands.iter().map(|c| (c.icon.clone(), c.why.clone())).collect(), v)
        } else {
            (vec![], self.m.icons.all_names().iter().filter(|n| cs::fold(n).contains(&q)).take(160).cloned().collect())
        };
        let uri_of = |n: &str| self.m.icons.uri(n);
        let for_session: Vec<(String, String, String)> = for_session.into_iter().filter_map(|(n, why)| uri_of(&n).map(|u| (n, why, u))).collect();
        let more: Vec<(String, String)> = more.into_iter().filter_map(|n| uri_of(&n).map(|u| (n, u))).collect();
        let catalog = if pick.all_tab { self.v.icon_catalog.get(self.m.icons.themes(), ctx) } else { None };
        let resp = egui::Modal::new(egui::Id::unique("icon-picker")).show(ctx, |ui| {
            ui.set_width(640.0);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Change icon").size(15.0).color(pal.fg_strong));
                ui.add_space(14.0);
                ui.selectable_value(&mut pick.all_tab, false, "Suggested");
                ui.selectable_value(&mut pick.all_tab, true, "All icons");
            });
            ui.label(egui::RichText::new(&pick.title).size(12.0).color(pal.fg_muted));
            ui.add_space(6.0);
            let hint = if pick.all_tab { "Filter every icon by name: phone, git, music, android…" } else { "Search Papirus icons by name: phone, git, music, android…" };
            let te = ui.add(egui::TextEdit::singleline(&mut pick.query).hint_text(hint).desired_width(f32::INFINITY));
            if ui.input(|i| i.key_pressed(Key::Escape)) {
                done = true;
            }
            // only when it hasn't the focus: request_focus every frame interrupts the IME
            if !te.has_focus() {
                te.request_focus();
            }
            ui.add_space(4.0);
            let icon_button = |ui: &mut egui::Ui, name: &str, uri: &str, tip: &str| {
                let img = egui::Image::new(uri.to_string()).fit_to_exact_size(vec2(36.0, 36.0));
                let selected = pinned.as_deref() == Some(name);
                ui.add(egui::Button::image(img).min_size(vec2(48.0, 48.0)).selected(selected)).on_hover_text(tip).clicked()
            };
            if pick.all_tab {
                match &catalog {
                    Some(all) => {
                        let tab = pick.all.get_or_insert_with(|| crate::icon_grid::AllTab::new(ui.ctx()));
                        let mark = pinned.clone().or_else(|| auto.as_ref().map(|c| c.icon.clone()));
                        if let Some(n) = tab.ui(ui, &pal, all, &q, mark.as_deref()) {
                            chosen = Some(Some(n));
                        }
                    }
                    None => {
                        ui.add_space(30.0);
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(egui::RichText::new("Reading the installed icons…").color(pal.fg_dim));
                        });
                        ui.add_space(30.0);
                    }
                }
            } else {
                egui::ScrollArea::vertical().max_height(380.0).show(ui, |ui| {
                    let heading = |ui: &mut egui::Ui, t: &str| {
                        ui.label(egui::RichText::new(t).size(11.5).color(pal.fg_dim));
                    };
                    if !for_session.is_empty() {
                        heading(ui, "For this session (hover for why)");
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                            for (name, why, uri) in &for_session {
                                if icon_button(ui, name, uri, &format!("{name}\n{why}")) {
                                    chosen = Some(Some(name.clone()));
                                }
                            }
                        });
                        ui.add_space(6.0);
                        heading(ui, "From the rules");
                    }
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                        for (name, uri) in &more {
                            if icon_button(ui, name, uri, name) {
                                chosen = Some(Some(name.clone()));
                            }
                        }
                    });
                    if more.is_empty() && for_session.is_empty() {
                        ui.label(egui::RichText::new("No matching icons").color(pal.fg_dim));
                    }
                    if !q.is_empty() && more.len() >= 160 {
                        ui.label(egui::RichText::new("The first 160: All icons has every match").size(11.5).color(pal.fg_dim));
                    }
                });
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let label = match &auto {
                    Some(c) => format!("Automatic ({})", c.icon),
                    None => "Automatic".into(),
                };
                let tip = auto.as_ref().map_or_else(String::new, |c| format!("{}\nDrop the custom icon, back to the icons.toml rules", c.why));
                if ui.add_enabled(pinned.is_some(), plain(&pal, label)).on_hover_text(tip).on_disabled_hover_text(auto.as_ref().map_or("", |c| c.why.as_str())).clicked() {
                    chosen = Some(None);
                }
                if ui.add(plain(&pal, "Edit icons.toml rules")).clicked() {
                    acts.push(Act::EditIconRules);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(plain(&pal, "Close")).clicked() {
                        done = true;
                    }
                    if let (true, Some(tab)) = (pick.all_tab, &pick.all) {
                        ui.label(egui::RichText::new(format!("{} drawn", tab.loaded())).size(11.0).color(pal.fg_dim)).on_hover_text("Pictures in memory: only the icons scrolled past are drawn");
                    }
                });
            });
        });
        if resp.should_close() {
            done = true;
        }
        if let Some(c) = chosen {
            acts.push(Act::Pin(pick.key.clone(), pick.cwd.clone(), c));
            done = true;
        }
        if !done {
            self.v.icon_pick = Some(pick);
        }
    }

    /// MACHINE: the computer's CPU, memory, swap and GPU load and temperatures; folded, a one-line summary
    fn machine(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
        let pal = self.m.pal;
        let st = self.m.mon.latest();
        let folded = self.v.ui.machine_folded;
        let badge = st.as_ref().filter(|_| folded).map(|s| {
            let mem = share(s.mem_used, s.mem_total);
            let worst = s.cpu.max(mem).max(s.gpu.unwrap_or(0.0));
            // in color only near a limit: the yellow of "waiting" stays the tabs'
            (format!("CPU {:.0}% · RAM {:.0}%", s.cpu, mem), if worst < 85.0 { pal.fg_muted } else { pal.danger })
        });
        let (_, click, _) = self.section(ui, "MACHINE", badge, folded, None);
        if click {
            self.v.ui.machine_folded = !folded;
            self.v.save_ui();
        }
        if folded {
            return;
        }
        let Some(s) = st else {
            // the meters' height already, so OPEN doesn't move when they come
            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 4.0 * 21.0), Sense::hover());
            ui.painter().text(pos2(r.left() + LINE_X + 12.0, r.top() + 10.5), Align2::LEFT_CENTER, "Reading…", FontId::proportional(11.5), pal.fg_dim);
            ui.add_space(8.0);
            return;
        };
        let temp = |t: Option<f32>| t.map(|t| (format!("{t:.0}°C"), temp_color(&pal, t)));
        let temp_line = |t: Option<f32>| t.map(|t| format!("\nTemperature {t:.0}°C")).unwrap_or_default();
        let gb = crate::sysmon::gb;
        let list = |on: bool, what: &str| if on { "\nClick to hide the process list".to_string() } else { format!("\nClick for the processes using the most {what}") };
        let cpu_tip = format!("{}\n{} cores · load {:.0}%{}{}", s.cpu_name, s.cores, s.cpu, temp_line(s.cpu_temp), list(self.v.procs == Some(Sort::Cpu), "CPU"));
        if self.meter(ui, "CPU", Some(s.cpu), temp(s.cpu_temp), &cpu_tip, Some(self.v.procs == Some(Sort::Cpu))).clicked() {
            self.v.toggle_procs(Sort::Cpu);
        }
        let mem = share(s.mem_used, s.mem_total);
        let used = (crate::sysmon::used_of(s.mem_used, s.mem_total), pal.fg_muted);
        let mem_tip = format!("Memory: {} GB of {} GB in use ({mem:.0}%){}", gb(s.mem_used), gb(s.mem_total), list(self.v.procs == Some(Sort::Mem), "memory"));
        if self.meter(ui, "RAM", Some(mem), Some(used), &mem_tip, Some(self.v.procs == Some(Sort::Mem))).clicked() {
            self.v.toggle_procs(Sort::Mem);
        }
        if s.swap_total > 0 {
            let sw = share(s.swap_used, s.swap_total);
            let used = (crate::sysmon::used_of(s.swap_used, s.swap_total), pal.fg_muted);
            self.meter(ui, "SWAP", Some(sw), Some(used), &format!("Swap: {} GB of {} GB in use", gb(s.swap_used), gb(s.swap_total)), None);
        }
        if s.gpu.is_some() || s.gpu_name.is_some() {
            let vram = s.vram.map(|(u, t)| (crate::sysmon::used_of(u, t), pal.fg_muted));
            let mut tip = s.gpu_name.clone().unwrap_or_else(|| "GPU".into());
            tip += &s.gpu.map(|g| format!("\nLoad {g:.0}%")).unwrap_or_else(|| "\nLoad: not reported".into());
            if let Some((u, t)) = s.vram {
                tip += &format!("\nVideo memory {} GB of {} GB", gb(u), gb(t));
            }
            tip += &temp_line(s.gpu_temp);
            self.meter(ui, "GPU", s.gpu, temp(s.gpu_temp).or(vram), &tip, None);
        }
        match self.v.procs {
            Some(sort) => self.processes(ui, &s, sort, acts),
            None => self.v.proc_view.clear(),
        }
        ui.add_space(8.0);
    }

    /// One MACHINE row: name, a bar, the percentage and an extra (temperature or used/total). list: the row opens
    /// a process list (Some(open)), clickable then.
    fn meter(&self, ui: &mut egui::Ui, name: &str, value: Option<f32>, extra: Option<(String, Color32)>, tip: &str, list: Option<bool>) -> egui::Response {
        let pal = self.m.pal;
        let sense = if list.is_some() { Sense::click() } else { Sense::hover() };
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 21.0), sense);
        let p = ui.painter();
        if list == Some(true) || list.is_some() && resp.hovered() {
            p.rect_filled(rect.shrink2(vec2(6.0, 0.5)), 6.0, Color32::from_white_alpha(if list == Some(true) { 12 } else { 8 }));
        }
        let (y, right) = (rect.center().y, rect.right() - 16.0);
        let font = FontId::proportional(11.5);
        p.text(pos2(rect.left() + LINE_X + 12.0, y), Align2::LEFT_CENTER, name, FontId::proportional(11.0), pal.fg_muted);
        if let Some((t, col)) = extra {
            p.text(pos2(right, y), Align2::RIGHT_CENTER, t, font.clone(), col);
        }
        let pct_right = right - 66.0;
        let pct = value.map(|v| format!("{v:.0}%")).unwrap_or_else(|| "–".into());
        p.text(pos2(pct_right, y), Align2::RIGHT_CENTER, pct, font, pal.fg);
        let (x0, x1) = (rect.left() + LINE_X + 54.0, pct_right - 40.0);
        if x1 - x0 >= 24.0 {
            // thin and quiet: the numbers say it, the bar only hints
            let track = Rect::from_min_max(pos2(x0, y - 1.5), pos2(x1, y + 1.5));
            p.rect_filled(track, 1.5, Color32::from_white_alpha(9));
            if let Some(v) = value.filter(|v| *v > 0.0) {
                let w = (track.width() * v.min(100.0) / 100.0).max(2.0);
                p.rect_filled(Rect::from_min_size(track.min, vec2(w, track.height())), 1.5, alpha(load_color(&pal, v), 0.55));
            }
        }
        let resp = resp.on_hover_text(tip);
        if list.is_some() { resp.on_hover_cursor(egui::CursorIcon::PointingHand) } else { resp }
    }

    /// New session: a folder field with suggestions under it. A path completes from the disk
    /// (`~/Pro` → `~/Projects`), a word matches recent folders and the folders in home. Tab or a click
    /// on a disk folder goes inside it, ↑↓ pick a row, Enter opens the picked row or the typed folder.
    fn new_dialog(&mut self, ctx: &egui::Context, acts: &mut Vec<Act>) {
        let Some(dlg) = self.v.new_dlg.as_mut() else { return };
        let mut close = false;
        let mut pick: Option<String> = None;
        let field = egui::Id::unique("new-session-folder");
        let resp = egui::Modal::new(egui::Id::unique("new-session")).show(ctx, |ui| {
            ui.set_width(460.0);
            ui.label(egui::RichText::new("New Claude session").size(15.0).color(self.m.pal.fg_strong));
            ui.add_space(4.0);
            // keys for the list, taken before the field sees them
            let none = egui::Modifiers::NONE;
            let (down, up, tab, enter) = ui.input_mut(|i| {
                (i.consume_key(none, Key::ArrowDown), i.consume_key(none, Key::ArrowUp), i.consume_key(none, Key::Tab), i.consume_key(none, Key::Enter))
            });
            let n = dlg.shown.len();
            if down && n > 0 {
                dlg.sel = Some(dlg.sel.map_or(0, |i| (i + 1).min(n - 1)));
            }
            if up {
                dlg.sel = dlg.sel.and_then(|i| i.checked_sub(1));
            }
            if tab && let Some(s) = dlg.sel.or((n > 0).then_some(0)).and_then(|i| dlg.shown.get(i)) {
                dlg.path = format!("{}/", s.path);
                dlg.cursor_end = true;
            }
            if enter {
                pick = match dlg.sel.and_then(|i| dlg.shown.get(i)) {
                    Some(s) => Some(s.path.clone()),
                    None => Some(dlg.path.trim().to_string()).filter(|p| !p.is_empty()),
                };
            }
            if std::mem::take(&mut dlg.cursor_end) {
                let mut st = egui::text_edit::TextEditState::load(ctx, field).unwrap_or_default();
                let end = egui::text::CCursor::new(dlg.path.chars().count());
                st.cursor.set_char_range(Some(egui::text::CCursorRange::one(end)));
                st.store(ctx, field);
            }
            // The field keeps the focus the whole time, as egui's CompletionPopup does it. ↑↓ and Tab are its
            // own (egui otherwise moves the focus to the next widget with them: to a row, and back next frame),
            // and a press on a row doesn't take the focus away. Either made the field blink.
            let surrender = ctx.options(|o| o.input_options.surrender_focus_on);
            ctx.options_mut(|o| o.input_options.surrender_focus_on = egui::SurrenderFocusOn::Never);
            let te = ui.add(
                egui::TextEdit::singleline(&mut dlg.path)
                    .id(field)
                    .event_filter(egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, tab: true, escape: false })
                    .hint_text("Folder: ~/Pro… then Tab, or a word from a recent folder")
                    .desired_width(f32::INFINITY),
            );
            ctx.options_mut(|o| o.input_options.surrender_focus_on = surrender);
            // only when it hasn't the focus: request_focus resets the field's key filter and interrupts the IME
            if !te.has_focus() {
                te.request_focus();
            }
            if dlg.shown_for.as_deref() != Some(dlg.path.as_str()) {
                dlg.shown = cs::folders::suggestions(&dlg.path, &dlg.dirs, &cs::home());
                dlg.shown_for = Some(dlg.path.clone());
                dlg.sel = None;
            }
            ui.add_space(6.0);
            let header = if dlg.path.trim().is_empty() { "RECENT FOLDERS" } else { "FOLDERS" };
            ui.label(egui::RichText::new(header).size(11.0).color(self.m.pal.header));
            let mut inside: Option<String> = None;
            // one height whatever the rows: the dialog is centered, so a list growing or shrinking as you type
            // moved the field up and down
            egui::ScrollArea::vertical().min_scrolled_height(280.0).max_height(280.0).auto_shrink([false, false]).show(ui, |ui| {
                if dlg.shown.is_empty() {
                    ui.label(egui::RichText::new("No folder matches. Type a path (~/…, /…), or Browse… to pick one.").color(self.m.pal.header));
                }
                for (i, s) in dlg.shown.iter().enumerate() {
                    let selected = dlg.sel == Some(i);
                    // a disk folder ends in "/": a click goes inside; a recent folder opens
                    let text = if s.recent { s.path.clone() } else { format!("{}/", s.path) };
                    let r = ui.add(egui::Button::selectable(selected, text).min_size(vec2(ui.available_width(), 0.0)));
                    if selected && (down || up) {
                        r.scroll_to_me(None);
                    }
                    if r.clicked() {
                        if s.recent {
                            pick = Some(s.path.clone());
                        } else {
                            inside = Some(s.path.clone());
                        }
                    }
                }
            });
            if let Some(p) = inside {
                dlg.path = format!("{p}/");
                dlg.cursor_end = true;
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.add(cta(ui, &self.m.pal, "Open")).clicked() && !dlg.path.trim().is_empty() {
                    pick = Some(dlg.path.trim().to_string());
                }
                if ui.add(plain(&self.m.pal, "Cancel")).clicked() {
                    close = true;
                }
                // the system's folder picker, from the typed folder (or its parent, or home)
                if ui.add_enabled(dlg.browse.is_none(), plain(&self.m.pal, "Browse…")).clicked() {
                    let home = cs::home();
                    let typed = PathBuf::from(cs::folders::expand(dlg.path.trim(), &home));
                    let start = [typed.clone(), typed.parent().map(Path::to_path_buf).unwrap_or_default()]
                        .into_iter()
                        .find(|p| p.is_absolute() && p.is_dir())
                        .unwrap_or(home);
                    dlg.browse = Some(pick_folder("Folder for the new Claude session", start.to_string_lossy().into_owned(), ctx.clone()));
                }
                let hint = if dlg.browse.is_some() { "Picking a folder…" } else { "Tab: go inside · ↑↓: pick · Enter: open" };
                ui.label(egui::RichText::new(hint).size(11.0).color(self.m.pal.header));
            });
        });
        if let Some(rx) = &dlg.browse {
            match rx.try_recv() {
                Ok(Picked::Folder(p)) => {
                    pick = Some(p);
                    dlg.browse = None;
                }
                Ok(Picked::Cancelled) | Err(std::sync::mpsc::TryRecvError::Disconnected) => dlg.browse = None,
                Ok(Picked::Unavailable) => {
                    dlg.browse = None;
                    self.v.toast("no folder picker: no tre-filemanager, desktop portal, kdialog or zenity".into(), ctx);
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        if resp.should_close() {
            close = true;
        }
        if let Some(p) = pick {
            let p = cs::folders::expand(&p, &cs::home());
            // "~/Projects/" → "~/Projects" (the session's folder, as recent folders keep it)
            let p = if p.len() > 1 { p.trim_end_matches('/').to_string() } else { p };
            if Path::new(&p).is_dir() {
                acts.push(Act::Open(p, None));
                close = true;
            } else {
                self.v.toast(format!("no such folder: {p}"), ctx);
            }
        }
        if close {
            self.v.new_dlg = None;
        }
    }

    /// one process in its own card: name, CPU, memory; whose it is and its arguments (or its pid); Kill on hover
    fn proc_row(&mut self, ui: &mut egui::Ui, rect: Rect, p: &crate::sysmon::Proc, sort: Sort, acts: &mut Vec<Act>) {
        let pal = self.m.pal;
        let whose = self.m.whose(p);
        let this_app = whose.as_ref().is_some_and(|w| w.this_app);
        let can_kill = p.mine && p.pid > 1 && !this_app;
        let resp = ui.interact(rect, egui::Id::unique(("proc-row", p.pid)), Sense::click());
        // the row's own hover would end over its Kill button: the pointer's position decides
        let over = ui.rect_contains_pointer(rect);
        let painter = ui.painter().clone();
        painter.rect_filled(rect.shrink2(vec2(8.0, 0.0)), 6.0, Color32::from_white_alpha(if over { 10 } else { 4 }));
        let x = rect.left() + LINE_X + 12.0;
        let right = rect.right() - 16.0;
        let pct_right = right - 66.0;
        let (y1, y2) = (rect.top() + 12.0, rect.top() + 27.0);
        let font = FontId::proportional(11.5);
        let cpu = if p.cpu >= 10.0 { format!("{:.0}%", p.cpu) } else { format!("{:.1}%", p.cpu) };
        let (cpu_col, mem_col) = if sort == Sort::Cpu { (pal.fg, pal.fg_muted) } else { (pal.fg_muted, pal.fg) };
        painter.text(pos2(pct_right, y1), Align2::RIGHT_CENTER, cpu, font.clone(), cpu_col);
        painter.text(pos2(right, y1), Align2::RIGHT_CENTER, crate::sysmon::mem_short(p.mem), font, mem_col);
        let kill_w = 40.0;
        let kill_at = pos2(right - kill_w, y2 - 9.0);
        let g = elided(ui, &p.name, FontId::proportional(12.5), pal.fg, pct_right - 46.0 - x);
        painter.galley(pos2(x, y1 - g.size().y / 2.0), g, pal.fg);
        // line 2: whose it is, then its arguments
        let end = if over && can_kill { right - kill_w - 8.0 } else { right };
        let small = FontId::proportional(11.0);
        let mut x2 = x;
        if let Some(w) = &whose {
            let g = elided(ui, &w.label, small.clone(), pal.bg_work, end - x2);
            let gw = g.size().x;
            painter.galley(pos2(x2, y2 - g.size().y / 2.0), g, pal.bg_work);
            x2 += gw + 8.0;
        }
        let rest = if p.args.is_empty() && whose.is_none() { format!("pid {}", p.pid) } else { p.args.clone() };
        if end - x2 > 30.0 && !rest.is_empty() {
            let g = elided(ui, &rest, small.clone(), pal.fg_dim, end - x2);
            painter.galley(pos2(x2, y2 - g.size().y / 2.0), g, pal.fg_dim);
        }
        let mut kill = None;
        if over && can_kill {
            let kr = Rect::from_min_size(kill_at, vec2(kill_w, 18.0));
            let k = ui.interact(kr, egui::Id::unique(("proc-kill", p.pid)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
            painter.rect_filled(kr, 9.0, alpha(pal.danger, if k.hovered() { 0.32 } else { 0.16 }));
            painter.text(kr.center(), Align2::CENTER_CENTER, "Kill", small, pal.danger);
            if k.clicked() {
                kill = Some(false);
            }
        }
        let mut tip = format!("{} · pid {}", p.name, p.pid);
        if !p.args.is_empty() {
            tip += &format!("\n{}", p.args);
        }
        tip += &format!("\nCPU {:.1}% (of one core) · memory {}", p.cpu, crate::sysmon::mem_short(p.mem));
        if let Some(w) = whose.as_ref().filter(|w| !w.note.is_empty()) {
            tip += &format!("\n{}", w.note);
        }
        if this_app {
            tip += "\nThis app: it isn't killed from here.";
        } else if !can_kill {
            tip += "\nIt belongs to another user (root?): this app can't kill it.";
        }
        let resp = resp.on_hover_text(tip);
        let line = format!("{} {}", p.name, p.args).trim().to_string();
        resp.context_menu(|ui| {
            if ui.add_enabled(can_kill, egui::Button::new("Kill…")).clicked() {
                kill = Some(false);
            }
            if ui.add_enabled(can_kill, egui::Button::new("Force kill…")).clicked() {
                kill = Some(true);
            }
            ui.separator();
            if let Some(i) = whose.as_ref().and_then(|w| w.tab) && ui.button("Go to its tab").clicked() {
                acts.push(Act::Select(i));
            }
            if ui.button("Copy command").clicked() {
                ui.ctx().copy_text(line.clone());
            }
            if ui.button("Copy pid").clicked() {
                ui.ctx().copy_text(p.pid.to_string());
            }
        });
        if let Some(force) = kill {
            self.v.kill_ask = Some(KillAsk { p: p.clone(), force });
        }
    }

    /// TOP PROCESSES under the meters: name, CPU, memory, whose it is (a tab, a Claude) and its arguments; Kill on hover
    fn processes(&mut self, ui: &mut egui::Ui, s: &crate::sysmon::Stats, sort: Sort, acts: &mut Vec<Act>) {
        let pal = self.m.pal;
        // held while the pointer is over the list or a menu opened from it is up
        let held = ui.rect_contains_pointer(self.v.proc_rect) || self.v.proc_held && egui::Popup::is_any_open(ui.ctx());
        let fresh = if sort == Sort::Cpu { &s.top_cpu } else { &s.top_mem };
        if !held || self.v.proc_view_sort != Some(sort) || self.v.proc_view.is_empty() {
            self.v.proc_view = fresh.iter().take(crate::sysmon::TOP).cloned().collect();
            self.v.proc_view_sort = Some(sort);
        }
        self.v.proc_held = held;
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::hover());
        let right = r.right() - 16.0;
        let y = r.center().y + 1.0;
        let head = ui.painter().text(pos2(r.left() + LINE_X + 12.0, y), Align2::LEFT_CENTER, "TOP PROCESSES", FontId::proportional(10.5), pal.header);
        if held && !self.v.proc_view.is_empty() {
            ui.painter().text(pos2(head.right() + 6.0, y), Align2::LEFT_CENTER, "· paused", FontId::proportional(10.5), pal.fg_dim);
        }
        // the sort, over the list's own columns: CPU under the %, RAM under the GB
        for (label, key, x) in [("CPU", Sort::Cpu, right - 66.0), ("RAM", Sort::Mem, right)] {
            let on = sort == key;
            let g = ui.painter().layout_no_wrap(label.into(), FontId::proportional(10.5), if on { pal.fg_strong } else { pal.fg_muted });
            let hit = Rect::from_min_max(pos2(x - g.size().x - 6.0, r.top() + 2.0), pos2(x + 6.0, r.bottom()));
            let resp = ui.interact(hit, egui::Id::unique(("proc-sort", label)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
            let at = pos2(x - g.size().x, y - g.size().y / 2.0);
            if on {
                ui.painter().line_segment([pos2(at.x, y + 8.0), pos2(x, y + 8.0)], Stroke::new(1.0, alpha(pal.accent, 0.55)));
            }
            ui.painter().galley(at, g, pal.fg_muted);
            if resp.clicked() {
                self.v.procs = Some(key);
            }
        }
        // a fixed height, whatever is in it: the tabs below stay put
        let (row_h, gap) = (38.0, 4.0);
        let n = crate::sysmon::TOP as f32;
        let (block, _) = ui.allocate_exact_size(vec2(ui.available_width(), n * row_h + (n - 1.0) * gap), Sense::hover());
        self.v.proc_rect = block;
        if self.v.proc_view.is_empty() {
            ui.painter().text(pos2(block.left() + LINE_X + 12.0, block.top() + row_h / 2.0), Align2::LEFT_CENTER, "Reading…", FontId::proportional(11.5), pal.fg_dim);
            return;
        }
        for (k, p) in self.v.proc_view.clone().iter().enumerate() {
            let rect = Rect::from_min_size(pos2(block.left(), block.top() + k as f32 * (row_h + gap)), vec2(block.width(), row_h));
            self.proc_row(ui, rect, p, sort, acts);
        }
    }

    /// Collapsed tree: a narrow rail with the open tabs' icons (status dot, selected bar), » to expand, + new.
    fn rail(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
        let pal = self.m.pal;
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
        for i in 0..self.m.tabs.len() {
            let (rect, r) = ui.allocate_exact_size(vec2(w, 50.0), Sense::click());
            let selected = self.v.sel == Some(i);
            let title = self.m.tab_title(&self.m.tabs[i]);
            let cwd = self.m.tabs[i].cwd.clone();
            let key = self.m.tabs[i].session.clone().unwrap_or_else(|| format!("tab-{}", self.m.tabs[i].id));
            let icon = self.m.icons.for_session(&key, &cwd, &title);
            let kind = self.m.kind(&cwd);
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
            let dot = match self.m.tabs[i].state {
                State::Running => Some(pal.run),
                State::Waiting => Some(pal.wait),
                State::Background => Some(pal.bg_work),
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
            let pinned = self.m.icons.pinned(&key).is_some();
            r.context_menu(|ui| {
                if ui.button("Change icon…").clicked() {
                    acts.push(Act::PickIcon(key.clone(), title.clone(), cwd.clone()));
                }
                if pinned && ui.button("Remove custom icon").clicked() {
                    acts.push(Act::Unpin(key.clone()));
                }
                ui.separator();
                self.token_menu(ui, i, acts);
            });
        }
        let (rect, r) = ui.allocate_exact_size(vec2(w, 44.0), Sense::click());
        let b = Rect::from_center_size(rect.center(), vec2(30.0, 28.0));
        if r.hovered() {
            ui.painter().rect_filled(b, 6.0, Color32::from_white_alpha(18));
        }
        ui.painter().text(b.center(), Align2::CENTER_CENTER, "+", FontId::proportional(18.0), pal.fg_muted);
        if r.on_hover_text(k("New session (Ctrl+Shift+T)")).clicked() {
            acts.push(Act::NewDlg(None));
        }
    }

    /// Returns the row's response, its middle y, and whether its Delete button was clicked.
    fn row(&self, ui: &mut egui::Ui, d: &RowData) -> (egui::Response, f32, bool) {
        let pal = &self.m.pal;
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::click());
        ui.add_space(ROW_GAP);
        let bg = row_bg(rect);
        let mid = rect.center().y;
        let mut right_edge = bg.right() - 10.0;
        // Delete on hover, at the right, over the row (the pointer's position decides: over the button, the row
        // itself isn't hovered)
        let mut del = None;
        if let (Some(id), true) = (d.del, ui.rect_contains_pointer(bg)) {
            let r = Rect::from_center_size(pos2(right_edge - 11.0, mid), vec2(26.0, 26.0));
            let b = ui.interact(r, egui::Id::unique(("row-del", id)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
            right_edge = r.left() - 8.0;
            del = Some((r, b.hovered(), b.on_hover_text("Delete this session…").clicked()));
        }
        let p = ui.painter();
        // selected: the open-tab list draws one card around the row and its details
        if !d.selected && (resp.hovered() || del.is_some_and(|(_, h, _)| h)) {
            p.rect_filled(bg, 8.0, Color32::from_white_alpha(10));
        }
        if let Some((r, hovered, _)) = del {
            if hovered {
                p.rect_filled(r, 6.0, alpha(pal.danger, 0.2));
            }
            paint_trash(p, r, if hovered { pal.danger } else { pal.fg_dim });
        }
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
        if let Some(jobs) = &d.jobs {
            let col = pal.bg_work;
            let g = elided(ui, jobs, FontId::proportional(11.0), col, 70.0);
            let r = Rect::from_center_size(pos2(rx - g.size().x / 2.0 - 6.0, y1 + 9.0), vec2(g.size().x + 12.0, 17.0)).round_to_pixels(ui.pixels_per_point());
            p.rect_stroke(r, 8.5, Stroke::new(1.0, alpha(col, 0.55)), egui::StrokeKind::Inside);
            p.galley(pos2(r.left() + 6.0, r.center().y - g.size().y / 2.0), g, col);
            rx = r.left() - 6.0;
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
        if let Some((c, window)) = d.ctx {
            let col = pal.ctx_color(c, window);
            let g = elided(ui, &format!("{}k", (c + 500) / 1000), FontId::proportional(12.0), col, 60.0);
            p.galley(pos2(rx2 - g.size().x, y2 + 1.0), g.clone(), col);
            rx2 -= g.size().x + 10.0;
        }
        if let Some(b) = d.size {
            let g = elided(ui, &mb(b), FontId::proportional(12.0), pal.fg_dim, 70.0);
            p.galley(pos2(rx2 - g.size().x, y2 + 1.0), g.clone(), pal.fg_dim);
            rx2 -= g.size().x + 10.0;
        }
        let sg = elided(ui, &d.sub, FontId::proportional(12.0), pal.fg_dim, rx2 - x);
        p.galley(pos2(x, y2 + 1.0), sg, pal.fg_dim);
        (resp, mid, del.is_some_and(|(_, _, clicked)| clicked))
    }

    /// Section header; clicking it folds the section. `action`: a link at its right (in place of the badge).
    /// Returns (bottom y, clicked, action clicked).
    fn section(&self, ui: &mut egui::Ui, label: &str, badge: Option<(String, Color32)>, folded: bool, action: Option<&str>) -> (f32, bool, bool) {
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
        p.add(egui::Shape::convex_polygon(tri, self.m.pal.header, Stroke::NONE));
        p.text(pos2(rect.left() + LINE_X + 12.0, rect.center().y), Align2::LEFT_CENTER, label, FontId::proportional(11.5), self.m.pal.header);
        if let Some((t, col)) = badge {
            let g = elided(ui, &t, FontId::proportional(11.0), col, 120.0);
            let r = Rect::from_min_size(pos2(rect.right() - g.size().x - 22.0, rect.center().y - 9.0), vec2(g.size().x + 14.0, 18.0));
            p.rect_filled(r, 9.0, alpha(col, 0.16));
            p.galley(r.min + vec2(7.0, (18.0 - g.size().y) / 2.0), g, col);
        }
        let mut act = false;
        if let Some(a) = action {
            let g = elided(ui, a, FontId::proportional(11.5), self.m.pal.fg_dim, 120.0);
            let r = Rect::from_min_size(pos2(rect.right() - g.size().x - 22.0, rect.center().y - 10.0), vec2(g.size().x + 14.0, 20.0));
            let b = ui.interact(r, egui::Id::unique(("section-action", label)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
            let col = if b.hovered() { self.m.pal.fg_strong } else { self.m.pal.fg_dim };
            if b.hovered() {
                ui.painter().rect_filled(r, 6.0, Color32::from_white_alpha(14));
            }
            ui.painter().galley(r.min + vec2(7.0, (20.0 - g.size().y) / 2.0), g, col);
            act = b.clicked();
        }
        ui.add_space(2.0);
        (rect.bottom() - 6.0, resp.clicked(), act)
    }

    fn shortcuts(&mut self, ctx: &egui::Context, acts: &mut Vec<Act>) {
        // read the terminal before entering egui's input lock: never lock a terminal inside an egui closure
        let plain_shell = self.v.sel.filter(|&s| !self.m.tabs[s].term.alt_screen() && !self.v.covered(self.m, s) && self.v.shell_focus.is_none());
        let tab = self.v.sel.map(|s| &self.m.tabs[s]);
        let shell = tab.filter(|t| t.tools.shown(Tool::Terminal)).and_then(|t| t.shells.focused()).map(|p| p.id);
        ctx.input_mut(|i| {
            if let Some(t) = tab {
                // Terminal: shown and typed in → hidden; shown → typed in; hidden → shown
                if i.consume_key(Modifiers::CTRL, Key::Backtick) {
                    let hide = t.tools.shown(Tool::Terminal) && self.v.shell_focus.is_some();
                    acts.push(Act::Tool(t.id, Tool::Terminal, !hide));
                }
                if hit(i, Key::G) {
                    acts.push(Act::Tool(t.id, Tool::Git, !t.tools.shown(Tool::Git)));
                }
            }
            if let Some(id) = shell {
                // ⌘⇧D before ⌘D: hit() takes an extra Shift too
                let down = if MAC { i.consume_key(Modifiers::MAC_CMD | Modifiers::SHIFT, Key::D) } else { i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::E) };
                if down || hit(i, Key::D) {
                    acts.push(Act::ShellSplit(id, down));
                }
            }
            if hit(i, Key::T) {
                acts.push(Act::NewDlg(None));
            }
            if !MAC && i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::Q) {
                acts.push(Act::Quit);
            }
            // what has the keyboard: the shell, else the diff shown, else the session
            if hit(i, Key::W) && let Some(s) = self.v.sel {
                let diff = self.v.sel.and_then(|s| self.m.tabs.get(s)).map(|t| t.id).filter(|id| self.v.beside.get(id).is_some_and(|b| b.front));
                match (self.v.shell_focus, diff) {
                    (Some(id), _) => acts.push(Act::ShellClose(vec![id])),
                    (None, Some(id)) => {
                        self.v.beside.remove(&id);
                        self.v.refocus_terminal();
                    }
                    // the Git window has it, not Claude's terminal beside it
                    _ if !self.v.claude_focus && self.m.tabs[s].tools.shown(Tool::Git) => acts.push(Act::Tool(self.m.tabs[s].id, Tool::Git, false)),
                    _ => acts.push(Act::Close(s)),
                }
            }
            if hit(i, Key::K) {
                self.v.focus_search = true;
                if self.v.ui.tree_hidden {
                    acts.push(Act::ToggleTree);
                }
            }
            if hit(i, Key::B) {
                acts.push(Act::ToggleTree);
            }
            if hit(i, Key::J) {
                let start = self.v.sel.map_or(0, |s| s + 1);
                let n = self.m.tabs.len();
                if let Some(k) = (0..n).map(|k| (start + k) % n.max(1)).find(|&k| self.m.tabs[k].state == State::Waiting) {
                    acts.push(Act::Select(k));
                }
            }
            let mac_next = MAC && [Key::CloseBracket, Key::CloseCurlyBracket].into_iter().any(|k| i.consume_key(Modifiers::MAC_CMD | Modifiers::SHIFT, k));
            let mac_prev = MAC && [Key::OpenBracket, Key::OpenCurlyBracket].into_iter().any(|k| i.consume_key(Modifiers::MAC_CMD | Modifiers::SHIFT, k));
            if (mac_next || i.consume_key(Modifiers::CTRL, Key::PageDown)) && !self.m.tabs.is_empty() {
                acts.push(Act::Select(self.v.sel.map_or(0, |s| (s + 1) % self.m.tabs.len())));
            }
            if (mac_prev || i.consume_key(Modifiers::CTRL, Key::PageUp)) && !self.m.tabs.is_empty() {
                acts.push(Act::Select(self.v.sel.map_or(0, |s| (s + self.m.tabs.len() - 1) % self.m.tabs.len())));
            }
            let nums = [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6, Key::Num7, Key::Num8, Key::Num9];
            for (k, key) in nums.iter().enumerate() {
                // macOS: ⌘1–9 (Option+digit types a character there)
                let tab_mods = if MAC { Modifiers::MAC_CMD } else { Modifiers::ALT };
                if i.consume_key(tab_mods, *key) && k < self.m.tabs.len() {
                    acts.push(Act::Select(k));
                }
            }
            // scrollback keys only for a plain shell; Claude's fullscreen UI handles them itself
            if let Some(s) = plain_shell {
                if i.consume_key(Modifiers::SHIFT, Key::PageUp) {
                    acts.push(Act::Scroll(s, alacritty_terminal::grid::Scroll::PageUp));
                }
                if i.consume_key(Modifiers::SHIFT, Key::PageDown) {
                    acts.push(Act::Scroll(s, alacritty_terminal::grid::Scroll::PageDown));
                }
            }
        });
    }

    /// A tool window's header: its tabs, its buttons.
    fn tool_header(&mut self, ui: &mut egui::Ui, rect: Rect, tool: Tool, acts: &mut Vec<Act>) {
        let (pal, m) = (self.m.pal, self.m);
        let Some(t) = self.v.sel.and_then(|s| m.tabs.get(s)) else { return };
        ui.painter().hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, pal.border));
        let inner = rect.shrink2(vec2(8.0, 0.0));
        let mut r = ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(egui::Layout::right_to_left(egui::Align::Center)));
        r.spacing_mut().item_spacing.x = 4.0;
        if toolwin::button(&mut r, Glyph::Minus, "Hide", true, false, &pal).clicked() {
            acts.push(Act::Tool(t.id, tool, false));
        }
        let (glyph, tip) = if t.tools.max.is_some() { (Glyph::Restore, "Restore its size") } else { (Glyph::Maximize, "Maximize") };
        if toolwin::button(&mut r, glyph, tip, true, false, &pal).clicked() {
            acts.push(Act::ToolMax(t.id, tool));
        }
        let shown = m.git.data.tab == t.id; // else another tab's, for the moment it takes to read this one's
        if tool == Tool::Git && rect.width() >= gitui::SLIM {
            self.git_repo(&mut r, acts);
        }
        if tool == Tool::Terminal && let Some(p) = t.shells.focused() {
            let (right, down) = if MAC { ("⌘D", "⌘⇧D") } else { ("Ctrl+Shift+D", "Ctrl+Shift+E") };
            if toolwin::button(&mut r, Glyph::SplitDown, &format!("Split down ({down})"), true, false, &pal).clicked() {
                acts.push(Act::ShellSplit(p.id, true));
            }
            if toolwin::button(&mut r, Glyph::SplitRight, &format!("Split right ({right})"), true, false, &pal).clicked() {
                acts.push(Act::ShellSplit(p.id, false));
            }
        }
        let left = Rect::from_min_max(inner.min, pos2(r.min_rect().left() - 6.0, inner.bottom()));
        let mut l = ui.new_child(egui::UiBuilder::new().max_rect(left).layout(egui::Layout::left_to_right(egui::Align::Center)));
        l.set_clip_rect(left.intersect(ui.clip_rect()));
        l.spacing_mut().item_spacing.x = 4.0;
        l.spacing_mut().item_spacing.x = 0.0;
        if tool == Tool::Git && let Some(root) = m.git.data.root.clone().filter(|_| shown) {
            gitui::tabs(&mut l, &m.git.data, self.v.git.entry(root).or_default(), &pal);
        }
        if tool == Tool::Terminal {
            // more tabs than fit scroll, the shown one brought into view; the + stays
            let (id, now) = (egui::Id::unique(("shell tabs", t.id)), (t.shells.sel, t.shells.groups.len()));
            let moved = l.data(|d| d.get_temp(id)) != Some(now);
            l.data_mut(|d| d.insert_temp(id, now));
            let area = egui::ScrollArea::horizontal().id_salt("shell tabs").max_width((left.width() - 34.0).max(0.0)).scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden);
            area.show(&mut l, |l| {
                for (n, g) in t.shells.groups.iter().enumerate() {
                    let panes = g.root.panes();
                    let name = panes.iter().find(|p| p.id == g.focus).map(|p| p.name()).unwrap_or_default();
                    let more = if panes.len() > 1 { panes.len().to_string() } else { String::new() };
                    let (r, close) = l.push_id(g.focus, |ui| toolwin::tab(ui, &name, None, &more, n == t.shells.sel, true, &pal)).inner;
                    if moved && n == t.shells.sel {
                        r.scroll_to_me(None);
                    }
                    if close {
                        acts.push(Act::ShellClose(panes.iter().map(|p| p.id).collect()));
                    } else if r.clicked() {
                        acts.push(Act::ShellSel(t.id, n));
                    }
                }
            });
            l.add_space(4.0);
            if toolwin::button(&mut l, Glyph::Plus, "New shell", true, false, &pal).clicked() {
                acts.push(Act::ShellNew(t.id));
            }
        }
    }

    /// The Git window's repo, Push and patch: in the header, or in a row of their own.
    fn git_repo(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
        let m = self.m;
        let Some(t) = self.v.sel.and_then(|s| m.tabs.get(s)).filter(|t| t.id == m.git.data.tab) else { return };
        let view = m.git.data.root.as_ref().and_then(|r| self.v.git.get(r));
        match gitui::repo(ui, &m.git.data, view, m.git_busy.as_deref(), &m.pal) {
            Some(gitui::Ask::Repo(repo)) => acts.push(Act::GitRepo(t.id, Some(repo))),
            Some(gitui::Ask::Push) => acts.extend(m.git.data.root.clone().map(Act::PushAsk)),
            Some(gitui::Ask::Patch(of, name)) => acts.extend(m.git.data.root.clone().map(|r| Act::PatchAsk(r, of, name))),
            _ => {}
        }
    }

    /// The terminal drawn with the keyboard, when it isn't the one the tab has it in: said first, before what the frame's
    /// other Acts do to them.
    fn keyboard(&mut self, acts: &mut Vec<Act>) {
        let Some(t) = self.v.sel.and_then(|s| self.m.tabs.get(s)) else { return };
        let now = t.shells.focused().map(|p| p.id).filter(|_| t.in_shell);
        let typed = self.v.shell_focus;
        if (typed.is_some() || self.v.claude_focus) && typed != now {
            acts.insert(0, Act::Typing(t.id, typed));
        }
    }

    /// The Git window under its header.
    fn git_window(&mut self, ui: &mut egui::Ui, area: Rect, acts: &mut Vec<Act>) {
        let m = self.m;
        let Some(t) = self.v.sel.and_then(|s| m.tabs.get(s)).filter(|t| t.id == m.git.data.tab) else { return };
        let root = m.git.data.root.clone().unwrap_or_default();
        let open = self.v.beside.get(&t.id).filter(|b| b.front).and_then(Beside::diff).filter(|d| d.root == root).map(|d| &d.of);
        let look = gitui::Look { d: &m.git.data, open, busy: m.git_busy.as_deref(), pal: &m.pal, keys: self.v.esc_free };
        let view = self.v.git.entry(root.clone()).or_default();
        let (ask, dragged) = gitui::window(ui, area, &look, view, &mut self.v.ui.git);
        if dragged {
            self.v.save_ui();
        }
        match ask {
            Some(gitui::Ask::Open(of)) => {
                match self.v.beside.get_mut(&t.id).filter(|b| b.diff().is_some_and(|d| d.root == root && d.of == of)) {
                    Some(b) => b.front = true,
                    None => {
                        // the next .md file is shown as the last one was
                        let mut d = DiffView::new(root, of);
                        d.page = self.v.beside.get(&t.id).and_then(Beside::diff).is_some_and(|d| d.page);
                        self.v.beside.insert(t.id, Beside::new(What::Diff(d)));
                    }
                }
                self.v.drop_panes();
                if t.tools.max.is_some() {
                    acts.push(Act::ToolMax(t.id, Tool::Git)); // it is shown beside it
                }
                ui.memory_mut(|m| m.stop_text_input()); // Claude's terminal isn't drawn: Esc is the diff's
            }
            Some(gitui::Ask::Commit(what, push)) => acts.push(Act::Commit(root, what, push)),
            Some(gitui::Ask::Push) => acts.push(Act::PushAsk(root)),
            Some(gitui::Ask::Patch(of, name)) => acts.push(Act::PatchAsk(root, of, name)),
            Some(gitui::Ask::Repo(r)) => acts.push(Act::GitRepo(t.id, Some(r))),
            None => {}
        }
        // Esc with nothing over Claude's terminal: back to it
        let free = self.v.esc_free && self.v.sel.is_some_and(|s| !self.v.covered(m, s)) && !self.v.dialog_open();
        if esc_release(ui, &mut self.v.git_esc, free) {
            self.v.refocus_terminal();
        }
    }

    /// The tool window's left edge, to drag its width (kept).
    fn tool_edge(&mut self, ui: &mut egui::Ui, area: Rect, left: f32) {
        let line = Rect::from_min_max(pos2(left, area.top()), pos2(left + 1.0, area.bottom()));
        let (at, done) = toolwin::bar(ui, egui::Id::unique("tool edge"), line, false, &self.m.pal);
        if let Some(x) = at {
            self.v.ui.tool_w = toolwin::width((area.right() - x).max(1.0), area.width());
            ui.ctx().request_repaint();
        }
        if done {
            self.v.save_ui();
        }
    }

    /// The line between Git and the shells under it, to drag (their shares are kept).
    fn tools_edge(&mut self, ui: &mut egui::Ui, area: Rect, y: f32) {
        let line = Rect::from_min_max(pos2(area.left(), y), pos2(area.right(), y + 1.0));
        let (at, done) = toolwin::bar(ui, egui::Id::unique("tools edge"), line, true, &self.m.pal);
        if let Some(y) = at {
            self.v.ui.git_share = ((y - area.top()) / area.height()).clamp(0.01, 0.99);
            ui.ctx().request_repaint();
        }
        if done {
            self.v.save_ui();
        }
    }

    /// Returns true when "Restart" (into a new build) was clicked.
    fn status_bar(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>) -> bool {
        let pal = self.m.pal;
        let mut restart = false;
        ui.horizontal_centered(|ui| {
            ui.add_space(6.0);
            ui.spacing_mut().item_spacing.x = 16.0;
            let t = |s: String, c: Color32| egui::RichText::new(s).size(11.5).color(c);
            ui.label(t(format!("{} terminal", self.m.tabs.len()), pal.fg_muted));
            let waiting = self.m.tabs.iter().filter(|t| t.state == State::Waiting).count();
            if waiting > 0 {
                ui.label(t(format!("{waiting} waiting"), pal.wait));
            }
            // the keys, where the window is wide enough for them
            let keys = k("Ctrl+Shift+B tree · Ctrl+Shift+K search · Ctrl+Shift+J next waiting · Ctrl+Shift+T new session · Alt+1–9 switch tab");
            let wide = ui.painter().layout_no_wrap(keys.clone(), FontId::proportional(11.5), pal.fg_dim).size().x;
            if ui.available_width() > wide + 560.0 {
                ui.label(t(keys, pal.fg_dim));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(10.0);
                // a line between each two of them
                ui.spacing_mut().item_spacing.x = 4.0;
                self.token_chip(ui, acts);
                let tab = self.v.sel.map(|s| &self.m.tabs[s]);
                if tab.is_some_and(|t| t.id == self.m.git.data.tab) && self.m.git.data.root.is_some() {
                    toolwin::gap(ui, &pal);
                }
                self.branch_chip(ui, acts);
                for (tool, glyph, name, tip) in TOOLS.into_iter().rev() {
                    let Some(t) = tab else { break };
                    toolwin::gap(ui, &pal);
                    let on = t.tools.shown(tool);
                    if toolwin::chip(ui, glyph, name, &k(tip), on, &pal).clicked() {
                        acts.push(Act::Tool(t.id, tool, !on));
                    }
                }
                toolwin::gap(ui, &pal);
                ui.spacing_mut().item_spacing.x = 16.0;
                ui.label(t(format!("{} sessions", self.m.sessions.len()), pal.fg_muted));
                if self.m.update_ready {
                    let b = egui::Button::new(t("New build · Restart".into(), pal.accent)).fill(alpha(pal.accent, 0.14)).corner_radius(9.0);
                    restart = ui
                        .add(b)
                        .on_hover_text("Restart into the new build. Every tab keeps running, Claude mid-turn included, and comes back as it is.")
                        .clicked();
                }
            });
        });
        restart
    }

    /// The repo and branch Claude works on; a click lists its branches, and one picked there shows its commits in the Git
    /// window.
    fn branch_chip(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
        let m = self.m;
        let (ctx, id, was) = (ui.ctx().clone(), egui::Id::unique("branch menu"), self.v.branch_menu);
        self.v.branch_menu = false;
        if let Some(t) = self.v.sel.map(|s| &m.tabs[s]).filter(|t| t.id == m.git.data.tab)
            && let Some(root) = m.git.data.root.clone()
            && let Some(resp) = gitui::status(ui, &m.git.data, was, &m.pal)
        {
            if self.v.demo_ui.as_deref() == Some("branch") {
                self.v.demo_ui = None;
                egui::Popup::open_id(&ctx, id);
            }
            let view = self.v.git.entry(root.clone()).or_default();
            let menu = egui::Popup::from_toggle_button_response(&resp).id(id).align(egui::RectAlign::TOP_END).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
            menu.show(|ui| {
                if gitui::branch_menu(ui, &m.git.data, view, !was, &m.pal) {
                    acts.push(Act::GitOpen(t.id, root));
                    ui.close();
                }
            });
            self.v.branch_menu = egui::Popup::is_id_open(&ctx, id);
            if was && !self.v.branch_menu {
                gitui::branch_menu_closed(view);
            }
        }
        if was && !self.v.branch_menu {
            self.v.branch_menu_left = true;
            ctx.request_repaint();
        } else if self.v.branch_menu_left {
            // back to the terminal, unless something else was clicked; not while Esc is held: its repeats would interrupt Claude
            let taken = ctx.memory(|m| m.focused().is_some_and(|f| f != gitui::menu_field()));
            if taken || !ctx.input(|i| i.key_down(Key::Escape)) {
                self.v.branch_menu_left = false;
                if !taken {
                    self.v.refocus_terminal();
                }
            }
        }
    }

    /// The whole machine's account in the status bar: its label with a key (Papirus), amber while a token is being
    /// tried or tabs are on an old token. Click: the accounts to switch the machine to, reopening the tabs on the old
    /// token, Add token…
    fn token_chip(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
        let pal = self.m.pal;
        let tk = &self.m.tokens;
        let stale = self.m.stale_tabs().len();
        let (text, col) = match &self.m.switching {
            Some(what) => (format!("{what}…"), pal.wait),
            None if stale > 0 => (format!("{} · {stale} old", tk.label()), pal.wait),
            None => (tk.label(), pal.fg_muted),
        };
        let label = egui::RichText::new(text).size(11.5).color(col);
        let b = match self.m.icons.uri("dialog-password") {
            Some(uri) => egui::Button::new((egui::Image::new(uri).fit_to_exact_size(vec2(14.0, 14.0)), label)),
            None => egui::Button::new(label),
        };
        let mut resp = ui.add(b.frame(false)).on_hover_text("The account every claude on this machine runs on. Click to switch it.");
        resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        if resp.clicked() {
            acts.push(Act::TokensRefresh);
        }
        if self.v.demo_ui.as_deref() == Some("chip") {
            self.v.demo_ui = None;
            egui::Popup::open_id(ui.ctx(), egui::Popup::default_response_id(&resp));
        }
        egui::Popup::menu(&resp).align(egui::RectAlign::TOP_END).show(|ui| {
            ui.set_min_width(230.0);
            ui.label(egui::RichText::new("WHOLE MACHINE").size(10.5).color(pal.header));
            let idle = self.m.switching.is_none();
            let now = &tk.machine;
            let mut rows: Vec<(Option<String>, String, bool)> = vec![(None, tk.login_entry(), *now == tokens::Machine::Login)];
            rows.extend(tk.list.iter().map(|k| (Some(k.name.clone()), format!("{} …{}", k.name, k.last6), *now == tokens::Machine::Token(k.name.clone()))));
            let mut in_use = None;
            for (name, text, on) in rows {
                let r = ui.add_enabled(idle, egui::RadioButton::new(on, text));
                if on {
                    in_use = Some(r.rect);
                }
                if r.clicked() && !on {
                    acts.push(Act::SwitchMachine(name));
                }
            }
            if let tokens::Machine::Other(_) = now {
                in_use = Some(ui.label(egui::RichText::new(tk.label()).size(12.0).color(pal.fg_dim)).rect);
            }
            if stale > 0 {
                ui.separator();
                let n = format!("Reopen {stale} tab{} on {}", if stale == 1 { "" } else { "s" }, tk.label());
                if ui.button(egui::RichText::new(n).color(pal.wait)).on_hover_text("Tabs started before the machine's account changed. Those Claude is working in are skipped.").clicked() {
                    acts.push(Act::ReopenStale);
                }
            }
            ui.separator();
            if ui.add_enabled(idle, egui::Button::new("Add token…")).on_disabled_hover_text("A token is still being tried").clicked() {
                self.v.add_dlg = Some(AddDlg::default());
            }
            mark_in_use(ui, in_use, pal.accent);
        });
    }

    /// Tab `i`'s sub tasks under its row (src/subtasks.rs): a line saying what runs and what is done (a click folds the
    /// rest), one row per task (a click shows it in place of the terminal), newest first, a nested agent under the
    /// agent that started it, and "N earlier" for the tasks of earlier requests (a click lists 10
    /// more of them, newest first). Lists the
    /// tasks running now and those of the latest request, unfolded while one runs; the selected tab also gets the line
    /// when only earlier ones are left.
    /// `icon_x`, `icon_bottom`: the tab's icon, where the connector starts. Returns the bottom of the last line, None
    /// when there is nothing to list.
    fn sub_rows(&self, ui: &mut egui::Ui, i: usize, icon_x: f32, icon_bottom: f32, selected: bool, acts: &mut Vec<Act>) -> Option<f32> {
        use crate::subtasks as st;
        let pal = self.m.pal;
        let id = self.m.tabs[i].id;
        let claude = self.m.claude_since(i);
        let (list, _) = self.m.sub_list(i)?;
        let (mut shown, earlier) = list.shown(claude);
        // the newest `more` of the earlier ones too, in their place
        let more = self.v.sub_more.get(&id).copied().unwrap_or(0).min(earlier);
        if more > 0 {
            let older: Vec<usize> = (0..list.tasks.len()).filter(|k| !shown.contains(k)).collect();
            shown.extend_from_slice(&older[older.len() - more..]);
            list.arrange(&mut shown, claude);
        }
        let left = earlier - more;
        if shown.is_empty() && (earlier == 0 || !selected) {
            return None;
        }
        let status: Vec<Status> = shown.iter().map(|&k| list.now(k, claude)).collect();
        let count = |s: Status| status.iter().filter(|&&x| x == s).count();
        let running = count(Status::Running);
        let open = !shown.is_empty() && self.v.sub_open.get(&id).copied().unwrap_or(running > 0);
        let x0 = icon_x + 14.0;
        let right = ui.max_rect().right() - 8.0;
        let width = ui.available_width();
        let mut mids = vec![];
        let small = |ui: &egui::Ui, t: &str, size: f32, c: Color32, max: f32| elided(ui, t, FontId::proportional(size), c, max.max(0.0));

        // what runs and what is done; a click folds the rest
        let (rect, resp) = ui.allocate_exact_size(vec2(width, SUB_HEAD_H), Sense::click());
        let mid = rect.center().y;
        if resp.hovered() {
            ui.painter().rect_filled(Rect::from_min_max(pos2(x0 - 6.0, rect.top() + 1.0), pos2(right, rect.bottom() - 1.0)), 6.0, Color32::from_white_alpha(10));
        }
        let mut parts = vec![];
        for (s, word) in [(Status::Running, "running"), (Status::Done, "done"), (Status::Failed, "failed"), (Status::Stopped, "stopped"), (Status::Lost, "ended with its claude")] {
            let n = count(s);
            if n > 0 {
                parts.push(format!("{n} {word}"));
            }
        }
        let head = if shown.is_empty() {
            format!("{earlier} earlier task{}", if earlier == 1 { "" } else { "s" })
        } else {
            format!("{} task{} · {}", shown.len(), if shown.len() == 1 { "" } else { "s" }, parts.join(" · "))
        };
        // the caret: ▸ folded, ▾ unfolded
        let c = pos2(x0 + 5.0, mid);
        let tri = if open { vec![c + vec2(-3.5, -2.0), c + vec2(3.5, -2.0), c + vec2(0.0, 2.5)] } else { vec![c + vec2(-2.0, -3.5), c + vec2(2.5, 0.0), c + vec2(-2.0, 3.5)] };
        ui.painter().add(egui::Shape::convex_polygon(tri, pal.fg_muted, Stroke::NONE));
        let hc = if running > 0 { pal.bg_work } else { pal.fg_muted };
        let g = small(ui, &head, 11.5, hc, right - x0 - 18.0);
        ui.painter().galley(pos2(x0 + 16.0, mid - g.size().y / 2.0), g, hc);
        let tip = if shown.is_empty() { "Show this session's earlier sub tasks" } else if open { "Fold the sub tasks" } else { "Show the sub tasks: subagents, background shells, monitors, workflows" };
        if resp.on_hover_text(tip).clicked() {
            acts.push(if shown.is_empty() { Act::SubMore(id, MORE) } else { Act::SubFold(id, !open) });
        }
        mids.push(mid);
        let mut bottom = rect.bottom();

        if open {
            for (n, &k) in shown.iter().enumerate() {
                let t = &list.tasks[k];
                let s = status[n];
                let depth = list.depth(k) as f32;
                let (rect, resp) = ui.allocate_exact_size(vec2(width, SUB_ROW_H), Sense::click());
                let mid = rect.center().y;
                let x = x0 + depth * 14.0;
                let p = ui.painter();
                let viewing = self.v.task_view.as_ref().is_some_and(|v| v.tab == id && v.tool_use == t.tool_use);
                let bg = Rect::from_min_max(pos2(x0 - 6.0, rect.top() + 1.0), pos2(right, rect.bottom() - 1.0));
                if viewing {
                    p.rect_filled(bg, 6.0, alpha(pal.accent, 0.20));
                } else if resp.hovered() {
                    p.rect_filled(bg, 6.0, Color32::from_white_alpha(10));
                }
                if depth > 0.0 {
                    // an elbow from the agent that started it
                    let px = x - 9.0;
                    p.line_segment([pos2(px, rect.top() - 2.0), pos2(px, mid)], Stroke::new(1.0, pal.guide));
                    p.line_segment([pos2(px, mid), pos2(x - 1.0, mid)], Stroke::new(1.0, pal.guide));
                }
                st::paint_status(p, pos2(x + 5.0, mid), s, &pal);
                let mut rx = right - 4.0;
                // an agent's tokens, and how long it ran
                let figures: Vec<String> = t.tokens.map(cs::tokens_short).into_iter().chain(st::duration(t, s)).collect();
                if !figures.is_empty() {
                    let g = small(ui, &figures.join(" · "), 11.0, pal.fg_dim, 120.0);
                    rx -= g.size().x;
                    ui.painter().galley(pos2(rx, mid - g.size().y / 2.0), g, pal.fg_dim);
                    rx -= 8.0;
                }
                let kg = small(ui, t.kind.label(), 10.5, pal.fg_dim, 60.0);
                let kx = x + 15.0;
                let kw = kg.size().x;
                ui.painter().galley(pos2(kx, mid - kg.size().y / 2.0 + 0.5), kg, pal.fg_dim);
                let tc = if s == Status::Running { pal.fg } else { pal.fg_muted };
                let tg = small(ui, &t.title, 12.5, tc, rx - (kx + kw + 6.0));
                ui.painter().galley(pos2(kx + kw + 6.0, mid - tg.size().y / 2.0), tg, tc);
                let resp = resp.on_hover_text(st::tip(t, s));
                if resp.clicked() {
                    acts.push(Act::Task(i, t.tool_use.clone()));
                }
                if depth == 0.0 {
                    mids.push(mid);
                }
                bottom = rect.bottom();
            }
            if earlier > 0 {
                let (rect, resp) = ui.allocate_exact_size(vec2(width, SUB_HEAD_H), Sense::click());
                let mid = rect.center().y;
                if resp.hovered() {
                    ui.painter().rect_filled(Rect::from_min_max(pos2(x0 - 6.0, rect.top() + 1.0), pos2(right, rect.bottom() - 1.0)), 6.0, Color32::from_white_alpha(10));
                }
                let label = match left {
                    0 => "Only the latest request's".to_string(),
                    n if n <= MORE => format!("{n} earlier"),
                    n => format!("{n} earlier · show {MORE} more"),
                };
                let g = small(ui, &label, 11.5, pal.accent, right - x0 - 18.0);
                ui.painter().galley(pos2(x0 + 16.0, mid - g.size().y / 2.0), g, pal.accent);
                let tip = if left == 0 { "List only the tasks running now and the latest request's" } else { "List earlier requests' tasks too, newest first" };
                if resp.on_hover_text(tip).clicked() {
                    acts.push(Act::SubMore(id, if left == 0 { 0 } else { more + MORE }));
                }
                mids.push(mid);
                bottom = rect.bottom();
            }
        }
        // from the tab's icon down to each line
        let p = ui.painter();
        let last = *mids.last()?;
        p.line_segment([pos2(icon_x, icon_bottom + 2.0), pos2(icon_x, last)], Stroke::new(1.0, pal.guide));
        for y in mids {
            p.line_segment([pos2(icon_x, y), pos2(x0 - 3.0, y)], Stroke::new(1.0, pal.guide));
        }
        ui.add_space(ROW_GAP);
        Some(bottom)
    }

    fn tree(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
        let pal = self.m.pal;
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
            acts.push(Act::Rescan);
        }
        // search
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            let te = egui::TextEdit::singleline(&mut self.v.search)
                .hint_text(k("Search sessions, folders, branches…  (Ctrl+Shift+K)"))
                .desired_width(ui.available_width() - 12.0)
                .margin(vec2(8.0, 5.0));
            let r = ui.add(te);
            if self.v.focus_search {
                r.request_focus();
                self.v.focus_search = false;
            }
            if r.has_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
                self.v.search.clear();
                r.surrender_focus();
            }
        });
        ui.add_space(6.0);

        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.set_max_width(ui.available_width()); // nothing may widen the tree past the panel
            ui.spacing_mut().item_spacing.y = 0.0;
            self.machine(ui, acts);
            self.divider(ui);
            let waiting = self.m.tabs.iter().filter(|t| t.state == State::Waiting).count();
            let badge = (waiting > 0).then(|| (format!("{waiting} waiting"), pal.wait));
            let (top, click, _) = self.section(ui, &format!("OPEN · {}", self.m.tabs.len()), badge, self.v.ui.folded[0], None);
            if click {
                self.v.toggle_fold(0);
            }
            let mut mids = vec![];
            let n = if self.v.ui.folded[0] { 0 } else { self.m.tabs.len() };
            for i in 0..n {
                let (kind, title, sub, ctx, status, selected, sid, cwd) = {
                    let cwd = self.m.tabs[i].cwd.clone();
                    let kind = self.m.kind(&cwd);
                    let t = &self.m.tabs[i];
                    let info = self.m.info(&t.session);
                    let branch = info.and_then(|s| s.branch.clone()).map(|b| format!(" · {b}")).unwrap_or_default();
                    let status = match t.state {
                        State::Running => Some(("Running".to_string(), pal.run, Tag::Pill)),
                        State::Waiting => Some(("Waiting".to_string(), pal.wait, Tag::Pill)),
                        State::Background if t.bg.is_empty() => Some(("Scheduled".to_string(), pal.bg_work, Tag::Pill)),
                        State::Background => Some((format!("Background · {}", t.bg.len()), pal.bg_work, Tag::Pill)),
                        State::Idle => None, // nothing to say: less text
                    };
                    (kind, self.m.tab_title(t), format!("{}{branch}", cs::tilde(&cwd)), info.filter(|s| s.ctx > 0).map(|s| (s.ctx, s.window)), status,
                     self.v.sel == Some(i), t.session.clone(), cwd)
                };
                let jobs = match self.m.tabs[i].jobs() {
                    0 => None,
                    1 => Some("1 job".to_string()),
                    n => Some(format!("{n} jobs")),
                };
                let chip = (i < 9).then(|| k(&format!("Alt {}", i + 1)));
                let key = sid.clone().unwrap_or_else(|| format!("tab-{}", self.m.tabs[i].id));
                let icon = self.m.icons.for_session(&key, &cwd, &title);
                let d = RowData { kind, icon, title: &title, sub, top_right: status, jobs, ctx, chip, del: None, size: None, selected, dim: false };
                // the selected tab's card goes under its row and details, painted once their height is known
                let card = ui.painter().add(egui::Shape::Noop);
                let (resp, mid, _) = self.row(ui, &d);
                let row_rect = resp.rect;
                if selected {
                    self.v.demo_row = Some(row_rect.center());
                }
                let blink = self.m.tabs[i].attention && (term::clock() * 2.0) as i64 % 2 == 0;
                let stub = if selected { pal.accent } else if self.m.tabs[i].state == State::Waiting && (blink || !self.m.tabs[i].attention) { pal.wait } else { pal.guide };
                mids.push((mid, stub));
                if resp.clicked() {
                    acts.push(Act::Select(i));
                }
                let resp = if self.m.tabs[i].bg.is_empty() {
                    resp
                } else {
                    let lines: Vec<String> = self.m.tabs[i].bg.iter().map(|b| format!("{}: {}", b.kind, b.what)).collect();
                    resp.on_hover_text(format!("Running in the background:\n{}", lines.join("\n")))
                };
                let pinned = self.m.icons.pinned(&key).is_some();
                resp.context_menu(|ui| {
                    if ui.button("Change icon…").clicked() {
                        acts.push(Act::PickIcon(key.clone(), title.clone(), cwd.clone()));
                    }
                    if pinned && ui.button("Remove custom icon").clicked() {
                        acts.push(Act::Unpin(key.clone()));
                    }
                    ui.separator();
                    self.token_menu(ui, i, acts);
                    ui.separator();
                    if ui.button(if MAC { "Show in Finder" } else { "Open folder in file manager" }).clicked() {
                        acts.push(Act::OpenDir(cwd.clone()));
                    }
                    if ui.button("Close terminal").clicked() {
                        acts.push(Act::Close(i));
                    }
                    if sid.as_ref().is_some_and(|id| self.m.sessions.iter().any(|s| &s.id == id)) {
                        ui.separator();
                        if ui.button(egui::RichText::new("Close and delete session…").color(pal.danger)).clicked() {
                            acts.push(Act::CloseDelete(i));
                        }
                    }
                });
                let icon_x = row_rect.left() + ROW_X + ICON / 2.0 + 2.0;
                let sub_bottom = self.sub_rows(ui, i, icon_x, row_rect.center().y + ICON / 2.0, selected, acts);
                if selected {
                    let mut bg = row_bg(row_rect);
                    if let Some(b) = sub_bottom {
                        bg.max.y = bg.max.y.max(b + 2.0);
                    }
                    let bottom = self.details(ui, i, bg, acts);
                    let r = Rect::from_min_max(bg.min, pos2(bg.right(), bottom));
                    let stroke = Stroke::new(1.0, alpha(pal.accent, 0.65));
                    ui.painter().set(card, egui::epaint::RectShape::new(r, 8.0, alpha(pal.accent, 0.12), stroke, egui::StrokeKind::Inside));
                }
            }
            self.connectors(ui, top, &mids);
            if self.m.tabs.iter().any(|t| t.attention) {
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
            }

            // recent sessions not open here
            let q: Vec<String> = cs::fold(&self.v.search).split_whitespace().map(String::from).collect();
            let open_ids: Vec<String> = self.m.tabs.iter().filter_map(|t| t.session.clone()).collect();
            let list: Vec<Info> = self
                .m.sessions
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
            self.divider(ui);
            let (top, click, cleanup) = self.section(ui, &format!("RECENT · {}", list.len()), None, self.v.ui.folded[1], Some("Clean up…"));
            if click {
                self.v.toggle_fold(1);
            }
            if cleanup {
                acts.push(Act::Cleanup);
            }
            let list: Vec<Info> = if self.v.ui.folded[1] { vec![] } else { list };
            let now = jiff::Timestamp::now().as_second();
            let mut mids = vec![];
            for s in &list {
                let cwd = s.cwd.clone().unwrap_or_default();
                let kind = self.m.kind(&cwd);
                let branch = s.branch.clone().map(|b| format!(" · {b}")).unwrap_or_default();
                let elsewhere = self.m.elsewhere.contains_key(&s.path);
                let top_right = if elsewhere {
                    Some(("open".to_string(), pal.run, Tag::Dot))
                } else {
                    Some((cs::ago(&s.last_ts, now), pal.fg_dim, Tag::Plain))
                };
                let title = cs::title(s);
                // context only when it matters (≥200k): less text in the list
                let ctx = (cs::ctx_level(s.ctx, s.window) > 0).then_some((s.ctx, s.window));
                let icon = self.m.icons.for_session(&s.id, &cwd, &title);
                // a claude running it elsewhere would go on writing to it: no Delete then
                let del = (!elsewhere).then_some(s.id.as_str());
                // the big ones (a long session is hundreds of MB): what Clean up would free
                let size = (s.size >= 50_000_000).then_some(s.size);
                let d = RowData { kind, icon, title: &title, sub: format!("{}{branch}", cs::tilde(&cwd)), top_right, jobs: None, ctx, chip: None, del, size, selected: false, dim: true };
                let (resp, mid, delete) = self.row(ui, &d);
                if delete {
                    acts.push(Act::Delete(s.id.clone()));
                }
                mids.push((mid, pal.guide));
                let resp = resp.on_hover_text(s.last_prompt.clone().unwrap_or_default());
                if resp.clicked() {
                    if elsewhere && self.v.confirm.as_deref() != Some(&s.id) {
                        self.v.confirm = Some(s.id.clone());
                        let pid = self.m.elsewhere[&s.path];
                        self.v.toast(format!("This session is open in another window (pid {pid}). Click again to open it anyway."), ui.ctx());
                    } else {
                        self.v.confirm = None;
                        acts.push(Act::Open(cwd.clone(), Some(s.id.clone())));
                    }
                }
                let pinned = self.m.icons.pinned(&s.id).is_some();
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
                    if del.is_some() {
                        ui.separator();
                        if ui.button(egui::RichText::new("Delete session…").color(pal.danger)).clicked() {
                            acts.push(Act::Delete(s.id.clone()));
                        }
                    }
                });
            }
            self.connectors(ui, top, &mids);
            ui.add_space(12.0);
        });
    }
}

/// what a rescan finds: the sessions, the claudes running them (session path → pid) and whether each of those is
/// mid-turn (path → busy, since when in ms)
struct Scan {
    sessions: Vec<Info>,
    running: HashMap<String, u32>,
    busy: HashMap<String, (bool, u64)>,
    /// session path → when the claude running it started (ms)
    started: HashMap<String, u64>,
}

fn scan(b: &cs::Blocking) -> Scan {
    let sessions = cs::load_sessions(b);
    let running = cs::running(&sessions);
    let busy = running.iter().filter_map(|(path, pid)| Some((path.clone(), cs::claude_busy(*pid)?))).collect();
    let started = running.iter().filter_map(|(path, pid)| Some((path.clone(), cs::claude_started(*pid)?))).collect();
    Scan { sessions, running, busy, started }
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

/// The tool windows: icon, name, tooltip.
const TOOLS: [(Tool, Glyph, &str, &str); 2] = [
    (Tool::Terminal, Glyph::Terminal, "Terminal", "The session's own shells, in the folder Claude works in (Ctrl+`)"),
    (Tool::Git, Glyph::Commit, "Git", "Log, diff and commit of the repo Claude works in (Ctrl+Shift+G)"),
];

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
    if MAC && let Some(a) = [".zshrc", ".bashrc", ".bash_profile"].iter().find_map(|f| shell_alias(&format!("{h}/{f}"), "cl")) {
        return a;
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
fn plain_shell() -> (String, Vec<String>) {
    let sh = std::env::var("SHELL").ok().filter(|s| s.starts_with('/')).unwrap_or_else(|| if MAC { "/bin/zsh".into() } else { "/bin/bash".into() });
    match (MAC, cs::fish_user()) {
        (true, _) => (sh, vec!["-l".into()]),
        (false, true) => ("fish".into(), vec![]),
        (false, false) => (sh, vec![]),
    }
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
        theme::apply(&cc.egui_ctx, &Palette::default());
        let demo = shot.is_some() || std::env::var_os("CSA_DEMO").is_some();
        let real_tasks = std::env::var("CSA_TASKS").as_deref() == Ok("real");
        let ui = std::fs::read(ui_file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let mut app = Self {
            m: Model::new(&cc.egui_ctx, konsole.as_ref(), Outside::user(demo), demo, real_tasks),
            v: View::new(ui, (!demo).then(ui_file), demo),
            shot: shot.map(|path| Shot { path, frame: 0, requested: false }),
        };
        app.rescan();
        if let Some(m) = app.m.icons.migrated.take() {
            app.v.toast = Some((m, term::clock()));
        }
        if demo {
            app.v.ui = UiPrefs {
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
            app.v.demo_ui = std::env::var("CSA_TOKEN_UI").ok();
            if app.v.demo_ui.as_deref() == Some("add") {
                app.v.add_dlg = Some(AddDlg { name: "personal".into(), token: "fake-oat-demo".into() });
            }
            app.v.procs = match std::env::var("CSA_PROCS").as_deref() {
                Ok("cpu") => Some(Sort::Cpu),
                Ok("mem" | "ram") => Some(Sort::Mem),
                _ => None,
            };
        }
        #[cfg(target_os = "macos")]
        quit_guard::install(&cc.egui_ctx);
        if !demo && std::env::var_os("CSA_OPEN").is_none() {
            crate::notify::init(&cc.egui_ctx);
            crate::tray::set_window(Some(&cc.egui_ctx));
        }
        if demo {
            app.demo_tabs(&cc.egui_ctx);
            // screenshots of a sub task in place of the terminal: CSA_TASK=N (the Nth task listed under the selected
            // demo tab, from 0; CSA_SEL); CSA_TASK_OPEN=1 shows its last step in the View more popup
            app.m.demo_task = std::env::var("CSA_TASK").ok().and_then(|v| v.parse::<usize>().ok());
            // CSA_SUB_MORE=N: the selected demo tab's sub tasks unfolded, with N of its earlier ones
            if let (Some(n), Some(t)) = (std::env::var("CSA_SUB_MORE").ok().and_then(|v| v.parse::<usize>().ok()), app.v.sel.and_then(|i| app.m.tabs.get(i))) {
                let id = t.id;
                app.v.sub_open.insert(id, true);
                if n > 0 {
                    app.v.sub_more.insert(id, n);
                }
            }
            // screenshots of the session log: CSA_LOG=1 (the selected demo tab's real session file, read only; CSA_SEL);
            // CSA_LOG_OPEN=1 shows its last row in the View more popup
            if std::env::var_os("CSA_LOG").is_some() && !app.m.tabs.is_empty() {
                let i = app.v.sel.unwrap_or(0);
                app.v.sel = Some(i);
                app.v.open_log(&app.m, i, &cc.egui_ctx);
            }
            // screenshots of a .md file clicked in Claude's terminal: CSA_PAGE=its path as written there
            if let (Ok(name), Some(t)) = (std::env::var("CSA_PAGE"), app.v.sel.and_then(|s| app.m.tabs.get(s))) {
                let id = t.id;
                app.apply(&cc.egui_ctx, vec![Act::Page(id, name, None)]);
            }
            // screenshots of the tool window: CSA_TOOL=terminal|git|both, CSA_SPLIT=N (N more shells: right, down, right…), CSA_TOOL_MAX=1
            let tools = match std::env::var("CSA_TOOL").as_deref() {
                Ok("terminal") => &[Tool::Terminal][..],
                Ok("git") => &[Tool::Git],
                Ok("both") => &[Tool::Git, Tool::Terminal],
                _ => &[],
            };
            if let Some(id) = app.v.sel.and_then(|s| app.m.tabs.get(s)).map(|t| t.id).filter(|_| !tools.is_empty()) {
                app.apply(&cc.egui_ctx, tools.iter().map(|&t| Act::Tool(id, t, true)).collect());
                for n in 0..std::env::var("CSA_SPLIT").ok().and_then(|v| v.parse::<usize>().ok()).unwrap_or(0) {
                    let last = app.m.tabs.iter().find(|t| t.id == id).and_then(|t| t.shells.focused()).map(|p| p.id);
                    app.apply(&cc.egui_ctx, last.map(|p| Act::ShellSplit(p, n % 2 == 1)).into_iter().collect());
                }
                // CSA_REPO=path: the Git window's repo; CSA_GIT=local: its Local Changes; CSA_DIFF=1: the first file's diff,
                // =page: drawn, if it is a .md file
                if let (Ok(r), Some(t)) = (std::env::var("CSA_REPO"), app.m.tabs.iter_mut().find(|t| t.id == id)) {
                    app.v.git.insert(r.clone(), GitView::on(std::env::var("CSA_GIT").as_deref() == Ok("local"), std::env::var_os("CSA_DIFF").is_some()));
                    if std::env::var("CSA_DIFF").as_deref() == Ok("page") {
                        let of = git::DiffOf::Local { file: git::File { path: String::new(), old: None, change: git::Change::Modified, lines: None } };
                        let mut d = DiffView::new(r.clone(), of);
                        d.page = true;
                        app.v.beside.insert(id, Beside::new(What::Diff(d)));
                    }
                    t.git_pick = Some(r.clone());
                    // CSA_PATCH="hash hash": these commits picked, CSA_PATCH_ASK=1: with the Create Patch dialog
                    if let Ok(list) = std::env::var("CSA_PATCH") {
                        let list: Vec<String> = list.split_whitespace().map(str::to_string).collect();
                        app.v.git.insert(r.clone(), GitView::picking(&list));
                        if std::env::var_os("CSA_PATCH_ASK").is_some() {
                            app.apply(&cc.egui_ctx, vec![Act::PatchAsk(r, git::PatchOf::Commits(list), "demo".into())]);
                        }
                    }
                }
                if std::env::var_os("CSA_TOOL_MAX").is_some() {
                    app.apply(&cc.egui_ctx, vec![Act::ToolMax(id, tools[0])]);
                }
            }
            if let (Ok(q), Some(t)) = (std::env::var("CSA_PICK"), app.m.tabs.first()) {
                let title = app.m.tab_title(t);
                let mut pick = IconPick::new("demo".into(), title, t.cwd.clone(), q);
                // CSA_PICK_TAB=all: its All icons tab; CSA_PICK_CAT=apps|folders|devices|files|status, one category
                pick.all_tab = std::env::var("CSA_PICK_TAB").as_deref() == Ok("all");
                if pick.all_tab {
                    let mut all = crate::icon_grid::AllTab::new(&cc.egui_ctx);
                    let cat = std::env::var("CSA_PICK_CAT").unwrap_or_default();
                    all.cat = crate::icon_grid::Cat::ALL.into_iter().find(|c| c.label().to_lowercase().starts_with(&cat.to_lowercase()) && !cat.is_empty());
                    pick.all = Some(all);
                }
                app.v.icon_pick = Some(pick);
            }
            // screenshots of the New session dialog: CSA_NEW="~/Pro" (what is typed in its field),
            // CSA_NEW_SEL=N (the row picked with ↑↓, from 0)
            if let Ok(typed) = std::env::var("CSA_NEW") {
                let dirs: Vec<String> = ["~/android.repo/blood-sugar", "~/Projects/claude-sessions", "~/Desktop/DE/linux_distro"].map(String::from).into();
                let shown = cs::folders::suggestions(&typed, &dirs, &cs::home());
                let sel = std::env::var("CSA_NEW_SEL").ok().and_then(|v| v.parse().ok());
                app.v.new_dlg = Some(NewDlg { path: typed.clone(), dirs, shown, shown_for: Some(typed), sel, cursor_end: true, browse: None });
            }
            // screenshots of the confirmations: CSA_ASK=quit, close (the first tab), delete (the first recent session;
            // a demo never deletes), close-delete (the same, as the first tab's), kill or force (a made-up process of the
            // second tab; nothing is sent without a click). CSA_CLEANUP=sessions|trash: the Clean up dialog (a made-up
            // trash), CSA_UNDO=1: the Undo after a delete.
            if let Ok(tab) = std::env::var("CSA_CLEANUP") {
                let trash = app.m.sessions.iter().take(3).enumerate().map(|(i, s)| cs::trash::Entry {
                    id: s.id.clone(),
                    title: cs::title(s),
                    cwd: s.cwd.clone().unwrap_or_default(),
                    size: s.size,
                    deleted: jiff::Timestamp::now().as_second() as u64 - 3600 * (i as u64 * 20 + 2),
                    ..Default::default()
                });
                let mut c = app.cleanup_for();
                c.trash = trash.collect();
                c.trash_tab = tab == "trash";
                c.picked = app.m.sessions.iter().filter(|s| s.prompts <= 1).map(|s| s.id.clone()).collect();
                app.v.cleanup = Some(c);
            }
            if std::env::var_os("CSA_UNDO").is_some() {
                let e = app.m.sessions.first().map(|s| cs::trash::Entry { id: s.id.clone(), title: cs::title(s), ..Default::default() });
                app.v.undo = Some((e.into_iter().collect(), 0.0));
            }
            let ask = std::env::var("CSA_ASK");
            match ask.as_deref() {
                Ok("quit") => app.v.quit_ask = true,
                Ok("close") => app.v.close_ask = app.m.tabs.first().map(|t| t.id),
                Ok("delete") => app.v.delete_ask = app.m.sessions.first().map(|s| DeleteAsk { id: s.id.clone(), tab: None }),
                Ok("close-delete") => {
                    app.v.delete_ask = app.m.tabs.first().and_then(|t| Some(DeleteAsk { id: app.m.sessions.first()?.id.clone(), tab: Some(t.id) }))
                }
                Ok("kill" | "force") => {
                    let p = crate::sysmon::Proc {
                        pid: 48213,
                        name: "python3".into(),
                        args: "train.py --epochs 40".into(),
                        mine: true,
                        ancestors: app.m.tabs.get(1).map(|t| vec![t.term.pid]).unwrap_or_default(),
                        ..Default::default()
                    };
                    app.v.kill_ask = Some(KillAsk { p, force: ask.as_deref() == Ok("force") });
                }
                _ => {}
            }
        } else if let Some((dir, id)) = std::env::var("CSA_OPEN").ok().as_deref().and_then(|v| v.split_once('|')) {
            // testing aid: open just this session (DIR|ID; empty ID = new session), tabs.json untouched
            let resume = (!id.is_empty()).then(|| id.to_string());
            app.m.demo = true; // before open(): it saves tabs.json, which a test must not touch
            app.open(&cc.egui_ctx, dir.to_string(), resume, true);
        } else {
            *app.m.keeper.get() = crate::ptyd::client();
            let saved: Vec<Saved> = std::fs::read(state_file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
            // the sessions the app before left running (a restart for an update, a crash) come back as they were;
            // the other saved tabs are resumed as before
            let mut kept = app.m.keeper.get().and_then(|k| k.adopt().map_err(|e| eprintln!("claude-sessions: adopting sessions: {e}")).ok()).unwrap_or_default();
            app.m.next_id = kept.iter().map(|a| a.tab).chain(saved.iter().map(|s| s.tab)).max().unwrap_or(0) + 1;
            let shell_sids: Vec<u64> = saved.iter().flat_map(|s| s.window.shells.sids()).collect();
            for mut s in saved {
                if let Some(i) = s.sid.and_then(|sid| kept.iter().position(|a| a.sid == sid)) {
                    let a = kept.remove(i);
                    // a fresh "New session" tab (Claude never started): drop its shell instead of bringing
                    // it back — it would show every launch, only to be closed by hand
                    if s.session.is_none() && !s.seen && s.window.shells.is_empty() {
                        if let Some(k) = *app.m.keeper.get() {
                            k.close(a.sid);
                        }
                        continue;
                    }
                    app.take_back(&cc.egui_ctx, a, Some(s), &mut kept);
                } else if s.session.is_some() && Path::new(&s.cwd).is_dir() {
                    let (window, n) = (std::mem::take(&mut s.window), app.m.tabs.len());
                    app.open_as(&cc.egui_ctx, s.cwd, s.session, false, s.account);
                    if app.m.tabs.len() > n {
                        // its shells may have outlived its claude's
                        app.window_back(&cc.egui_ctx, n, window, &mut kept);
                    }
                }
            }
            // a shell whose tab didn't come back has no place
            kept.retain(|a| {
                let shell = shell_sids.contains(&a.sid);
                if shell && let Some(k) = *app.m.keeper.get() {
                    k.close(a.sid);
                }
                !shell
            });
            for a in kept {
                app.take_back(&cc.egui_ctx, a, None, &mut vec![]); // opened just before a crash, not saved yet
            }
            crate::ptyd::clear_snapshots();
            let taken: Vec<u64> = app.m.tabs.iter().filter(|t| t.sid.is_some()).map(|t| t.id).collect();
            app.m.tail = Tail::kept(!taken.is_empty());
            app.m.backlog_only = Some(taken);
            if !app.m.tabs.is_empty() {
                app.v.sel = Some(0);
                app.save_tabs();
            }
        }
        app
    }

    /// at startup, so the first frame already has the list: the window waits for it (no frame yet to freeze)
    fn rescan(&mut self) {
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

    fn apply_scan(&mut self, scan: Scan) {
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

    fn save_tabs(&self) {
        let Some(path) = &self.m.out.tabs_file else { return };
        let saved: Vec<Saved> = self.m.tabs.iter().map(|t| Saved { cwd: t.cwd.clone(), session: t.session.clone(), tab: t.id, sid: t.sid, seen: t.claude_seen, account: t.account.clone(), started_with: t.started_with.clone(), started_key: t.started_key.clone(), window: SavedWindow { shells: t.shells.saved(|p| Some((p.sid?, p.cwd.clone()))), tools: t.tools, git_pick: t.git_pick.clone(), ..Default::default() } }).collect();
        let _ = std::fs::create_dir_all(path.parent().unwrap());
        if let Ok(b) = serde_json::to_vec_pretty(&saved) {
            let _ = std::fs::write(path, b);
        }
    }

    fn open(&mut self, ctx: &egui::Context, cwd: String, resume: Option<String>, select: bool) {
        self.open_as(ctx, cwd, resume, select, Account::Machine);
    }

    /// The claude command for `resume` on `account`, the account it really runs on (a token whose file is gone runs on
    /// the machine's: the Err says so) and what that is called now.
    fn claude_command(&self, resume: Option<&str>, account: &Account) -> (String, Account, String, Option<String>) {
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

    fn open_as(&mut self, ctx: &egui::Context, cwd: String, resume: Option<String>, select: bool, account: Account) {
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
    fn spawn_tab(&mut self, ctx: &egui::Context, id: u64, cwd: &str, cmd: &str) -> Result<(Terminal, Option<u64>), String> {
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

    /// What the Git window, a diff and the status bar show of tab `i`'s repo, for the reader.
    fn git_want(&self, i: usize) -> git::Want {
        let (t, d) = (&self.m.tabs[i], &self.m.git.data);
        // hidden, with no diff of it either: the repo Claude works in now
        let at = t.git_at.as_ref().filter(|_| t.tools.git || self.v.beside.get(&t.id).is_some_and(|b| b.diff().is_some()));
        let pick = t.git_pick.as_ref().or(at).cloned();
        // what is picked in the repo shown: not asked of another one
        let root = d.root.as_ref().filter(|r| d.tab == t.id && pick.as_ref().is_none_or(|p| p == *r));
        let view = root.and_then(|r| self.v.git.get(r));
        let diff = self.v.beside.get(&t.id).filter(|b| b.front).and_then(Beside::diff).filter(|d| Some(&d.root) == root);
        let others = (0..self.m.tabs.len()).filter(|&k| k != i).flat_map(|k| self.m.repos(k).iter().chain([&self.m.tabs[k].cwd]));
        git::Want {
            tab: t.id,
            repos: self.m.repos(i).to_vec(),
            cwd: t.cwd.clone(),
            others: others.cloned().collect(),
            pick,
            open: t.tools.shown(Tool::Git) || diff.is_some() || self.v.branch_menu,
            commit: view.and_then(GitView::wants_commit),
            diff: diff.map(|x| x.of.clone()),
            page: diff.is_some_and(DiffView::wants_page),
            path: view.map(|v| v.wants_path().to_string()).unwrap_or_default(),
        }
    }

    /// Git at work for a repo, on a thread of its own, one thing at a time; git_done takes its answer.
    fn git_run(&mut self, ctx: &egui::Context, what: &'static str, root: String, f: impl FnOnce(&cs::Blocking) -> GitDone + Send + 'static) {
        if let Some(busy) = &self.m.git_busy {
            return self.v.toast(format!("Git is busy: {busy}"), ctx);
        }
        self.v.git.entry(root.clone()).or_default().failed = None;
        let (tx, rx) = std::sync::mpsc::channel();
        let c = ctx.clone();
        cs::Blocking::spawn(move |b| {
            let _ = tx.send(f(b));
            c.request_repaint();
        });
        *self.m.git_job.get() = Some(GitJob { rx, root });
        self.m.git_busy = Some(what.into());
    }

    /// A commit or a push that ended: said, and what comes next.
    fn git_done(&mut self, ctx: &egui::Context) {
        use std::sync::mpsc::TryRecvError;
        let Some(job) = self.m.git_job.get() else { return };
        let done = match job.rx.try_recv() {
            Ok(d) => Some(d),
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => None, // its thread died
        };
        let root = std::mem::take(&mut job.root);
        *self.m.git_job.get() = None;
        self.m.git_busy = None;
        self.m.git.refresh();
        let v = self.v.git.entry(root.clone()).or_default();
        let (mut said, mut plan) = (None, None);
        match done {
            Some(GitDone::Commit(what, Ok(hash), then)) => {
                v.committed(&what);
                said = Some(format!("Committed {}", hash.get(..8).unwrap_or(&hash)));
                plan = then;
            }
            Some(GitDone::Commit(_, Err(e), _)) => {
                said = Some("Nothing was committed: the Git window says why".into());
                v.failed(e);
            }
            Some(GitDone::Plan(p)) => plan = Some(p),
            Some(GitDone::Moved(branch, p)) => {
                said = Some(format!("{branch} has changed since: this is what a push sends now"));
                plan = Some(p);
            }
            Some(GitDone::Push(p, Ok(()))) => said = Some(format!("Pushed to {}/{}", p.remote, p.to)),
            Some(GitDone::Push(_, Err(e))) => {
                said = Some("The push didn't go through: the Git window says why".into());
                v.failed(e);
            }
            Some(GitDone::Patch(of, to, made)) => {
                let made = match (made, &to) {
                    (Ok(p), None) => String::from_utf8(p).map(|p| ctx.copy_text(p)).map_err(|_| "Not all of it is UTF-8 text: save it to a file".to_string()),
                    (made, _) => made.map(|_| ()),
                };
                match (made, self.v.patch_dlg.as_mut()) {
                    (Ok(()), _) => {
                        said = Some(match &to {
                            Some(p) => format!("Saved {}", cs::tilde(&p.to_string_lossy())),
                            None => format!("Copied the patch of {}", gitui::what(&of)),
                        });
                        if let Some(dir) = to.as_ref().and_then(|p| p.parent()) {
                            self.v.ui.patch_dir = Some(dir.to_string_lossy().into());
                            self.v.save_ui();
                        }
                        self.v.patch_dlg = None;
                        self.v.refocus_terminal();
                    }
                    (Err(e), Some(d)) => d.why = e,
                    (Err(e), None) => said = Some(format!("No patch was made: {e}")),
                }
            }
            None => said = Some("Git ended without an answer".into()),
        }
        match plan {
            Some(Ok(p)) if p.commits.is_empty() && !p.new => said = Some(format!("Nothing to push: {}/{} has it all", p.remote, p.to)),
            Some(Ok(p)) => self.v.push_ask = Some((root, p)),
            Some(Err(e)) => said = Some(said.map_or(e.clone(), |s| format!("{s}. Not pushed: {e}"))),
            None => {}
        }
        if let Some(t) = said {
            self.v.toast(t, ctx);
        }
    }

    /// A shell for the tool window, in `cwd`. It carries no CLAUDE_SESSIONS_TAB: a claude started in it isn't the tab's.
    fn new_shell(&mut self, ctx: &egui::Context, cwd: String) -> Option<Pane> {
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
    fn add_shell(&mut self, ctx: &egui::Context, i: usize) {
        let dir = self.m.shell_dir(i);
        if let Some(p) = self.new_shell(ctx, dir) {
            let t = &mut self.m.tabs[i];
            t.shells.add(p);
            t.tools.set(Tool::Terminal, true);
            t.in_shell = true;
        }
    }

    /// Shell `id` leaves its tab's tool window, which goes with its last one.
    fn close_shell(&mut self, id: u64) {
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
    fn shrink_tool(&mut self, i: usize) {
        if let Some(t) = self.m.tabs.get_mut(i) {
            t.tools.max = None;
        }
    }

    fn end_shell(&mut self, p: Pane) {
        if let (Some(k), Some(sid)) = (*self.m.keeper.get(), p.sid) {
            k.close(sid);
        }
        // inside the app: dropping it hangs the shell up
    }

    /// Tab `i` started again on `account`, in two steps so two claudes never write one transcript: here its claude is
    /// asked to end (as closing does) and the tab waits, showing it; `finish_reopens` (tick) resumes the session in the
    /// same place of the list once the terminal has exited, selection kept. False: not started.
    fn reopen(&mut self, ctx: &egui::Context, i: usize, account: Account) -> bool {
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
    fn finish_reopens(&mut self, ctx: &egui::Context) {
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
    fn request_reopen(&mut self, ctx: &egui::Context, i: usize, account: Account) {
        let Some(t) = self.m.tabs.get(i) else { return };
        if t.session.is_some() && t.at_stake().is_some() && !self.m.demo {
            self.v.reopen_ask = Some((t.id, account));
        } else {
            self.reopen(ctx, i, account);
        }
    }

    /// The tabs on the machine's token that started before it changed, reopened on it: not those Claude is working in
    /// (an idle one may hold a typed draft too, so this runs only on a click), which are named in the toast.
    fn reopen_stale(&mut self, ctx: &egui::Context) {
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
    fn start_switch(&mut self, ctx: &egui::Context, name: Option<String>) {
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
    fn add_token(&mut self, ctx: &egui::Context, name: String, token: String) {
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
    fn poll_switch(&mut self, ctx: &egui::Context) {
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

    /// Close a tab, asking first when Claude is working in it (closing stops it mid-turn)
    fn request_close(&mut self, i: usize) {
        let Some(t) = self.m.tabs.get(i) else { return };
        // Claude mid-turn, or background work (a server, a training run, agents) the tab's processes carry
        if t.would_end().is_some() && !self.m.demo {
            self.v.close_ask = Some(t.id);
        } else {
            self.close(i);
        }
    }

    fn close(&mut self, i: usize) {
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
    fn end_shells(&mut self, mut t: Tab) {
        let shells = std::mem::take(&mut t.shells);
        for sid in shells.panes().iter().filter_map(|p| p.sid) {
            if let Some(k) = *self.m.keeper.get() {
                k.close(sid);
            }
        }
    }

    /// A tab kept by the keeper ends when the keeper hangs it up: dropping the terminal only lets go of it.
    fn hang_up(&mut self, i: usize) {
        if let (Some(k), Some(sid)) = (*self.m.keeper.get(), self.m.tabs.get(i).and_then(|t| t.sid)) {
            k.close(sid);
        }
    }

    /// Takes a session the app before left with the keeper back into a tab, with the screen and state it
    /// saved when it restarted (none after a crash: the program redraws, the hooks tell the state again).
    /// `kept`: what else the keeper held; the tab's shells are taken out of it.
    fn take_back(&mut self, ctx: &egui::Context, a: crate::ptyd::Adopted, mut saved: Option<Saved>, kept_shells: &mut Vec<crate::ptyd::Adopted>) {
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
    fn window_back(&mut self, ctx: &egui::Context, i: usize, window: SavedWindow, kept: &mut Vec<crate::ptyd::Adopted>) {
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

    /// Restart into the new build, the sessions kept: each tab's screen and state are saved for the new app,
    /// the window closes, and main() asks the keeper to keep the sessions and runs the new binary.
    fn restart(&mut self, ctx: &egui::Context) {
        if let Some(busy) = self.m.git_writes() {
            return self.v.toast(format!("Git is still at work: {busy} Restart when it's done"), ctx);
        }
        for t in &mut self.m.tabs {
            let Some(sid) = t.sid else { continue };
            // nothing read after the snapshot may be lost: the new app reads on from where this one stopped
            t.term.stop_reading();
            let (cols, lines, screen) = t.term.snapshot();
            let kept = Kept {
                cwd: t.cwd.clone(),
                session: t.session.clone(),
                state: t.state,
                attention: t.attention,
                failed: t.failed,
                started: t.started,
                claude_seen: t.claude_seen,
                bg: t.bg.clone(),
                crons: t.crons,
                changed_ms: t.changed_ms,
            };
            let snap = crate::ptyd::Snapshot { cols, lines, title: t.term.title.clone(), tab: serde_json::to_value(kept).unwrap_or_default() };
            crate::ptyd::save_snapshot(sid, &snap, &screen);
        }
        for p in self.m.tabs.iter_mut().flat_map(|t| t.shells.panes_mut()) {
            let Some(sid) = p.sid else { continue };
            p.term.stop_reading();
            let (cols, lines, screen) = p.term.snapshot();
            crate::ptyd::save_snapshot(sid, &crate::ptyd::Snapshot { cols, lines, title: p.term.title.clone(), tab: Default::default() }, &screen);
        }
        self.save_tabs();
        crate::ptyd::RESTART.store(true, std::sync::atomic::Ordering::Relaxed);
        self.leave();
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    /// Answering "No, exit" to Claude's trust question ends claude before its session starts and leaves
    /// a bare shell in the tab: close such tabs. Only when claude has exited without a SessionStart AND
    /// said the folder isn't trusted; any other early exit (bad id, crash) keeps the tab so its error stays readable.
    fn close_untrusted(&mut self, ctx: &egui::Context) {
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

    fn hook_events(&mut self, ctx: &egui::Context) {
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

    fn apply(&mut self, ctx: &egui::Context, acts: Vec<Act>) {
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

    // ------------------------------------------------------------ demo (screenshots, CSA_DEMO)

    fn demo_tabs(&mut self, ctx: &egui::Context) {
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

// ---------------------------------------------------------------- drawing helpers

/// A log row's status dot: its colour, what it means, filled or a ring (None: no dot, a message typed mid-turn).
/// `current`: the row Claude's replies go to now; `state`: its session's tab (None: no tab open for it).
fn log_status(r: &cs::log::Row, current: bool, state: Option<State>, pal: &Palette) -> Option<(Color32, &'static str, bool)> {
    if r.kind == cs::log::Kind::MidTurn {
        return None;
    }
    // a turn no prompt started (a task finished, a wakeup) answers into the last row, interrupted or not
    Some(match (current, state) {
        (true, Some(State::Running)) => (pal.run, "Running", true),
        (true, Some(State::Background)) => (pal.bg_work, "Claude's agents or a scheduled wakeup are still working", true),
        _ if r.interrupted => (pal.danger, "Interrupted", true),
        _ if r.reply.is_some() => (pal.fg_muted, "Answered", true),
        _ => (pal.fg_muted, "No reply", false),
    })
}

/// A log row's mark: #N for a request, + for a message typed mid-turn, ! for a `! command`, – for replies that
/// came before any request
fn log_mark(r: &cs::log::Row, pal: &Palette) -> (String, Color32) {
    match r.kind {
        cs::log::Kind::Ask if r.n == 0 => ("–".into(), pal.fg_dim),
        cs::log::Kind::Ask => (format!("#{}", r.n), pal.fg_strong),
        cs::log::Kind::MidTurn => ("+".into(), pal.accent),
        cs::log::Kind::Bang => ("!".into(), pal.accent),
    }
}

pub(crate) fn log_dot(ui: &mut egui::Ui, rect: Rect, c: Color32, filled: bool) {
    if filled {
        ui.painter().circle_filled(rect.center(), 4.0, c);
    } else {
        ui.painter().circle_stroke(rect.center(), 3.5, Stroke::new(1.2, c));
    }
}

/// One row of the log, LOG_ROW_H tall: mark and time, status dot, the request, under it the first line of
/// the reply. Returns true when its View more was clicked.
fn log_row(ui: &mut egui::Ui, r: &cs::log::Row, status: Option<(Color32, &str, bool)>, today: jiff::civil::Date, pal: &Palette) -> bool {
    let mut more_clicked = false;
    // the time alone today, with its date (dd/mm) on earlier days
    let shown = r.ts.parse::<jiff::Timestamp>()
        .map(|t| t.to_zoned_datetime(jiff::tz::TimeZone::system()))
        .map(|t| t.strftime(if t.date() == today { "%H:%M" } else { "%d/%m %H:%M" }).to_string())
        .unwrap_or_default();
    let (mark, col) = log_mark(r, pal);
    let text_col = if r.kind == cs::log::Kind::Ask { pal.fg_strong } else { pal.fg };
    ui.allocate_ui_with_layout(vec2(ui.available_width(), LOG_ROW_H), egui::Layout::left_to_right(egui::Align::Min), |ui| {
        ui.set_min_height(LOG_ROW_H);
        ui.spacing_mut().item_spacing = vec2(8.0, 2.0);
        ui.allocate_ui_with_layout(vec2(76.0, LOG_ROW_H), egui::Layout::top_down(egui::Align::Max), |ui| {
            ui.set_width(76.0);
            ui.label(egui::RichText::new(mark).size(12.5).color(col));
            ui.label(egui::RichText::new(shown).size(11.0).color(pal.fg_dim));
        });
        let (dot, dot_resp) = ui.allocate_exact_size(vec2(10.0, 16.0), Sense::hover());
        if let Some((c, what, filled)) = status {
            log_dot(ui, dot, c, filled);
            dot_resp.on_hover_text(what);
        }
        // "View more" where the two lines may not show it all: a reply of several lines, a long request or reply
        let long = |t: &str| t.chars().count() > 80;
        let more = r.reply_full.as_deref().is_some_and(|f| f.lines().filter(|l| !l.trim().is_empty()).nth(1).is_some())
            || long(&r.text)
            || r.reply.as_deref().is_some_and(long);
        let w = ui.available_width() - if more { 76.0 } else { 0.0 };
        ui.allocate_ui_with_layout(vec2(w, LOG_ROW_H), egui::Layout::top_down(egui::Align::Min), |ui| {
            ui.set_width(w);
            // a `! command` in the terminal's font, as typed
            let label = egui::RichText::new(&r.text).size(12.5).color(text_col);
            ui.add(egui::Label::new(if r.kind == cs::log::Kind::Bang { label.monospace() } else { label }).truncate());
            if let Some(line) = &r.reply {
                ui.add(egui::Label::new(egui::RichText::new(format!("→ {line}")).size(12.0).color(pal.fg_muted)).truncate());
            }
        });
        if more {
            let link = egui::Label::new(egui::RichText::new("View more").size(12.0).color(pal.accent)).sense(Sense::click());
            more_clicked = ui.add(link).on_hover_cursor(egui::CursorIcon::PointingHand).clicked();
        }
    });
    more_clicked
}

fn log_frame(pal: &Palette) -> egui::Frame {
    egui::Frame::new().fill(pal.bg_main).inner_margin(egui::Margin { left: 14, right: 14, top: 12, bottom: 10 })
}

/// The log, in place of its tab's terminal (`title`, `state`: that tab's): every request with its mark, time and
/// status dot, under it the first line of Claude's last reply; the messages typed mid-turn (+) and the `! commands`
/// run (!). Follows the file (polls once a second); opens at the latest. "View more" shows a row whole in a popup.
/// Returns true when it closes: Close, or Esc while its View more popup is closed and nothing else held Esc
/// (`esc_free`: a focused field, a menu, a dialog, as the last frame ended). Esc closes it once released: while held,
/// its repeats would go to the terminal that comes back, and interrupt Claude.
fn log_list(ui: &mut egui::Ui, v: &mut LogView, title: &str, state: Option<State>, pal: &Palette, esc_free: bool) -> bool {
    v.poll();
    let mut close = esc_release(ui, &mut v.esc_armed, esc_free && v.detail.is_none());
    let current = v.log.current();
    let n = v.log.requests();
    let sub = if !v.loaded { "Reading the session file…".to_string() } else { format!("{n} request{} · newest at the bottom", if n == 1 { "" } else { "s" }) };
    ui.label(egui::RichText::new(format!("Log · {title}")).size(15.0).color(pal.fg_strong));
    ui.label(egui::RichText::new(sub).size(12.0).color(pal.fg_muted));
    if let Some(err) = &v.err {
        ui.label(egui::RichText::new(err).color(pal.danger));
    }
    ui.add_space(6.0);
    let gap = 8.0;
    ui.spacing_mut().item_spacing.y = gap;
    let mut area = egui::ScrollArea::vertical().max_height(ui.available_height() - 34.0).stick_to_bottom(true).auto_shrink([false, false]);
    if v.to_end && v.loaded && !v.log.rows.is_empty() {
        area = area.vertical_scroll_offset(v.log.rows.len() as f32 * (LOG_ROW_H + gap));
        v.to_end = false;
    }
    let today = jiff::ZonedDateTime::now().date();
    let mut clicked = None;
    area.show_rows(ui, LOG_ROW_H, v.log.rows.len(), |ui, range| {
        for i in range {
            let r = &v.log.rows[i];
            if log_row(ui, r, log_status(r, Some(i) == current, state, pal), today, pal) {
                clicked = Some(i);
            }
        }
    });
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        for (c, what, filled) in [(pal.run, "running", true), (pal.bg_work, "agents working", true), (pal.fg_muted, "answered", true), (pal.danger, "interrupted", true), (pal.fg_muted, "no reply", false)] {
            let (r, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
            log_dot(ui, r, c, filled);
            ui.label(egui::RichText::new(what).size(11.5).color(pal.fg_dim));
            ui.add_space(4.0);
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            close |= ui.add(plain(pal, "Close")).on_hover_text("Back to the terminal (Esc)").clicked();
        });
    });
    if let Some(i) = clicked {
        (v.detail, v.detail_top) = (Some(i), true);
    }
    close
}

/// Esc for a view in place of the terminal (the log, a task): it closes on an Esc pressed and released with nothing else
/// holding Esc in between (`free`: no popup of its own, and nothing else held Esc as the last frame ended), and the
/// window focused throughout. A popup, a menu or a dialog that came during the hold, and took its repeats, keeps it; a
/// release after the window lost focus (lost, faked by X11 as it leaves, or another app's key) closes nothing. On the
/// release, never the press: a held Esc's repeats would reach the terminal back in its place, and interrupt Claude.
pub(crate) fn esc_release(ui: &egui::Ui, armed: &mut bool, free: bool) -> bool {
    if !free {
        *armed = false;
    }
    // in order: a frame can hold one Esc's release and the next one's press, and closes only with Esc up
    let mut close = false;
    ui.input(|i| {
        for e in &i.events {
            match e {
                egui::Event::Key { key: Key::Escape, pressed: true, repeat: false, .. } => (*armed, close) = (free, false),
                egui::Event::Key { key: Key::Escape, pressed: false, .. } => close = std::mem::take(armed),
                egui::Event::WindowFocused(false) => *armed = false,
                _ => {}
            }
        }
    });
    close
}

/// "View more": one row whole, the request and Claude's last reply to it, selectable, in a popup over the log.
/// Esc, Close or a click beside it closes it.
fn log_detail(ctx: &egui::Context, v: &mut LogView, title: &str, pal: &Palette) {
    let top = std::mem::take(&mut v.detail_top);
    let Some(r) = v.detail.and_then(|i| v.log.rows.get(i)) else { return };
    let screen = ctx.content_rect();
    let (w, h) = ((screen.width() - 120.0).clamp(320.0, 820.0), (screen.height() - 140.0).clamp(220.0, 700.0));
    let mut close = false;
    let resp = egui::Modal::new(egui::Id::unique("log-detail")).show(ctx, |ui| {
        ui.set_width(w);
        ui.horizontal(|ui| {
            let (mark, col) = log_mark(r, pal);
            ui.label(egui::RichText::new(mark).size(14.0).color(col));
            ui.label(egui::RichText::new(cs::local(&Some(r.ts.clone()))).size(12.0).color(pal.fg_muted));
            ui.label(egui::RichText::new(title).size(12.0).color(pal.fg_dim));
        });
        ui.add_space(6.0);
        let mut area = egui::ScrollArea::vertical().max_height(h - 80.0).auto_shrink([false, true]);
        if top {
            area = area.vertical_scroll_offset(0.0);
            v.md = Md::default();
        }
        area.show(ui, |ui| {
            let text = egui::RichText::new(&r.text).size(13.5).color(pal.fg_strong);
            ui.add(egui::Label::new(if r.kind == cs::log::Kind::Bang { text.monospace() } else { text }).wrap().selectable(true));
            if let Some(full) = &r.reply_full {
                ui.add_space(10.0);
                egui::Frame::new().fill(pal.bg_side).corner_radius(6).inner_margin(10).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    v.md.reply(ui, "log reply", full, 13.0, pal);
                });
            }
        });
        ui.add_space(8.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            close = ui.add(plain(pal, "Close")).clicked();
            if let Some(full) = &r.reply_full && ui.add(plain(pal, "Copy reply")).on_hover_text("As Claude wrote it, in markdown").clicked() {
                ui.ctx().copy_text(full.clone());
            }
        });
    });
    if close || resp.should_close() {
        v.detail = None;
    }
}

/// used of total, %
fn share(used: u64, total: u64) -> f32 {
    if total == 0 { 0.0 } else { (used as f64 / total as f64 * 100.0) as f32 }
}

/// a load's color: calm, getting busy (60%), near the limit (85%)
fn load_color(pal: &Palette, pct: f32) -> Color32 {
    if pct >= 85.0 {
        pal.danger
    } else if pct >= 60.0 {
        pal.wait
    } else {
        pal.accent
    }
}

/// a temperature's color: normal, warm (80°C), hot (90°C)
fn temp_color(pal: &Palette, c: f32) -> Color32 {
    if c >= 90.0 {
        pal.danger
    } else if c >= 80.0 {
        pal.wait
    } else {
        pal.fg_muted
    }
}

/// A title cut to 32 characters, for messages
fn short(t: &str) -> String {
    if t.chars().count() > 32 { t.chars().take(31).collect::<String>() + "…" } else { t.to_string() }
}

/// Bytes as "0.4 MB", "216 MB"
fn mb(bytes: u64) -> String {
    let m = bytes as f64 / 1e6;
    if m < 10.0 { format!("{m:.1} MB") } else { format!("{m:.0} MB") }
}

fn elided(ui: &egui::Ui, text: &str, font: FontId, color: Color32, max_w: f32) -> Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::single_section(text.to_string(), egui::TextFormat::simple(font, color));
    job.wrap.max_width = max_w.max(10.0);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    job.wrap.overflow_character = Some('…');
    ui.fonts_mut(|f| f.layout_job(job))
}

/// A row of the Clean up dialog: a check box (`on`; None: none, for a session that can't be picked or the trash's
/// rows), the title, under it `sub`, and `right` at its right. A click anywhere on it toggles the box.
fn pick_row(ui: &mut egui::Ui, pal: &Palette, on: Option<bool>, title: &str, sub: &str, right: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 46.0), if on.is_some() { Sense::click() } else { Sense::hover() });
    let resp = resp.on_hover_cursor(if on.is_some() { egui::CursorIcon::PointingHand } else { egui::CursorIcon::Default });
    let p = ui.painter();
    if resp.hovered() {
        p.rect_filled(rect.shrink2(vec2(0.0, 2.0)), 6.0, Color32::from_white_alpha(8));
    }
    let mut x = rect.left() + 8.0;
    if let Some(on) = on {
        let b = Rect::from_center_size(pos2(x + 8.0, rect.center().y), vec2(16.0, 16.0));
        if on {
            p.rect_filled(b, 4.0, pal.accent);
            p.line(vec![b.left_center() + vec2(3.5, 0.5), b.center_bottom() + vec2(-1.0, -4.0), b.right_top() + vec2(-3.5, 4.0)], Stroke::new(2.0, Color32::WHITE));
        } else {
            p.rect_stroke(b, 4.0, Stroke::new(1.2, pal.fg_dim), egui::StrokeKind::Inside);
        }
        x += 28.0;
    }
    let rg = elided(ui, right, FontId::proportional(12.0), pal.fg_dim, 200.0);
    let rw = if right.is_empty() { 96.0 } else { rg.size().x + 16.0 };
    p.galley(pos2(rect.right() - 8.0 - rg.size().x, rect.center().y - rg.size().y / 2.0), rg, pal.fg_dim);
    let w = rect.right() - rw - x;
    let tcol = if on == Some(false) || on.is_none() { pal.fg } else { pal.fg_strong };
    let tg = elided(ui, title, FontId::proportional(13.5), tcol, w);
    p.galley(pos2(x, rect.top() + 6.0), tg, tcol);
    let sg = elided(ui, sub, FontId::proportional(12.0), pal.fg_dim, w);
    p.galley(pos2(x, rect.top() + 25.0), sg, pal.fg_dim);
    resp
}

/// A dialog's action button (Quit, Delete, Add, Open…): white text on a solid green, darker under the pointer.
/// Add it to `ui` right away: the pointer is read from the last frame's response of the next widget there, as egui
/// itself styles a button (a set fill replaces egui's hover look).
pub(crate) fn cta(ui: &egui::Ui, pal: &Palette, text: impl Into<String>) -> egui::Button<'static> {
    let over = ui.ctx().read_response(ui.next_auto_id()).is_some_and(|r| r.hovered());
    let fill = if over { pal.cta_hover } else { pal.cta };
    egui::Button::new(egui::RichText::new(text).color(Color32::WHITE)).fill(fill).stroke(Stroke::new(1.0, fill))
}

/// A dialog's other buttons beside cta() (Cancel, Close, Browse…), and the Close of the icon picker, the log and a sub
/// task's view: the usual look with a grey border.
pub(crate) fn plain(pal: &Palette, text: impl Into<String>) -> egui::Button<'static> {
    egui::Button::new(text.into()).stroke(Stroke::new(1.0, pal.guide))
}

/// What Enter (and Space) does in a `confirm`.
enum Enter {
    Confirms,
    /// keeps things as they are
    Cancels,
    /// it comes up by itself, maybe while the person is typing to Claude
    Nothing,
}

/// A confirmation: title, body, a muted hint, then Cancel and the action. Some(true) = confirmed, Some(false) =
/// cancelled (Cancel, Esc, a click outside), None = still open.
#[allow(clippy::too_many_arguments)]
fn confirm(ctx: &egui::Context, pal: &Palette, id: &str, title: &str, body: &str, hint: &str, action: &str, enter: Enter) -> Option<bool> {
    let mut answer = None;
    let resp = egui::Modal::new(egui::Id::unique(("confirm", id))).show(ctx, |ui| {
        ui.set_width(420.0);
        let head = ui.add(egui::Label::new(egui::RichText::new(title).size(15.0).color(pal.fg_strong)).sense(Sense::focusable_noninteractive()));
        ui.add_space(4.0);
        ui.label(egui::RichText::new(body).color(pal.fg));
        ui.label(egui::RichText::new(hint).size(12.0).color(pal.fg_muted));
        ui.add_space(10.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let go = ui.add(cta(ui, pal, action).min_size(vec2(72.0, 26.0)));
            let cancel = ui.add(plain(pal, "Cancel").min_size(vec2(72.0, 26.0)));
            // something in it holds the keyboard focus: the terminal under the dialog gets no keys
            match enter {
                Enter::Confirms => go.request_focus(),
                Enter::Cancels => cancel.request_focus(),
                // until Tab goes to a button
                Enter::Nothing if go.has_focus() || cancel.has_focus() || head.has_focus() => {}
                Enter::Nothing => head.request_focus(),
            }
            if go.clicked() {
                answer = Some(true);
            }
            if cancel.clicked() {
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

/// A trash can (the Delete button of a recent session), drawn in a 24-unit grid like paint_icon
fn paint_trash(p: &egui::Painter, r: Rect, col: Color32) {
    let u = r.width() / 24.0;
    let at = |x: f32, y: f32| pos2(r.left() + x * u, r.top() + y * u);
    let s = Stroke::new(1.5, col);
    p.line_segment([at(6.0, 8.0), at(18.0, 8.0)], s);
    p.line(vec![at(10.0, 8.0), at(10.5, 6.0), at(13.5, 6.0), at(14.0, 8.0)], s);
    p.line(vec![at(7.5, 8.0), at(8.5, 18.5), at(15.5, 18.5), at(16.5, 8.0)], s);
    p.line_segment([at(10.6, 11.0), at(10.9, 16.0)], s);
    p.line_segment([at(13.4, 11.0), at(13.1, 16.0)], s);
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
    /// line 1, left of the status: background jobs still running ("1 job")
    jobs: Option<String>,
    /// line 2, right: context size when worth showing
    /// context tokens and the session's auto-compact window
    ctx: Option<(u64, u64)>,
    /// shown on hover only (Alt+N)
    chip: Option<String>,
    /// a recent session's id: a Delete button on hover
    del: Option<&'a str>,
    /// line 2, right: the transcript's size, bytes, when big enough to matter
    size: Option<u64>,
    selected: bool,
    dim: bool,
}

impl App {

    // ------------------------------------------------------------ panels

    /// While a tab's claude starts (seconds for a long session), a spinner line where its output will begin,
    /// as a Node CLI shows while it works, instead of an empty black terminal. Keys typed meanwhile still go
    /// to the terminal; the line goes as soon as anything is drawn.
    fn loading(&self, ui: &egui::Ui, rect: Rect, t: &Tab, font: &FontId) {
        const DOTS: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
        let now = term::clock();
        let p = ui.painter_at(rect);
        // over the whole terminal: the cursor block isn't drawn at the line's start
        p.rect_filled(rect, 0.0, self.m.tpal.bg);
        let what = match &t.session {
            _ if t.reopening.is_some() => {
                let to = t.reopening.as_ref().map_or(String::new(), |r| tokens::label_of(&r.account, &self.m.tokens));
                format!("Reopening {} on {to}", self.m.tab_title(t))
            }
            Some(_) => format!("Resuming {}", self.m.tab_title(t)),
            None => "Starting Claude Code".to_string(),
        };
        let mut details = vec![cs::tilde(&t.cwd)];
        if let Some(i) = self.m.info(&t.session).filter(|i| i.ctx > 0) {
            details.push(format!("{}k tokens", (i.ctx + 500) / 1000));
        }
        let secs = (now - t.opened).max(0.0);
        if secs >= 1.0 {
            details.push(format!("{}s", secs as u64));
        }
        let (cw, lh) = ui.fonts_mut(|f| (f.glyph_width(font, 'M'), f.row_height(font)));
        let origin = (rect.min + vec2(term::PAD, term::PAD)).round_to_pixels(ui.pixels_per_point());
        // the spinner: the "dots" frames of Node's cli-spinners, drawn as dots on whole pixels (fonts draw braille
        // small and high). Braille bits 0–2 are the left column top to bottom, 3–5 the right one.
        let bits = DOTS[(now * 12.5) as usize % DOTS.len()] as u32 - 0x2800;
        let ppp = ui.pixels_per_point();
        let px = |v: f32| (v * ppp).floor() / ppp + 0.5 / ppp;
        let step = ((lh * 0.27 * ppp).round() / ppp).max(4.0 / ppp);
        let center = pos2(px(origin.x + cw * 0.5), px(origin.y + lh * 0.5));
        for bit in (0..6).filter(|b| bits & (1 << b) != 0) {
            let (col, row) = ((bit / 3) as f32, (bit % 3) as f32);
            p.circle_filled(center + vec2((col - 0.5) * step, (row - 1.0) * step), step * 0.36, self.m.pal.accent);
        }
        let fmt = |c: Color32| egui::TextFormat { font_id: font.clone(), color: c, ..Default::default() };
        let mut job = egui::text::LayoutJob::default();
        job.append(&what, 0.0, fmt(self.m.tpal.fg));
        job.append(&format!("\n{}", details.join(" · ")), 0.0, fmt(self.m.pal.fg_dim));
        let left = 2.0 * cw;
        job.wrap = egui::text::TextWrapping { max_width: rect.width() - 2.0 * term::PAD - left, max_rows: 2, break_anywhere: true, overflow_character: Some('…') };
        p.galley(origin + vec2(left, 0.0), ui.painter().layout_job(job), self.m.tpal.fg);
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(80));
    }

}

impl App {
    /// Show the "Quit?" dialog, bringing the window back if it is minimized or behind others
    /// Tabs whose Claude is working or whose background jobs run: quitting would stop them.
    fn running(&self) -> usize {
        if self.m.demo { 0 } else { self.m.tabs.iter().filter(|t| t.would_end().is_some()).count() + usize::from(self.m.git_writes().is_some()) }
    }

    /// The app may end now: what is being written is kept for the next one.
    fn leave(&mut self) {
        self.v.save_ui();
        self.m.allow_quit = true;
    }

    /// The tray's Quit or Ctrl+Shift+Q: the app ends (closing the window only hides it), asking first while
    /// anything would stop.
    fn quit_for_real(&mut self, ctx: &egui::Context) {
        if self.running() > 0 {
            self.ask_quit(ctx);
        } else {
            self.leave();
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    /// The window was closed to the tray (rather than quit).
    pub fn hidden(&self) -> bool {
        self.m.hiding
    }

    /// Into a new window (the one before was closed to the tray): what belonged to the old one (fonts, the
    /// theme, laid-out rows) is set up again.
    pub fn attach(&mut self, cc: &eframe::CreationContext<'_>) {
        let ctx = &cc.egui_ctx;
        theme::install_fonts(ctx, self.m.font.as_deref());
        egui_extras::install_image_loaders(ctx);
        theme::apply(ctx, &self.m.pal);
        crate::tray::set_window(Some(ctx));
        for t in &mut self.m.tabs {
            t.term.rebind(Some(ctx));
            for p in t.shells.panes_mut() {
                p.term.rebind(Some(ctx));
                p.term.focus_next = false;
            }
        }
        self.m.hiding = false;
        self.v.refocus_terminal();
    }

    /// With the window closed to the tray, the app goes on without one: hook events, desktop notifications,
    /// the tray's dot for tabs that wait. Returns when asked back (the tray, a second start, a clicked
    /// notification): true to make the window again, false to quit.
    pub fn wait_hidden(&mut self) -> bool {
        // the log (or a task) went with the window; it doesn't come back with it
        self.v.drop_panes();
        // what the window held (its GPU device, egui's caches) is free now
        crate::mem::give_back();
        crate::tray::set_window(None);
        for t in &mut self.m.tabs {
            t.term.rebind(None);
            t.term.set_shown(false);
            for p in t.shells.panes_mut() {
                p.term.rebind(None);
                p.term.set_shown(false);
            }
        }
        // stands in for the window's: what is sent to it (repaints, viewport commands) goes nowhere
        let ctx = egui::Context::default();
        loop {
            match crate::tray::wait(std::time::Duration::from_millis(500)) {
                Some(crate::tray::Ask::Show) => return true,
                Some(crate::tray::Ask::Quit) if self.running() == 0 => {
                    self.leave();
                    return false;
                }
                // Claude is working somewhere: ask in the window
                Some(crate::tray::Ask::Quit) => {
                    self.v.quit_ask = true;
                    return true;
                }
                None => self.tick(&ctx),
            }
        }
    }

    fn ask_quit(&mut self, ctx: &egui::Context) {
        self.v.quit_ask = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        ctx.request_repaint();
    }

    /// A fresh Clean up dialog: what is busy and what is in the trash, read once now
    fn cleanup_for(&self) -> Cleanup {
        Cleanup {
            trash_tab: false,
            picked: HashSet::new(),
            by_size: false,
            busy: cs::busy(&self.m.out.places.claude, &self.m.sessions),
            trash: cs::trash::list(&self.m.out.places),
            empty_ask: false,
        }
    }

    /// Moves sessions to the trash (cs::trash), those nothing uses (cs::busy, asked again now), and offers to undo it.
    fn trash(&mut self, list: Vec<Info>, ctx: &egui::Context) {
        if self.m.demo {
            self.v.toast("Demo: nothing deleted".into(), ctx);
            return;
        }
        let busy = cs::busy(&self.m.out.places.claude, &self.m.sessions);
        let now = jiff::Timestamp::now().as_second() as u64;
        let (mut done, mut failed) = (vec![], vec![]);
        for s in &list {
            let title = cs::title(s);
            let why = busy.get(&s.id).copied().or(self.m.tabs.iter().any(|t| t.session.as_deref() == Some(&s.id)).then_some("it is open here"));
            match why.map(String::from).map_or_else(|| cs::trash::delete(&self.m.out.places, s, &title, now).map_err(|e| e.to_string()), Err) {
                Ok(e) => done.push(e),
                Err(e) => failed.push(format!("“{}”: {e}", short(&title))),
            }
        }
        let gone: HashSet<&str> = done.iter().map(|e| e.id.as_str()).collect();
        self.m.sessions.retain(|s| !gone.contains(s.id.as_str()));
        // a scan already under way read the folders before: its list would bring the rows back
        *self.m.scanning.get() = None;
        self.m.last_scan = -100.0;
        if !failed.is_empty() {
            self.v.toast(format!("Not deleted: {}", failed.join(" · ")), ctx);
        }
        if !done.is_empty() {
            self.v.undo = Some((done, term::clock()));
        }
    }

    /// Puts deleted sessions back (the Undo, the trash's Restore); the next scan lists them again.
    fn restore(&mut self, entries: Vec<cs::trash::Entry>, ctx: &egui::Context) {
        if self.m.demo {
            self.v.toast("Demo: nothing restored".into(), ctx);
            return;
        }
        let failed: Vec<String> = entries.iter().filter_map(|e| cs::trash::restore(e).err().map(|err| format!("“{}”: {err}", short(&e.title)))).collect();
        if failed.is_empty() {
            let what = if entries.len() == 1 { format!("“{}”", short(&entries[0].title)) } else { format!("{} sessions", entries.len()) };
            self.v.toast(format!("Restored {what}"), ctx);
        } else {
            self.v.toast(format!("Not restored: {}", failed.join(" · ")), ctx);
        }
        *self.m.scanning.get() = None;
        self.m.last_scan = -100.0;
    }

    /// The Clean up dialog's trash, read again after a Restore or Empty.
    fn refresh_cleanup_trash(&mut self) {
        if let Some(c) = &mut self.v.cleanup {
            c.trash = cs::trash::list(&self.m.out.places);
        }
    }

    /// A session deleted once confirmed. In an open tab: the tab closes, and tick() moves it to the trash once its
    /// claude is gone (its registry entry may go before its last write) and nothing else has it open.
    fn delete_now(&mut self, id: String, tab: Option<u64>, ctx: &egui::Context) {
        let Some(s) = self.m.sessions.iter().find(|s| s.id == id).cloned() else { return };
        match tab {
            Some(t) => {
                // its tab closed meanwhile: nothing deleted, as the confirmation said the tab closes first
                let Some(i) = self.m.tabs.iter().position(|x| x.id == t) else { return };
                let path = s.path.clone();
                let claude = self.m.claudes.iter().find(|(_, p)| **p == path).and_then(|(&pid, _)| Some((pid, crate::sysmon::start_of(pid)?)));
                self.close(i);
                self.m.close_then_delete.push((id, term::clock(), claude));
            }
            None => self.trash(vec![s], ctx),
        }
    }

    /// The selected tab's terminal (or a hint with no tab), and files dropped on it pasted as their paths.
    fn term_panel(&mut self, ui: &mut egui::Ui, pal: &Palette, acts: &mut Vec<Act>) {
        egui::CentralPanel::default().frame(egui::Frame::new().fill(self.m.tpal.bg)).show(ui, |ui| {
            let font = theme::mono(self.m.term_font);
            let bold = theme::mono_bold(self.m.term_font);
            match self.v.sel {
                Some(s) if s < self.m.tabs.len() => {
                    let tpal = &self.m.tpal;
                    let r = self.m.tabs[s].term.ui(ui, &font, &bold, tpal, self.m.term_thicken);
                    self.v.claude_focus = r.has_focus();
                    if r.has_focus() {
                        self.v.shell_focus = None; // it took it from a shell drawn before it in this frame
                    }
                    if let Some(name) = self.m.tabs[s].term.take_page() {
                        acts.push(Act::Page(self.m.tabs[s].id, name, None));
                    }
                    let rect = r.rect;
                    if !self.m.tabs[s].loaded || self.m.tabs[s].reopening.is_some() {
                        self.loading(ui, rect, &self.m.tabs[s], &font);
                    }
                }
                _ => {
                    let r = ui.max_rect();
                    ui.painter().text(r.center(), Align2::CENTER_CENTER, k("Pick a session on the left, or Ctrl+Shift+T for a new one"), FontId::proportional(14.0), pal.fg_dim);
                }
            }
        });
    }

}

impl App {
    /// The frame's drawing, lent the model (shared) and the view.
    fn d(&mut self) -> Draw<'_> {
        Draw { m: &self.m, v: &mut self.v }
    }

    /// The tabs over the terminal while a file is open beside it: Claude's, and the file's.
    fn beside_strip(&mut self, ui: &mut egui::Ui, id: u64, pal: &Palette) {
        let Some(b) = self.v.beside.get_mut(&id) else { return };
        let (was, mut close) = (b.front, false);
        egui::Panel::top("beside tabs").exact_size(32.0).show_separator_line(false).frame(egui::Frame::new().fill(pal.bg_title).stroke(Stroke::new(1.0, pal.border))).show(ui, |ui| close = beside::strip(ui, b, pal));
        let front = b.front;
        if close {
            self.v.beside.remove(&id);
        }
        if was && (close || !front) {
            self.v.refocus_terminal();
        } else if front && !was {
            ui.memory_mut(|m| m.stop_text_input()); // Claude's terminal isn't drawn: Esc is the file's
        }
    }

    /// What the selected tab has open beside Claude: Git, its shells, or the one over the other.
    fn tool_windows(&mut self, ui: &mut egui::Ui, tools: Tools, acts: &mut Vec<Act>) {
        let area = ui.max_rect();
        let both = tools.shown(Tool::Git) && tools.shown(Tool::Terminal);
        let y = area.top() + toolwin::upper(self.v.ui.git_share, area.height());
        for tool in [Tool::Git, Tool::Terminal].into_iter().filter(|t| tools.shown(*t)) {
            let rect = match tool {
                _ if !both => area,
                Tool::Git => Rect::from_min_max(area.min, pos2(area.right(), y)),
                Tool::Terminal => Rect::from_min_max(pos2(area.left(), y + 1.0), area.max),
            };
            // ids of its own: what is typed or scrolled in one stays as the other opens and goes
            let place = egui::UiBuilder::new().max_rect(rect).scope_id(egui::Id::unique(("tool", tool)));
            ui.scope_builder(place, |ui| {
                ui.set_clip_rect(rect.intersect(ui.clip_rect()));
                self.tool_window(ui, rect, tool, acts);
            });
        }
        if both {
            self.d().tools_edge(ui, area, y);
        }
    }

    /// One of them: its header, and the tool.
    fn tool_window(&mut self, ui: &mut egui::Ui, rect: Rect, tool: Tool, acts: &mut Vec<Act>) {
        let head = Rect::from_min_size(rect.min, vec2(rect.width(), toolwin::HEADER));
        self.d().tool_header(ui, head, tool, acts);
        let mut body = Rect::from_min_max(pos2(rect.left(), head.bottom()), rect.max);
        match tool {
            Tool::Terminal => self.shells_panel(ui, body, acts),
            Tool::Git => {
                if rect.width() < gitui::SLIM {
                    let row = Rect::from_min_size(body.min, vec2(body.width(), toolwin::HEADER));
                    ui.painter().hline(row.x_range(), row.bottom() - 0.5, Stroke::new(1.0, self.m.pal.border));
                    let mut row_ui = ui.new_child(egui::UiBuilder::new().max_rect(row.shrink2(vec2(8.0, 0.0))).layout(egui::Layout::left_to_right(egui::Align::Center)));
                    self.d().git_repo(&mut row_ui, acts);
                    body.min.y = row.bottom();
                }
                self.d().git_window(ui, body, acts)
            }
        }
    }

    /// The selected tab's shown shells: like term_panel, terminals drawn with the model lent mutably.
    fn shells_panel(&mut self, ui: &mut egui::Ui, area: Rect, acts: &mut Vec<Act>) {
        let (font, bold) = (theme::mono(self.m.term_font), theme::mono_bold(self.m.term_font));
        let pal = self.m.pal;
        let Some(t) = self.v.sel.and_then(|s| self.m.tabs.get_mut(s)) else { return };
        let Some((places, bars)) = t.shells.shown().map(|g| crate::shells::rects(&g.root, area)) else { return };
        ui.painter().rect_filled(area, 0.0, self.m.tpal.bg);
        let several = places.len() > 1;
        for &(id, rect) in &places {
            let Some(p) = t.shells.get_mut(id) else { continue };
            // an id of its own: the keyboard stays with it when the panes around it change
            let place = egui::UiBuilder::new().max_rect(rect).scope_id(egui::Id::unique(("shell", id)));
            let r = ui.scope_builder(place, |ui| {
                ui.set_clip_rect(rect.intersect(ui.clip_rect()));
                p.term.ui(ui, &font, &bold, &self.m.tpal, self.m.term_thicken)
            });
            if let Some(name) = p.term.take_page() {
                acts.push(Act::Page(t.id, name, Some(p.term.cwd().unwrap_or_else(|| p.cwd.clone()))));
            }
            if r.inner.has_focus() {
                self.v.shell_focus = Some(id);
            }
        }
        for b in bars {
            let (at, _) = toolwin::bar(ui, egui::Id::unique(("shell bar", t.id, &b.path)), b.rect, b.down, &pal);
            if let Some(at) = at {
                let share = if b.down { (at - b.area.top()) / b.area.height() } else { (at - b.area.left()) / b.area.width() };
                acts.push(Act::ShellBar(t.id, b.path, share));
            }
        }
        // which of them has the keyboard
        if several && let Some((_, r)) = places.iter().find(|(id, _)| self.v.shell_focus == Some(*id)) {
            ui.painter().hline(r.x_range(), r.top() + 0.5, Stroke::new(1.0, pal.accent));
        }
    }

    /// Files dropped from the file manager → their paths, quoted, into the terminal that has the keyboard (Claude's, or
    /// a shell).
    fn file_drops(&mut self, ui: &mut egui::Ui, area: Rect, pal: &Palette) {
        let (hovering, dropped) = ui.input(|i| (!i.raw.hovered_files.is_empty(), i.raw.dropped_files.iter().map(|f| f.path().to_string_lossy().to_string()).collect::<Vec<_>>()));
        if !hovering && dropped.is_empty() {
            return;
        }
        let Some(s) = self.v.sel.filter(|&s| s < self.m.tabs.len()) else { return };
        let covered = self.v.covered(&self.m, s);
        let t = &mut self.m.tabs[s];
        let shell = t.shells.focused().map(|p| p.id).filter(|_| t.tools.shown(Tool::Terminal) && (t.in_shell || covered));
        let term = match shell.and_then(|id| t.shells.get_mut(id)) {
            Some(p) => &mut p.term,
            None if covered => return,
            None => &mut t.term,
        };
        if hovering {
            let r = area.shrink(12.0);
            ui.painter().rect_filled(r, 10.0, alpha(pal.accent, 0.14));
            ui.painter().rect_stroke(r, 10.0, Stroke::new(1.5, pal.accent), egui::StrokeKind::Inside);
            ui.painter().text(r.center(), Align2::CENTER_CENTER, "Drop to paste the path into the terminal", FontId::proportional(16.0), pal.fg_strong);
        }
        if !dropped.is_empty() {
            let quoted: Vec<String> = dropped.iter().map(|p| format!("'{}'", p.replace('\'', "'\\''"))).collect();
            term.paste(&(quoted.join(" ") + " "));
            term.focus_next = true;
        }
    }

    /// View::refocus (a dialog closed, the tray's Show) → the selected tab's terminal takes the keyboard.
    fn pass_refocus(&mut self, ctx: &egui::Context) {
        if std::mem::take(&mut self.v.refocus) && let Some(t) = self.v.sel.and_then(|s| self.m.tabs.get_mut(s)) {
            // the shell of the tool window when the keyboard was there last (or nothing else is shown), else Claude's terminal
            let shell = t.shells.focused().map(|p| p.id()).filter(|_| t.tools.shown(Tool::Terminal) && (t.in_shell || t.tools.max.is_some()));
            let shell = shell.and_then(|id| t.shells.get_mut(id));
            t.term.focus_next = shell.is_none(); // one of the two: both would leave it to the one drawn last
            if let Some(p) = shell {
                p.term.focus_next = true;
            }
            ctx.request_repaint();
        }
    }
}

impl eframe::App for App {
    /// egui's memory (the tree's width) is saved with the window; demo and test runs keep the user's untouched
    fn persist_egui_memory(&self) -> bool {
        !self.m.demo
    }

    /// Wayland (KWin's text-input-v3): egui-winit sets the IME cursor area again on every frame that had any input
    /// event, KWin answers each with an empty preedit, and that event asks for the next frame: an endless 60 fps
    /// loop (~15 % of a core with nothing on screen changing). An empty preedit means nothing while no tab is
    /// composing, so it's dropped before egui sees it; one that ends a composition still goes through.
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        #[cfg(target_os = "macos")]
        whole_notches(&mut raw_input.events);
        drop_idle_preedits(&mut raw_input.events, self.m.tabs.iter().any(|t| t.term.composing() || t.shells.panes().iter().any(|p| p.term.composing())));
        // screenshots of the tab menu (CSA_TOKEN_UI, CSA_SEL=N): a right click on the selected tab's row, where it was
        // drawn (its sub tasks, listed as they load, move it down)
        if matches!(self.v.demo_ui.as_deref(), Some("menu" | "submenu")) && self.shot.as_ref().is_some_and(|s| s.frame == 8)
            && let Some(pos) = self.v.demo_row
        {
            raw_input.events.push(egui::Event::PointerMoved(pos));
            for pressed in [true, false] {
                raw_input.events.push(egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
            }
        }
    }

    /// Runs before every ui() and also while the window is hidden (covered, minimized, another Space on macOS),
    /// when eframe skips ui(): hook events, notifications and tab cleanup must not wait for the window to show.
    /// Times from the wall clock: egui's input time stands still while the window is hidden.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.tick(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.draw(ui);
    }
}

/// The app for one window. eframe drops what it's given when its window closes, while the App outlives the
/// window (closed to the tray, main.rs): the window gets it by reference.
pub struct Window<'a>(pub &'a mut App);

impl eframe::App for Window<'_> {
    fn persist_egui_memory(&self) -> bool {
        eframe::App::persist_egui_memory(&*self.0)
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        eframe::App::raw_input_hook(&mut *self.0, ctx, raw_input);
    }

    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.0.tick(ctx);
        let _ = frame;
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.0.draw(ui);
    }
}

impl App {
    /// What goes on with or without a window: hook events, notifications, tab cleanup, the badge, asks from the
    /// tray. With the window closed to the tray `ctx` is a stand-in and the window-only work (rescans, the
    /// machine monitor) waits.
    fn tick(&mut self, ctx: &egui::Context) {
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

    /// One frame: the drawing (Draw, holding the model shared) records Acts, then `apply` does them. The selected
    /// terminal is the one thing drawn with the model lent mutably (term_panel): it is a widget with state of its
    /// own (selection, scroll, input).
    fn draw(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let now = term::clock();
        self.pass_refocus(&ctx);
        let mut acts = vec![];
        self.d().shortcuts(&ctx, &mut acts);
        let pal = self.m.pal;

        egui::Panel::bottom("status")
            .exact_size(26.0)
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(pal.bg_title).stroke(Stroke::new(1.0, pal.border)))
            .show(ui, |ui| {
                if self.d().status_bar(ui, &mut acts) {
                    acts.push(Act::Restart);
                }
            });
        if self.v.ui.tree_hidden {
            egui::Panel::left("rail")
                .exact_size(if MAC { 72.0 } else { 56.0 })
                .resizable(false)
                .frame(egui::Frame::new().fill(pal.bg_side))
                .show(ui, |ui| self.d().rail(ui, &mut acts));
        } else {
            egui::Panel::left("tree")
                .resizable(true)
                .default_size(340.0)
                .size_range(260.0..=560.0)
                .frame(egui::Frame::new().fill(pal.bg_side))
                .show(ui, |ui| self.d().tree(ui, &mut acts));
        }
        (self.v.shell_focus, self.v.claude_focus) = (None, false); // shells_panel and term_panel say again
        let area = ui.available_rect_before_wrap();
        let tools = self.v.sel.and_then(|s| self.m.tabs.get(s)).map(|t| t.tools).filter(|t| t.git || t.terminal);
        if let Some(tools) = tools {
            let w = if tools.max.is_some() { area.width() } else { toolwin::width(self.v.ui.tool_w, area.width()) };
            egui::Panel::right("tool").exact_size(w).resizable(false).show_separator_line(false).frame(egui::Frame::new().fill(pal.bg_main)).show(ui, |ui| self.tool_windows(ui, tools, &mut acts));
        }
        let beside = tools.is_none_or(|t| t.max.is_none());
        self.v.log_follow(&self.m, &ctx);
        self.v.task_follow(&self.m);
        // log_follow keeps the log on the selected tab
        let log_tab = self.v.sel.filter(|_| self.v.log_view.is_some()).map(|s| (self.m.tab_title(&self.m.tabs[s]), self.m.tabs[s].state));
        // task_follow keeps the task view on the selected tab
        let task_tab = self.v.sel.filter(|_| self.v.task_view.is_some()).map(|s| {
            let found = self.v.task_view.as_ref().and_then(|v| {
                let (l, _) = self.m.sub_list(s)?;
                let k = l.find(&v.tool_use)?;
                Some((l.tasks[k].clone(), l.now(k, self.m.claude_since(s))))
            });
            (self.m.tab_title(&self.m.tabs[s]), found)
        });
        if !beside {
            // the maximized tool window takes the place of all of it
        } else if let (Some(v), Some((title, found))) = (self.v.task_view.as_mut(), task_tab) {
            let mut close = false;
            let esc_free = self.v.esc_free;
            let (task, status) = match &found {
                Some((t, st)) => (Some(t), *st),
                None => (None, Status::Lost),
            };
            egui::CentralPanel::default().frame(log_frame(&pal)).show(ui, |ui| close = crate::subtasks::pane(ui, v, task, status, &title, &pal, esc_free));
            crate::subtasks::popup(&ctx, v, &pal);
            if close {
                self.v.drop_task_view();
                if !self.v.dialog_open() {
                    self.v.refocus_terminal();
                }
            }
        } else if let (Some(v), Some((title, state))) = (self.v.log_view.as_mut(), log_tab) {
            let mut close = false;
            let esc_free = self.v.esc_free;
            egui::CentralPanel::default().frame(log_frame(&pal)).show(ui, |ui| close = log_list(ui, v, &title, Some(state), &pal, esc_free));
            log_detail(&ctx, v, &title, &pal);
            if close {
                self.v.drop_log_view();
                // a dialog opened meanwhile keeps the keyboard (its focused button)
                if !self.v.dialog_open() {
                    self.v.refocus_terminal();
                }
            }
        } else {
            let tab = self.v.sel.and_then(|s| self.m.tabs.get(s)).map(|t| t.id).filter(|id| self.v.beside.contains_key(id));
            if let Some(id) = tab {
                self.beside_strip(ui, id, &pal);
            }
            match tab.and_then(|id| self.v.beside.get_mut(&id)).filter(|b| b.front) {
                Some(b) => {
                    let mut ask = None;
                    let free = self.v.esc_free;
                    egui::CentralPanel::default().frame(egui::Frame::new().fill(pal.bg_main)).show(ui, |ui| ask = beside::pane(ui, b, &self.m.git.data, &pal, free));
                    match ask {
                        Some(beside::Ask::Close) => {
                            self.v.beside.remove(&tab.unwrap_or_default());
                            if !self.v.dialog_open() {
                                self.v.refocus_terminal();
                            }
                        }
                        Some(beside::Ask::Open(path)) => acts.push(Act::OpenFile(path)),
                        None => {}
                    }
                }
                None => self.term_panel(ui, &pal, &mut acts),
            }
        }
        if beside && tools.is_some() {
            // over what is beside it: half of the strip that takes the pointer is there
            let left = area.right() - toolwin::width(self.v.ui.tool_w, area.width());
            self.d().tool_edge(ui, area, left);
        }
        self.d().keyboard(&mut acts);
        self.file_drops(ui, area, &pal);
        self.d().new_dialog(&ctx, &mut acts);
        self.d().icon_picker(&ctx, &mut acts);
        self.d().cleanup_dialog(&ctx, &mut acts);
        self.d().confirm_dialogs(&ctx, &mut acts);
        self.d().add_dialog(&ctx, &mut acts);
        self.d().patch_dialog(&ctx, &mut acts);
        // the Undo of the last delete, with the toast above it when both show
        let undo_shown = self.v.undo.as_ref().is_some_and(|(_, t)| now - t < UNDO_SECS);
        if let Some((entries, _)) = self.v.undo.as_ref().filter(|_| undo_shown) {
            let what = match entries.as_slice() {
                [e] => format!("Deleted “{}”", short(&e.title)),
                es => format!("Deleted {} sessions", es.len()),
            };
            egui::Area::new(egui::Id::unique("undo")).anchor(Align2::CENTER_BOTTOM, vec2(0.0, -40.0)).show(&ctx, |ui| {
                egui::Frame::new().fill(pal.bg_menu).stroke(Stroke::new(1.0, pal.border_input)).corner_radius(8).inner_margin(egui::Margin::symmetric(12, 7)).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(what).color(pal.fg_strong));
                        ui.add_space(10.0);
                        if ui.add(egui::Button::new(egui::RichText::new("Undo").color(pal.accent)).min_size(vec2(56.0, 24.0))).clicked() {
                            acts.push(Act::Undo);
                        }
                    });
                });
            });
            ctx.request_repaint_after(std::time::Duration::from_millis(300));
        } else {
            self.v.undo = None;
        }
        if let Some((msg, t)) = &self.v.toast {
            if now - t < 4.0 {
                let y = if undo_shown { -96.0 } else { -40.0 };
                egui::Area::new(egui::Id::unique("toast")).anchor(Align2::CENTER_BOTTOM, vec2(0.0, y)).show(&ctx, |ui| {
                    egui::Frame::new().fill(pal.bg_menu).stroke(Stroke::new(1.0, pal.border_input)).corner_radius(8).inner_margin(10).show(ui, |ui| {
                        ui.label(egui::RichText::new(msg).color(pal.fg_strong));
                    });
                });
                ctx.request_repaint_after(std::time::Duration::from_millis(300));
            } else {
                self.v.toast = None;
            }
        }
        self.apply(&ctx, acts);
        self.pass_refocus(&ctx);
        // what held Esc as this frame ended (a focused field, an open menu, a dialog): the next Esc is theirs, not
        // the log's. egui lets a field or a menu go on Esc before anything is drawn, so the next frame can't tell.
        self.v.esc_free = ctx.memory(|m| m.focused().is_none()) && !egui::Popup::is_any_open(&ctx) && !self.v.dialog_open();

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
}

#[cfg(test)]
mod tests {
    #[test]
    fn model_names() {
        assert_eq!(super::model_name("claude-opus-5-5"), "Opus 5.5");
        assert_eq!(super::model_name("claude-sonnet-5-20261101"), "Sonnet 5");
        assert_eq!(super::model_name("claude-haiku-5-5"), "Haiku 5.5");
    }

    /// cta() reads the pointer through the id the button gets next: a wrong id would leave it the same under the pointer
    #[test]
    fn a_dialog_button_lightens_under_the_pointer() {
        use super::*;
        let (ctx, pal) = (egui::Context::default(), Palette::default());
        let fills = |pointer: Option<egui::Pos2>| {
            let events = pointer.map(egui::Event::PointerMoved).into_iter().collect();
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(400.0, 200.0))), events, ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| {
                ui.add_space(40.0);
                ui.add(cta(ui, &pal, "Add").min_size(vec2(72.0, 26.0)));
            });
            out.textures_delta.clear();
            let mut fills = vec![];
            for s in &out.shapes {
                if let egui::epaint::Shape::Rect(r) = &s.shape {
                    fills.push(r.fill);
                }
            }
            fills
        };
        for _ in 0..2 {
            assert!(fills(None).contains(&pal.cta), "the button isn't the solid green");
        }
        let over = Some(egui::pos2(20.0, 53.0));
        for _ in 0..2 {
            fills(over);
        }
        let now = fills(over);
        assert!(now.contains(&pal.cta_hover) && !now.contains(&pal.cta), "no darker green under the pointer: {now:?}");
        let gone = Some(egui::pos2(300.0, 180.0));
        fills(gone);
        let away = fills(gone);
        assert!(away.contains(&pal.cta) && !away.contains(&pal.cta_hover), "still darker with the pointer gone: {away:?}");
    }
}

#[cfg(test)]
mod rule_tests {
    use super::*;

    /// Rules in CLAUDE.md that the compiler doesn't check: a pattern, and what to write instead.
    /// Top-level fns of a source file: name → its lines (from "fn name" to the next "}"), with line numbers.
    fn free_fns(src: &str) -> HashMap<String, Vec<(usize, &str)>> {
        let mut fns: HashMap<String, Vec<(usize, &str)>> = HashMap::new();
        let mut cur: Option<String> = None;
        for (n, l) in src.lines().enumerate() {
            if let Some(rest) = l.strip_prefix("fn ").or_else(|| l.strip_prefix("pub fn ")) {
                cur = Some(rest.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect());
            }
            if let Some(name) = &cur {
                fns.entry(name.clone()).or_default().push((n + 1, l));
            }
            if l == "}" {
                cur = None;
            }
        }
        fns
    }

    /// The lines of each top-level block of `src` whose first line is `head`, up to its "}".
    fn blocks<'a>(src: &'a str, head: &str) -> Vec<(usize, &'a str)> {
        let lines: Vec<(usize, &str)> = src.lines().enumerate().map(|(n, l)| (n + 1, l)).collect();
        let mut out = vec![];
        for i in lines.iter().enumerate().filter(|(_, (_, l))| *l == head).map(|(i, _)| i) {
            out.extend(lines[i..].iter().take_while(|(_, l)| *l != "}").copied());
        }
        assert!(!out.is_empty(), "no `{head}`: update this test");
        out
    }

    fn source(file: &str) -> String {
        std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(file)).unwrap()
    }

    /// Drawing only records what the person did, as an Act; `apply` (after the frame is drawn) and `tick` change the
    /// tabs, the sessions' files, processes and pins. The compiler holds most of it: the drawing is `impl Draw`, which
    /// holds the Model shared, and what changes through a shared reference takes `&mut` anyway or sits in `Owned`
    /// (the_model_changes_only_through_mut). This test keeps Draw so (its model shared, the panels and dialogs in
    /// it) and looks for what no reference is needed for: the trash, a kill, a launch, the keeper, the Acts' own
    /// methods. It reads Draw, View and Model, App::draw with the App methods it calls (`apply` excluded), the
    /// free fns they call (the log's list and popup), and the task view and the All icons tab.
    #[test]
    fn drawing_only_records_acts() {
        let src = source("src/app.rs");
        assert!(
            src.contains("struct Draw<'a> {\n    m: &'a Model,\n    v: &'a mut View,\n}"),
            "Draw holds the model shared (m: &'a Model), so the compiler stops drawing that changes it"
        );
        let draw = blocks(&src, "impl Draw<'_> {");
        for f in ["tree", "rail", "icon_picker", "cleanup_dialog", "confirm_dialogs", "new_dialog", "status_bar", "shortcuts", "tool_header", "tool_edge", "tools_edge", "git_repo", "git_window", "processes", "branch_chip", "token_chip", "token_menu", "add_dialog", "keyboard"] {
            assert!(draw.iter().any(|(_, l)| l.starts_with(&format!("    fn {f}("))), "{f} isn't drawn in impl Draw any more");
        }
        // App's methods: from "    fn name" to the next "    }" (impl blocks are indented 4)
        let mut methods: HashMap<String, Vec<(usize, &str)>> = HashMap::new();
        let mut cur: Option<String> = None;
        for (n, l) in src.lines().enumerate() {
            if let Some(rest) = l.strip_prefix("    fn ").or_else(|| l.strip_prefix("    pub fn ")) {
                cur = Some(rest.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect());
            }
            if let Some(name) = &cur {
                methods.entry(name.clone()).or_default().push((n + 1, l));
            }
            if l == "    }" {
                cur = None;
            }
        }
        // the names called on a line: `self.name(` (methods) and `name(` / `path::name(` (free fns)
        let calls = |l: &str, on_self: bool| -> Vec<String> {
            let b = l.as_bytes();
            let mut v = vec![];
            let mut i = 0;
            while i < b.len() {
                if b[i].is_ascii_alphabetic() || b[i] == b'_' {
                    let start = i;
                    while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                        i += 1;
                    }
                    let called = i < b.len() && b[i] == b'(';
                    let after_self = start >= 5 && &b[start - 5..start] == b"self.";
                    let method = start >= 1 && b[start - 1] == b'.';
                    if called && (if on_self { after_self } else { !method }) {
                        v.push(l[start..i].to_string());
                    }
                } else {
                    i += 1;
                }
            }
            v
        };
        // App::draw and the App methods it calls
        let mut seen: HashSet<String> = HashSet::new();
        let mut todo = vec!["draw".to_string()];
        while let Some(f) = todo.pop() {
            if f == "apply" || !seen.insert(f.clone()) {
                continue;
            }
            for (_, l) in methods.get(&f).into_iter().flatten() {
                todo.extend(calls(l, true));
            }
        }
        assert!(["d", "term_panel", "tool_window", "shells_panel", "beside_strip"].iter().all(|f| seen.contains(*f)), "App::draw no longer lends Draw the model (fn d) or draws the terminals (term_panel, shells_panel): update this test");
        let (subtasks, icon_grid) = (source("src/subtasks.rs"), source("src/icon_grid.rs"));
        let mut read: Vec<(String, usize, &str)> = vec![];
        for (what, head) in [("Draw", "impl Draw<'_> {"), ("View", "impl View {"), ("Model", "impl Model {")] {
            read.extend(blocks(&src, head).into_iter().map(|(n, l)| (what.to_string(), n, l)));
        }
        for f in &seen {
            read.extend(methods[f].iter().map(|&(n, l)| (format!("App::{f}"), n, l)));
        }
        read.extend(blocks(&icon_grid, "impl AllTab {").into_iter().map(|(n, l)| ("icon_grid.rs AllTab".to_string(), n, l)));
        // the free fns all that calls, in app.rs and the task view's subtasks.rs
        let (gitui, toolwin, beside, page) = (source("src/gitui.rs"), source("src/toolwin.rs"), source("src/beside.rs"), source("src/page.rs"));
        let free = vec![("app.rs", free_fns(&src)), ("subtasks.rs", free_fns(&subtasks)), ("gitui.rs", free_fns(&gitui)), ("toolwin.rs", free_fns(&toolwin)), ("beside.rs", free_fns(&beside)), ("page.rs", free_fns(&page))];
        let mut todo: Vec<String> = read.iter().flat_map(|(_, _, l)| calls(l, false)).collect();
        let mut seen_free: HashSet<String> = HashSet::new();
        while let Some(f) = todo.pop() {
            if !seen_free.insert(f.clone()) {
                continue;
            }
            for (file, fns) in &free {
                for &(n, l) in fns.get(&f).into_iter().flatten() {
                    read.push((format!("{file} fn {f}"), n, l));
                    todo.extend(calls(l, false));
                }
            }
        }
        for f in ["log_list", "log_detail", "pane", "popup", "window", "history", "local", "diff_pane", "strip"] {
            assert!(seen_free.contains(f), "the log, the Git window or the task view isn't drawn by {f} any more: update this test");
        }
        let effects = [
            ("self.open(", "push Act::Open"),
            ("self.close(", "push Act::Close (asks first) or Act::CloseNow"),
            ("self.trash(", "push Act::Trash or Act::DeleteNow"),
            ("self.delete_now(", "push Act::DeleteNow"),
            ("self.restore(", "push Act::Restore or Act::Undo"),
            ("self.restart(", "push Act::Restart"),
            ("self.quit_for_real(", "push Act::Quit"),
            ("allow_quit = true", "push Act::QuitNow"),
            ("close_then_delete.push(", "push Act::DeleteNow"),
            ("icons.pin(", "push Act::Pin"),
            ("sysmon::stop(", "push Act::Kill"),
            ("cs::trash::delete(", "push Act::Trash"),
            ("cs::trash::remove(", "push Act::EmptyTrash"),
            ("cs::trash::restore(", "push Act::Restore"),
            ("cs::trash::purge(", "leave it to tick"),
            ("term::launch(", "push Act::OpenDir, Act::OpenFile or Act::EditIconRules"),
            ("PageView::new(", "push Act::Page"),
            ("last_scan =", "push Act::Rescan"),
            ("git::commit(", "push Act::Commit"),
            ("git::push(", "push Act::PushAsk (asks first)"),
            ("git::patch_set(", "push Act::PatchAsk"),
            ("git::save_new(", "push Act::PatchAsk"),
            (".in_shell = ", "push Act::Typing (fn keyboard)"),
            ("shells.focus(", "push Act::Typing (fn keyboard)"),
            ("ptyd::", "the keeper is the model's (Model::keeper): push an Act"),
        ];
        let mut found = vec![];
        for (f, n, l) in &read {
            for (pat, fix) in effects {
                if l.contains(pat) {
                    let file = if f.contains(".rs") { f.split(' ').next().unwrap_or("") } else { "app.rs" };
                    found.push(format!("src/{file}:{n} ({f}, drawn every frame): {pat} → {fix}"));
                }
            }
        }
        found.sort();
        found.dedup();
        assert!(found.is_empty(), "drawing changes state; record an Act instead:\n{}", found.join("\n"));
    }

    /// The model changes only through `&mut`, so that Draw, which holds it shared, can't change it (CLAUDE.md). A
    /// part of it that would change through a shared reference (a lock, a channel, a cell, a handle to another
    /// process) is either `Owned` (only `&mut` reaches it) or a cache listed here. And the types the model holds
    /// that keep a thread's or a process's handle inside: their `&self` methods are reads, listed here; a method
    /// that changes anything (a terminal written to, a monitor asked for more) takes `&mut self`.
    #[test]
    fn the_model_changes_only_through_mut() {
        let src = source("src/app.rs");
        // a field may hold something changed through & only as a cache: what it is
        let caches = [("kinds", "what kind of project a folder is, filled as folders are drawn")];
        let shared = ["RefCell", "Cell<", "Mutex", "RwLock", "Atomic", "Receiver", "Sender", "Arc<", "Rc<", "&'static"];
        let mut found = vec![];
        for head in ["struct Model {", "struct Tab {", "struct Pane {"] {
            for (n, l) in blocks(&src, head) {
                let Some((field, ty)) = l.strip_prefix("    ").and_then(|f| f.split_once(": ")).filter(|(f, _)| f.chars().all(|c| c.is_ascii_lowercase() || c == '_')) else { continue };
                if shared.iter().any(|s| ty.contains(s)) && !ty.starts_with("Owned<") && !caches.iter().any(|(c, _)| *c == field) {
                    found.push(format!("src/app.rs:{n}: {head} field {field}: {ty} changes through a shared reference → wrap it in Owned<…>"));
                }
            }
        }
        // the &self methods (pub: app.rs calls them) of the types the model holds that hold handles
        let reads: [(&str, &str, &[&str]); 6] = [
            ("src/git.rs", "impl Git {", &[]),
            ("src/term.rs", "impl Terminal {", &["snapshot", "composing", "has_text", "screen_text", "has_child", "alt_screen", "display_offset", "job", "cwd"]),
            ("src/sysmon.rs", "impl Monitor {", &["latest"]),
            // uri, for_session, candidates and all_names fill caches as they're asked
            ("src/icons.rs", "impl Icons {", &["themes", "uri", "for_session", "candidates", "pinned", "all_names"]),
            ("src/icons.rs", "impl Rules {", &["topic_hit", "topic", "names"]),
            ("src/subtasks.rs", "impl Watch {", &[]),
        ];
        for (file, head, ok) in reads {
            let text = source(file);
            for (n, l) in blocks(&text, head) {
                let Some(rest) = l.strip_prefix("    pub fn ") else { continue };
                let name: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
                let shared_self = rest[name.len()..].trim_start_matches(|c| c != '(').starts_with("(&self");
                if shared_self && !ok.contains(&name.as_str()) {
                    found.push(format!("{file}:{n}: {head} fn {name}(&self): if it only reads, list it in the_model_changes_only_through_mut; if it changes anything, take &mut self"));
                }
            }
        }
        assert!(found.is_empty(), "the model changes through a shared reference:\n{}", found.join("\n"));
    }

    #[test]
    fn sources_follow_the_rules() {
        let rules = [
            (["show_", "viewport_"].concat(), "the app has one window (TRE shows one window of a desk at a time, and the main one hidden stood still): draw inside it, as the log does (log_list, log_detail)"),
            (["Blocking::", "no_window"].concat(), "this program has a window: read on a thread from cs::Blocking::spawn (see read_log)"),
        ];
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        for e in std::fs::read_dir(&dir).unwrap().flatten().filter(|e| e.path().extension().is_some_and(|x| x == "rs")) {
            let src = std::fs::read_to_string(e.path()).unwrap();
            for (pat, fix) in &rules {
                if let Some(n) = src.lines().position(|l| l.contains(pat.as_str())) {
                    panic!("{}:{}: {pat}: {fix}", e.path().display(), n + 1);
                }
            }
        }
    }

    /// macOS says 0.1 of a line for a mouse's notch turned slowly: a whole one, whatever scrolls. A trackpad's way,
    /// and an event that moves nothing (its end), stay as they are.
    #[test]
    fn a_slow_notch_is_a_whole_one() {
        let wheel = |unit, x, y| egui::Event::MouseWheel { unit, delta: egui::vec2(x, y), phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Wheel, modifiers: egui::Modifiers::NONE };
        use egui::MouseWheelUnit::{Line, Point};
        for (unit, was, is) in [(Line, (0.0, 0.1), (0.0, 1.0)), (Line, (0.0, -0.4), (0.0, -1.0)), (Line, (-0.1, 0.0), (-1.0, 0.0)), (Line, (0.0, 2.5), (0.0, 2.5)), (Line, (0.0, 0.0), (0.0, 0.0)), (Point, (0.0, 0.5), (0.0, 0.5))] {
            let mut e = vec![wheel(unit, was.0, was.1)];
            whole_notches(&mut e);
            assert_eq!(e, vec![wheel(unit, is.0, is.1)]);
        }
    }

    /// The Wayland loop of 82c2648: an empty preedit while nothing is composed must not reach egui.
    #[test]
    fn empty_preedits_are_dropped_unless_composing() {
        let events = || vec![egui::Event::Ime(egui::ImeEvent::Preedit { text: String::new(), active_range_chars: None }), egui::Event::Text("a".into())];
        let mut e = events();
        drop_idle_preedits(&mut e, false);
        assert_eq!(e, vec![egui::Event::Text("a".into())]);
        let mut e = events();
        drop_idle_preedits(&mut e, true);
        assert_eq!(e.len(), 2, "one that ends a composition goes through");
    }
}

#[cfg(test)]
mod log_reader_tests {
    use super::*;

    /// The log closed (Close, Esc, another tab, the tray), its reader ends when told.
    #[test]
    fn the_reader_leaves_one_copy_and_stops_when_told() {
        let path = Gone(std::env::temp_dir().join(format!("csa-reader-{}", std::process::id())));
        std::fs::write(&path.0, "{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":\"hi\"}}\n").unwrap();
        let r = read_log(path.0.to_string_lossy().into(), egui::Context::default());
        let t = std::time::Instant::now();
        let wait = |done: &dyn Fn() -> bool, what: &str| {
            while !done() {
                assert!(t.elapsed() < std::time::Duration::from_secs(5), "{what}");
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        };
        wait(&|| r.slot.lock().unwrap().as_ref().is_some_and(|(log, _)| log.requests() == 1), "the first copy");
        r.stop.send(()).unwrap();
        wait(&|| r.thread.is_finished(), "the reader still runs after stop");
    }

    /// A test's temp file, removed even when the test fails.
    struct Gone(std::path::PathBuf);
    impl Drop for Gone {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    /// The log's frames take the slot every frame: a reader that kept it locked through its one-second wait (nothing
    /// new to copy) held the whole UI thread up to a second a frame, and scrolling the log stood still.
    #[test]
    fn the_reader_never_holds_the_slot_while_it_waits() {
        let path = Gone(std::env::temp_dir().join(format!("csa-hold-{}", std::process::id())));
        std::fs::write(&path.0, "{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":\"hi\"}}\n").unwrap();
        let r = read_log(path.0.to_string_lossy().into(), egui::Context::default());
        let t = std::time::Instant::now();
        while r.slot.lock().unwrap().take().is_none() {
            assert!(t.elapsed() < std::time::Duration::from_secs(5), "no copy came");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        // its second pass finds nothing new and waits a second: the slot stays free all along
        std::thread::sleep(std::time::Duration::from_millis(1300));
        let held = (0..10).filter(|_| {
            std::thread::sleep(std::time::Duration::from_millis(40));
            r.slot.try_lock().is_err()
        });
        let held = held.count();
        let _ = r.stop.send(());
        assert_eq!(held, 0, "the reader held the slot while it waited");
    }

    /// Esc goes to the topmost: the View more popup first, then the log (which would else close under it); one held
    /// by a field, a menu or a dialog (App::esc_free) is theirs. The log closes on the release: a held Esc's repeats
    /// would else reach the terminal back in its place, and interrupt Claude.
    #[test]
    fn esc_closes_the_popup_then_the_log() {
        let path = Gone(std::env::temp_dir().join(format!("csa-esc-{}", std::process::id())));
        std::fs::write(&path.0, "{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":\"hi\"}}\n").unwrap();
        let reader = read_log(path.0.to_string_lossy().into(), egui::Context::default());
        let t = std::time::Instant::now();
        while reader.slot.lock().unwrap().is_none() {
            assert!(t.elapsed() < std::time::Duration::from_secs(5), "no copy came");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let mut v = LogView {
            tab: 1, sid: "s".into(), path: path.0.to_string_lossy().into(), log: cs::log::Log::default(), loaded: false, err: None,
            reader, to_end: true, detail: None, detail_top: false,
            md: Md::default(), demo_detail: false, esc_armed: false,
        };
        let (ctx, pal) = (egui::Context::default(), Palette::default());
        // egui itself tells a held key's repeats: a press while the key is still down
        let esc = |pressed| egui::Event::Key { key: Key::Escape, physical_key: None, pressed, repeat: false, modifiers: Default::default() };
        let frame = |v: &mut LogView, events: Vec<egui::Event>, free: bool| {
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1200.0, 800.0))), events, ..Default::default() };
            let mut closed = false;
            // FullOutput's textures must be taken: a debug build panics on unapplied deltas
            ctx.run_ui(input, |ui| {
                closed = log_list(ui, v, "t", None, &pal, free);
                log_detail(ui.ctx(), v, "t", &pal);
            })
            .textures_delta
            .clear();
            closed
        };
        frame(&mut v, vec![], true);
        assert!(v.loaded, "the log took no copy");
        (v.detail, v.detail_top) = (Some(0), true);
        frame(&mut v, vec![], true);
        assert!(!frame(&mut v, vec![esc(true)], true), "Esc for the popup closed the log under it");
        assert!(v.detail.is_none(), "Esc left the popup open");
        assert!(!frame(&mut v, vec![esc(true)], true), "Esc held on the popup closed the log too");
        assert!(!frame(&mut v, vec![esc(false)], true), "the popup's Esc, released, closed the log");
        assert!(!frame(&mut v, vec![esc(true), esc(false)], false), "Esc held by a field, a menu or a dialog closed the log");
        assert!(!frame(&mut v, vec![esc(true)], true), "the log closed with Esc still down: its repeats would reach the terminal");
        assert!(!frame(&mut v, vec![esc(true)], true), "a held Esc's repeat closed the log");
        // armed, then View more opened while Esc is held: the repeats close the popup, the release leaves the log
        (v.detail, v.detail_top) = (Some(0), true);
        frame(&mut v, vec![], true);
        assert!(!frame(&mut v, vec![esc(true)], true), "a held Esc's repeat closed the log");
        assert!(v.detail.is_none(), "this test expects egui's Modal to close on a held Esc's repeat");
        assert!(!frame(&mut v, vec![esc(false)], true), "an Esc held while View more came and went closed the log on its release");
        // an arm whose release was lost (focus went to another window mid-press): the popup's own Esc leaves the log
        assert!(!frame(&mut v, vec![esc(true)], true), "Esc with nothing open closed the log on its press");
        frame(&mut v, vec![egui::Event::WindowFocused(false)], true);
        assert!(!frame(&mut v, vec![esc(false)], true), "an Esc released after the window lost focus closed the log");
        (v.detail, v.detail_top) = (Some(0), true);
        frame(&mut v, vec![], true);
        assert!(!frame(&mut v, vec![esc(true)], true));
        assert!(v.detail.is_none(), "Esc left the popup open");
        assert!(!frame(&mut v, vec![esc(false)], true), "an Esc pressed before the window lost focus closed the log under the popup");
        // one frame with Esc #1's release and Esc #2's press: closed only once #2 is up
        assert!(!frame(&mut v, vec![esc(true)], true));
        assert!(!frame(&mut v, vec![esc(false), esc(true)], true), "the log closed with the next Esc still down");
        // a dialog came during the hold, and a repeat closed it: the release leaves the log
        assert!(!frame(&mut v, vec![esc(true)], false));
        assert!(!frame(&mut v, vec![esc(true)], true));
        assert!(!frame(&mut v, vec![esc(false)], true), "an Esc held while a dialog came and went closed the log on its release");
        assert!(!frame(&mut v, vec![esc(true)], true));
        assert!(frame(&mut v, vec![esc(false)], true), "Esc with nothing open, released, left the log open");
        let _ = v.reader.stop.send(());
    }
}

/// What `apply` does with each Act, on an app of the test's own: two sessions ("s-alpha", "s-beta") in a folder of
/// its own, nothing kept, the programs it would start listed (Outside::test), a tab running `cat`.
/// every_act_has_a_test keeps one test per Act.
#[cfg(test)]
mod act_tests {
    use super::*;
    use std::time::{Duration, Instant};

    struct T {
        app: App,
        ctx: egui::Context,
        root: PathBuf,
    }

    impl Drop for T {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn t(name: &str) -> T {
        let root = std::env::temp_dir().join(format!("csa-acts-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let places = cs::trash::Places { claude: root.join("claude"), trash: root.join("trash") };
        let proj = places.claude.join("projects").join("-work");
        std::fs::create_dir_all(&proj).unwrap();
        std::fs::create_dir_all(root.join("work")).unwrap();
        let ctx = egui::Context::default();
        let mut app = App { m: Model::new(&ctx, None, Outside::test(places), false, false), v: View::new(UiPrefs::default(), None, false), shot: None };
        app.m.claude = "claude".into();
        app.m.sessions = ["s-alpha", "s-beta"]
            .map(|id| {
                let path = proj.join(format!("{id}.jsonl"));
                std::fs::write(&path, "{}\n").unwrap();
                let title = id.trim_start_matches("s-").to_string();
                Info { id: id.into(), path: path.to_string_lossy().into(), cwd: Some(root.join("work").to_string_lossy().into()), name: Some(title), ..Default::default() }
            })
            .into();
        T { app, ctx, root }
    }

    impl T {
        /// The Acts applied as after a frame; what that frame asked of the window (Close, Focus…).
        fn apply(&mut self, acts: Vec<Act>) -> Vec<egui::ViewportCommand> {
            self.ctx.begin_pass(egui::RawInput::default());
            self.app.apply(&self.ctx, acts);
            let mut out = self.ctx.end_pass();
            out.textures_delta.clear(); // a debug build panics on unapplied deltas
            out.viewport_output.get(&egui::ViewportId::ROOT).map(|v| v.commands.clone()).unwrap_or_default()
        }

        /// One tick, as after a frame (the exited tabs removed, the reopening ones resumed).
        fn tick(&mut self) {
            self.ctx.begin_pass(egui::RawInput::default());
            self.app.tick(&self.ctx);
            self.ctx.end_pass().textures_delta.clear(); // as in apply: a first pass's font textures, unapplied
        }

        /// One frame drawn, with these keys pressed, and its Acts applied.
        fn frame(&mut self, keys: &[(Modifiers, Key)]) {
            if self.app.m.font.is_none() {
                self.app.m.font = Some("monospace".into());
                theme::install_fonts(&self.ctx, None);
            }
            let events = keys.iter().map(|&(modifiers, key)| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }).collect();
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1200.0, 900.0))), events, focused: true, ..Default::default() };
            let mut out = self.ctx.run_ui(input, |ui| self.app.draw(ui));
            out.textures_delta.clear();
        }

        /// Claude's hook with this input, run in tab `i` at `ms`, as the app reads it.
        fn hook(&mut self, i: usize, ms: u64, input: serde_json::Value) {
            let events = self.root.join("events.jsonl");
            std::fs::write(&events, "").unwrap();
            self.app.m.tail = crate::hooks::Tail::open(events.clone(), None, false);
            if let Some(ev) = crate::hooks::event(self.app.m.tabs[i].id, ms, &input) {
                std::fs::write(&events, serde_json::to_string(&ev).unwrap() + "\n").unwrap();
            }
            self.ctx.begin_pass(egui::RawInput::default());
            self.app.hook_events(&self.ctx);
            self.ctx.end_pass().textures_delta.clear();
        }

        fn work(&self) -> String {
            self.root.join("work").to_string_lossy().into()
        }

        /// A new tab (Act::Open), on that session; its index.
        fn tab(&mut self, session: Option<&str>) -> usize {
            let n = self.app.m.tabs.len();
            self.apply(vec![Act::Open(self.work(), session.map(String::from))]);
            assert_eq!(self.app.m.tabs.len(), n + 1, "no tab opened");
            n
        }

        fn started(&self) -> &[String] {
            self.app.m.out.started.as_deref().unwrap()
        }

        fn toast(&self) -> String {
            self.app.v.toast.as_ref().map(|(m, _)| m.clone()).unwrap_or_default()
        }

        /// The session's transcript is where Claude Code keeps it.
        fn kept(&self, id: &str) -> bool {
            self.app.m.out.places.claude.join(format!("projects/-work/{id}.jsonl")).exists()
        }

        fn trashed(&self) -> Vec<cs::trash::Entry> {
            cs::trash::list(&self.app.m.out.places)
        }
    }

    /// The user's tabs have the same ids as a test's, and their hooks fire while the tests run.
    #[test]
    fn a_test_reads_neither_the_users_hooks_nor_sessions() {
        let mut t = t("own-events");
        assert!(t.app.m.out.events.starts_with(&t.root) && !t.app.m.out.scans);
        let i = t.tab(Some("s-alpha"));
        for _ in 0..3 {
            t.tick();
        }
        assert!(t.app.m.scanning.get().is_none());
        assert_eq!((t.app.m.sessions.len(), t.app.m.tabs[i].session.as_deref()), (2, Some("s-alpha")));
    }

    fn closes(cmds: &[egui::ViewportCommand]) -> bool {
        cmds.iter().any(|c| matches!(c, egui::ViewportCommand::Close))
    }

    fn eventually(mut f: impl FnMut() -> bool) -> bool {
        let end = Instant::now() + Duration::from_secs(5);
        while Instant::now() < end {
            if f() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        false
    }

    /// Claude Code runs no Stop hook for a turn ended with Esc (or by an API error): the tab stayed Running.
    #[test]
    fn a_turn_that_ends_without_a_stop_leaves_running() {
        let mut t = t("esc");
        let i = t.tab(Some("s-alpha"));
        t.app.m.tabs[i].started = true;
        t.hook(i, 1000, serde_json::json!({"hook_event_name": "UserPromptSubmit", "session_id": "s-alpha"}));
        assert!(t.app.m.tabs[i].state == State::Running);
        // Claude's own status, as the scan every 3 s reads it: (busy, when it was set)
        let mut status = |busy: bool, at: u64| {
            let sessions = t.app.m.sessions.clone();
            let busy = HashMap::from([(sessions[0].path.clone(), (busy, at))]);
            t.app.apply_scan(Scan { sessions, running: HashMap::new(), busy, started: HashMap::new() });
            t.app.m.tabs[i].state
        };
        assert!(status(false, 900) == State::Running, "idle from before the prompt: read just before Claude took it");
        assert!(status(true, 990) == State::Running);
        assert!(status(false, 2000) == State::Waiting, "Esc: idle, and no Stop");
        assert!(status(false, 2000) == State::Waiting);
        // a background task wakes it, and that turn too ends without a Stop
        assert!(status(true, 3000) == State::Running);
        assert!(status(false, 4000) == State::Waiting);
    }

    /// A turn that dies on an API error runs StopFailure, not Stop.
    #[test]
    fn an_api_error_notifies() {
        use serde_json::json;
        let mut t = t("api-error");
        let i = t.tab(Some("s-alpha"));
        t.app.m.tabs[i].started = true;
        let prompt = || json!({"hook_event_name": "UserPromptSubmit", "session_id": "s-alpha"});
        let error = || json!({"hook_event_name": "StopFailure", "session_id": "s-alpha", "error": "rate_limit", "last_assistant_message": "API Error: 429"});
        let state = |t: &T| (t.app.m.tabs[i].state == State::Waiting, t.app.m.tabs[i].attention);
        let notified = |t: &T| t.started().iter().filter(|s| s.starts_with("notify")).cloned().collect::<Vec<_>>();
        // the tab on screen: you see the error
        t.hook(i, 1000, prompt());
        t.hook(i, 2000, error());
        assert_eq!((state(&t), notified(&t)), ((true, false), vec![]));
        // behind another tab, a subagent's error: the turn goes on
        t.tab(None);
        t.hook(i, 3000, prompt());
        let mut agent = error();
        agent["agent_id"] = "a40d0b0a".into();
        t.hook(i, 4000, agent);
        assert_eq!((state(&t), notified(&t)), ((false, false), vec![]));
        // its own error, after the permission prompt that was the turn's one notification
        t.hook(i, 5000, json!({"hook_event_name": "Notification", "session_id": "s-alpha", "message": "Claude needs your permission"}));
        t.hook(i, 6000, error());
        assert_eq!(state(&t), (true, true));
        assert_eq!(notified(&t), ["notify: Claude needs your permission", "notify: Claude stopped · API Error: 429"]);
        // Claude's own reminder a minute later: nothing new
        t.hook(i, 66000, json!({"hook_event_name": "Notification", "session_id": "s-alpha", "message": "Claude is waiting for your input"}));
        assert_eq!(notified(&t).len(), 2);
        // a subagent of the dead turn finishes and wakes Claude, with no prompt: that turn's end is news again
        t.hook(i, 70000, json!({"hook_event_name": "Stop", "session_id": "s-alpha"}));
        assert_eq!(notified(&t)[2..], ["notify: Claude is done and waiting for you"]);
        // a prompt queued before the error: Claude was busy with it (80010) before the error's hook ran (80020)
        t.hook(i, 79000, prompt());
        t.hook(i, 80020, error());
        assert!(t.app.m.tabs[i].waits());
        let sessions = t.app.m.sessions.clone();
        let busy = HashMap::from([(sessions[0].path.clone(), (true, 80010))]);
        t.app.apply_scan(Scan { sessions, running: HashMap::new(), busy, started: HashMap::new() });
        assert!(t.app.m.tabs[i].state == State::Running && !t.app.m.tabs[i].waits());
    }

    #[test]
    fn act_open() {
        let mut t = t("open");
        t.apply(vec![Act::Open(t.work(), None)]);
        assert_eq!((t.app.m.tabs.len(), t.app.v.sel), (1, Some(0)));
        assert_eq!(t.app.m.tabs[0].cwd, t.work());
        t.apply(vec![Act::Open(t.work(), Some("s-alpha".into()))]);
        assert_eq!((t.app.m.tabs.len(), t.app.v.sel), (2, Some(1)));
        assert_eq!(t.started(), ["tab: claude", "tab: claude --resume s-alpha"]);
        // a session open already: its tab is selected, none opened
        t.apply(vec![Act::Select(0), Act::Open(t.work(), Some("s-alpha".into()))]);
        assert_eq!((t.app.m.tabs.len(), t.app.v.sel), (2, Some(1)));
        assert_eq!(t.started().len(), 2);
    }

    #[test]
    fn act_select() {
        let mut t = t("select");
        let (a, b) = (t.tab(Some("s-alpha")), t.tab(None));
        t.apply(vec![Act::Log(a)]);
        t.app.m.tabs[b].term.focus_next = false;
        t.apply(vec![Act::Select(b)]);
        assert_eq!(t.app.v.sel, Some(b));
        assert!(t.app.m.tabs[b].term.focus_next);
        assert!(t.app.v.log_view.is_none(), "the log stays open over another tab");
        t.apply(vec![Act::Select(9)]);
        assert_eq!(t.app.v.sel, Some(b));
    }

    #[test]
    fn act_close() {
        let mut t = t("close");
        let (a, b) = (t.tab(None), t.tab(None));
        // Claude mid-turn: asked first
        t.app.m.tabs[b].state = State::Running;
        t.apply(vec![Act::Close(b)]);
        assert_eq!(t.app.v.close_ask, Some(t.app.m.tabs[b].id));
        assert_eq!(t.app.m.tabs.len(), 2);
        // idle: closed
        t.apply(vec![Act::Close(a)]);
        assert_eq!((t.app.m.tabs.len(), t.app.v.sel), (1, Some(0)));
        assert!(t.app.m.tabs[0].state == State::Running, "the idle tab wasn't the one closed");
    }

    #[test]
    fn act_compact() {
        let mut t = t("compact");
        let i = t.tab(None);
        t.app.m.tabs[i].term.focus_next = false;
        t.apply(vec![Act::Compact(i)]);
        assert!(t.app.m.tabs[i].term.focus_next);
        // cat echoes what it is given back
        assert!(eventually(|| t.app.m.tabs[i].term.screen_text().matches("/compact").count() == 2), "{}", t.app.m.tabs[i].term.screen_text());
    }

    #[test]
    fn act_log() {
        let mut t = t("log");
        let (a, b) = (t.tab(Some("s-alpha")), t.tab(None));
        t.apply(vec![Act::Log(b)]);
        assert!(t.app.v.log_view.is_none(), "a tab with no session has no log");
        t.apply(vec![Act::Log(a)]);
        assert_eq!(t.app.v.log_view.as_ref().map(|v| (v.sid.as_str(), v.tab)), Some(("s-alpha", t.app.m.tabs[a].id)));
        t.app.v.drop_panes();
    }

    #[test]
    fn act_open_dir() {
        let mut t = t("open-dir");
        t.apply(vec![Act::OpenDir("/some/folder".into())]);
        let opened = t.started().last().cloned().unwrap_or_default();
        assert!(opened.ends_with(" /some/folder"), "{opened}");
    }

    #[test]
    fn act_new_dlg() {
        let mut t = t("new-dlg");
        t.apply(vec![Act::NewDlg(Some(t.work()))]);
        let dlg = t.app.v.new_dlg.as_ref().expect("no New session dialog");
        assert_eq!(dlg.path, cs::tilde(&t.work()));
        // the sessions' folders, each once
        assert_eq!(dlg.dirs, [cs::tilde(&t.work())]);
    }

    #[test]
    fn act_toggle_tree() {
        let mut t = t("toggle-tree");
        t.apply(vec![Act::ToggleTree]);
        assert!(t.app.v.ui.tree_hidden);
        t.apply(vec![Act::ToggleTree]);
        assert!(!t.app.v.ui.tree_hidden);
    }

    #[test]
    fn act_pick_icon() {
        let mut t = t("pick-icon");
        t.apply(vec![Act::PickIcon("s-alpha".into(), "alpha".into(), t.work())]);
        let p = t.app.v.icon_pick.as_ref().expect("no icon picker");
        assert_eq!((p.key.as_str(), p.title.as_str(), p.query.as_str()), ("s-alpha", "alpha", ""));
    }

    #[test]
    fn act_pin() {
        let mut t = t("pin");
        t.apply(vec![Act::Pin("s-alpha".into(), t.work(), Some("folder-music".into()))]);
        assert_eq!(t.app.m.icons.pinned("s-alpha"), Some("folder-music"));
        t.apply(vec![Act::Pin("s-alpha".into(), t.work(), None)]);
        assert_eq!(t.app.m.icons.pinned("s-alpha"), None);
    }

    #[test]
    fn act_unpin() {
        let mut t = t("unpin");
        t.apply(vec![Act::Pin("s-alpha".into(), t.work(), Some("folder-music".into())), Act::Unpin("s-alpha".into())]);
        assert_eq!(t.app.m.icons.pinned("s-alpha"), None);
    }

    #[test]
    fn act_edit_icon_rules() {
        let mut t = t("edit-icon-rules");
        t.apply(vec![Act::EditIconRules]);
        let opened = t.started().last().cloned().unwrap_or_default();
        assert!(opened.ends_with(&crate::icons::Icons::config_path().to_string_lossy().to_string()), "{opened}");
    }

    #[test]
    fn act_delete() {
        let mut t = t("delete");
        t.apply(vec![Act::Delete("s-alpha".into())]);
        assert!(t.app.v.delete_ask.as_ref().is_some_and(|d| d.id == "s-alpha" && d.tab.is_none()));
        // a background job of Claude Code's runs it: said, not asked
        t.app.v.delete_ask = None;
        let job = t.app.m.out.places.claude.join("jobs/j1");
        std::fs::create_dir_all(&job).unwrap();
        std::fs::write(job.join("state.json"), r#"{"state":"running","sessionId":"s-beta"}"#).unwrap();
        t.apply(vec![Act::Delete("s-beta".into())]);
        assert!(t.app.v.delete_ask.is_none());
        assert!(t.toast().contains("can't be deleted now"), "{}", t.toast());
        t.apply(vec![Act::Delete("s-nope".into())]);
        assert!(t.app.v.delete_ask.is_none());
    }

    #[test]
    fn act_close_delete() {
        let mut t = t("close-delete");
        let (a, b, c) = (t.tab(Some("s-alpha")), t.tab(None), t.tab(Some("s-beta")));
        t.apply(vec![Act::CloseDelete(a)]);
        let tab = t.app.m.tabs[a].id;
        assert!(t.app.v.delete_ask.as_ref().is_some_and(|d| d.id == "s-alpha" && d.tab == Some(tab)));
        assert_eq!(t.app.m.tabs.len(), 3, "closed before the answer");
        // a tab with no session: nothing to delete
        t.app.v.delete_ask = None;
        t.apply(vec![Act::CloseDelete(b)]);
        assert!(t.app.v.delete_ask.is_none());
        // another tab has it open: said, not asked
        t.app.m.tabs[b].session = Some("s-beta".into());
        t.apply(vec![Act::CloseDelete(c)]);
        assert!(t.app.v.delete_ask.is_none());
        assert!(t.toast().contains("another tab has it open"), "{}", t.toast());
    }

    #[test]
    fn act_cleanup() {
        let mut t = t("cleanup");
        t.apply(vec![Act::Trash(vec!["s-beta".into()]), Act::Cleanup]);
        let c = t.app.v.cleanup.as_ref().expect("no Clean up dialog");
        assert_eq!(c.trash.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), ["s-beta"]);
        assert!(!c.trash_tab && c.picked.is_empty());
    }

    #[test]
    fn act_trash() {
        let mut t = t("trash");
        t.apply(vec![Act::Trash(vec!["s-alpha".into()])]);
        assert!(!t.kept("s-alpha") && t.kept("s-beta"));
        assert_eq!(t.trashed().iter().map(|e| e.title.as_str()).collect::<Vec<_>>(), ["alpha"]);
        assert!(t.app.m.sessions.iter().all(|s| s.id != "s-alpha"), "still listed");
        assert_eq!(t.app.v.undo.as_ref().map(|(e, _)| e.len()), Some(1), "no Undo offered");
        assert_eq!(t.app.m.last_scan, -100.0, "no rescan asked");
        // open in a tab: kept
        t.tab(Some("s-beta"));
        t.apply(vec![Act::Trash(vec!["s-beta".into()])]);
        assert!(t.kept("s-beta"));
        assert!(t.toast().contains("it is open here"), "{}", t.toast());
    }

    #[test]
    fn act_undo() {
        let mut t = t("undo");
        t.apply(vec![Act::Trash(vec!["s-alpha".into(), "s-beta".into()])]);
        assert!(!t.kept("s-alpha") && !t.kept("s-beta"));
        t.apply(vec![Act::Undo]);
        assert!(t.kept("s-alpha") && t.kept("s-beta"));
        assert!(t.app.v.undo.is_none() && t.trashed().is_empty());
        assert_eq!(t.toast(), "Restored 2 sessions");
        // nothing to undo: nothing happens
        t.apply(vec![Act::Undo]);
        assert!(t.kept("s-alpha"));
    }

    #[test]
    fn act_restore() {
        let mut t = t("restore");
        t.apply(vec![Act::Trash(vec!["s-alpha".into()]), Act::Cleanup]);
        let entries = t.trashed();
        t.apply(vec![Act::Restore(entries)]);
        assert!(t.kept("s-alpha") && t.trashed().is_empty());
        assert_eq!(t.toast(), "Restored “alpha”");
        assert!(t.app.v.cleanup.as_ref().is_some_and(|c| c.trash.is_empty()), "the dialog still lists it");
    }

    #[test]
    fn act_empty_trash() {
        let mut t = t("empty-trash");
        t.apply(vec![Act::Trash(vec!["s-alpha".into()]), Act::Cleanup]);
        let entries = t.trashed();
        t.apply(vec![Act::EmptyTrash(entries)]);
        assert!(t.trashed().is_empty() && !t.kept("s-alpha"));
        assert!(t.app.v.cleanup.as_ref().is_some_and(|c| c.trash.is_empty()), "the dialog still lists it");
        assert_eq!(t.toast(), "");
    }

    #[test]
    fn act_close_now() {
        let mut t = t("close-now");
        let i = t.tab(None);
        t.app.m.tabs[i].state = State::Running;
        t.apply(vec![Act::CloseNow(t.app.m.tabs[i].id)]);
        assert!(t.app.m.tabs.is_empty() && t.app.v.sel.is_none());
        t.apply(vec![Act::CloseNow(12345)]);
    }

    #[test]
    fn act_delete_now() {
        let mut t = t("delete-now");
        t.apply(vec![Act::DeleteNow("s-alpha".into(), None)]);
        assert!(!t.kept("s-alpha"));
        assert!(t.app.v.undo.is_some());
        // open in a tab: the tab closes now, the session goes once its claude has (tick)
        let i = t.tab(Some("s-beta"));
        let tab = t.app.m.tabs[i].id;
        t.apply(vec![Act::DeleteNow("s-beta".into(), Some(tab))]);
        assert!(t.app.m.tabs.is_empty());
        assert!(t.kept("s-beta"));
        assert_eq!(t.app.m.close_then_delete.iter().map(|(id, ..)| id.as_str()).collect::<Vec<_>>(), ["s-beta"]);
        // its tab closed meanwhile: nothing deleted
        t.app.m.close_then_delete.clear();
        t.apply(vec![Act::DeleteNow("s-beta".into(), Some(tab))]);
        assert!(t.kept("s-beta") && t.app.m.close_then_delete.is_empty());
    }

    #[test]
    fn act_kill() {
        use std::os::unix::process::ExitStatusExt;
        let mut t = t("kill");
        let sleep = || {
            let child = std::process::Command::new("sleep").arg("30").spawn().unwrap();
            let pid = child.id();
            let start = eventually(|| crate::sysmon::start_of(pid).is_some()).then(|| crate::sysmon::start_of(pid)).flatten().unwrap();
            (child, crate::sysmon::Proc { pid, start, name: "sleep".into(), ..Default::default() })
        };
        // asked to stop (SIGTERM), watched by tick
        let (mut child, p) = sleep();
        t.apply(vec![Act::Kill(p.clone(), false)]);
        assert_eq!(child.wait().unwrap().signal(), Some(libc::SIGTERM));
        assert!(t.app.m.stopping.iter().any(|(s, _)| s.pid == p.pid));
        // forced (SIGKILL)
        let (mut child, p) = sleep();
        t.apply(vec![Act::Kill(p, true)]);
        assert_eq!(child.wait().unwrap().signal(), Some(libc::SIGKILL));
        assert_eq!(t.toast(), "Killed “sleep”");
        // another process with that pid since (it started at another time): left alone
        let (mut child, mut p) = sleep();
        p.start += 1;
        t.apply(vec![Act::Kill(p, true)]);
        assert!(child.try_wait().unwrap().is_none(), "killed a process that only had the pid");
        assert!(t.toast().starts_with("Couldn't kill “sleep”"), "{}", t.toast());
        let _ = child.kill();
        let _ = child.wait();
    }

    #[test]
    fn act_quit() {
        let mut t = t("quit");
        let i = t.tab(None);
        // Claude mid-turn: asked first
        t.app.m.tabs[i].state = State::Running;
        let cmds = t.apply(vec![Act::Quit]);
        assert!(t.app.v.quit_ask && !t.app.m.allow_quit && !closes(&cmds));
        t.app.v.quit_ask = false;
        t.app.m.tabs[i].state = State::Idle;
        let cmds = t.apply(vec![Act::Quit]);
        assert!(t.app.m.allow_quit && closes(&cmds) && !t.app.v.quit_ask);
    }

    #[test]
    fn act_quit_now() {
        let mut t = t("quit-now");
        let i = t.tab(None);
        t.app.m.tabs[i].state = State::Running;
        let cmds = t.apply(vec![Act::QuitNow]);
        assert!(t.app.m.allow_quit && closes(&cmds));
    }

    #[test]
    fn act_restart() {
        let mut t = t("restart");
        t.tab(None);
        let cmds = t.apply(vec![Act::Restart]);
        assert!(t.app.m.allow_quit && closes(&cmds));
        assert!(crate::ptyd::RESTART.swap(false, std::sync::atomic::Ordering::Relaxed), "the keeper isn't told to keep the tabs");
    }

    #[test]
    fn act_rescan() {
        let mut t = t("rescan");
        t.app.m.last_scan = 5.0;
        t.apply(vec![Act::Rescan]);
        assert_eq!(t.app.m.last_scan, -100.0);
    }

    #[test]
    fn act_scroll() {
        let mut t = t("scroll");
        let i = t.tab(None);
        for n in 0..60 {
            t.app.m.tabs[i].term.write(format!("line {n}\r"));
        }
        assert!(eventually(|| t.app.m.tabs[i].term.screen_text().contains("line 59")), "{}", t.app.m.tabs[i].term.screen_text());
        t.apply(vec![Act::Scroll(i, alacritty_terminal::grid::Scroll::PageUp)]);
        let up = t.app.m.tabs[i].term.display_offset();
        assert!(up > 0, "no scrollback shown");
        t.apply(vec![Act::Scroll(i, alacritty_terminal::grid::Scroll::PageDown), Act::Scroll(9, alacritty_terminal::grid::Scroll::PageUp)]);
        assert_eq!(t.app.m.tabs[i].term.display_offset(), 0);
    }

    #[test]
    fn act_task() {
        let mut t = t("task");
        let (a, b) = (t.tab(Some("s-alpha")), t.tab(None));
        t.apply(vec![Act::Task(a, "toolu_1".into())]);
        assert_eq!(t.app.v.sel, Some(a));
        let v = t.app.v.task_view.as_ref().expect("no task view");
        assert_eq!((v.tab, v.tool_use.as_str()), (t.app.m.tabs[a].id, "toolu_1"));
        // a tab with no session has no tasks
        t.app.v.drop_panes();
        t.apply(vec![Act::Task(b, "toolu_1".into())]);
        assert!(t.app.v.task_view.is_none());
    }

    #[test]
    fn act_sub_fold() {
        let mut t = t("sub-fold");
        t.apply(vec![Act::SubMore(7, 20), Act::SubFold(7, false)]);
        assert_eq!(t.app.v.sub_open.get(&7), Some(&false));
        assert!(!t.app.v.sub_more.contains_key(&7), "folded, it still lists the earlier ones");
        t.apply(vec![Act::SubFold(7, true)]);
        assert_eq!(t.app.v.sub_open.get(&7), Some(&true));
    }

    #[test]
    fn act_sub_more() {
        let mut t = t("sub-more");
        t.apply(vec![Act::SubFold(7, false), Act::SubMore(7, 20)]);
        assert_eq!((t.app.v.sub_more.get(&7), t.app.v.sub_open.get(&7)), (Some(&20), Some(&true)));
        t.apply(vec![Act::SubMore(7, 0)]);
        assert!(!t.app.v.sub_more.contains_key(&7));
    }

    impl T {
        /// A saved token's file, as claude-switch writes it; the tokens read again.
        fn token(&mut self, name: &str, value: &str) {
            let dir = self.app.m.out.tokens_dir.clone();
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(format!("{name}.json")), format!("{{\"env\":{{\"CLAUDE_CODE_OAUTH_TOKEN\":\"{value}\"}}}}")).unwrap();
            self.app.m.reload_tokens(true);
        }

        /// settings.json as claude-switch leaves it: the machine on `value` (None: the login account).
        fn machine(&mut self, value: Option<&str>) {
            let file = self.app.m.out.settings_file.clone();
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            let env = value.map(|v| format!("{{\"CLAUDE_CODE_OAUTH_TOKEN\":\"{v}\"}}")).unwrap_or_else(|| "{}".into());
            std::fs::write(file, format!("{{\"env\":{env}}}")).unwrap();
            self.app.m.reload_tokens(true);
        }

        fn token_arg(&self, name: &str) -> String {
            format!("--settings '{}/{name}.json'", self.app.m.out.tokens_dir.display())
        }
    }

    const LOGIN_ARG: &str = "--settings '{\"env\":{\"CLAUDE_CODE_OAUTH_TOKEN\":\"\"}}'";

    #[test]
    fn act_tokens_refresh() {
        let mut t = t("tokens-refresh");
        assert_eq!(t.app.m.tokens.label(), "login");
        let dir = t.app.m.out.tokens_dir.clone();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("b.json"), "{\"env\":{\"CLAUDE_CODE_OAUTH_TOKEN\":\"fake-oat-bbbbbb123456\"}}").unwrap();
        std::fs::create_dir_all(t.app.m.out.settings_file.parent().unwrap()).unwrap();
        std::fs::write(&t.app.m.out.settings_file, "{\"env\":{\"CLAUDE_CODE_OAUTH_TOKEN\":\"fake-oat-bbbbbb123456\"}}").unwrap();
        t.apply(vec![Act::TokensRefresh]);
        assert_eq!(t.app.m.tokens.label(), "b");
        assert_eq!(t.app.m.tokens.get("b").unwrap().last6, "123456");
        // what the model keeps is a name, six characters and a path: never the value
        assert!(!format!("{:?}", t.app.m.tokens.list).contains("bbbbbb12"));
        // a name for the /login account (written by claude-switch, read from next to the tokens folder) reaches the menus
        std::fs::write(dir.with_file_name("login-name"), "datnt\n").unwrap();
        t.apply(vec![Act::TokensRefresh]);
        assert_eq!(t.app.m.tokens.login_entry(), "datnt (login)");
        assert_eq!(t.app.m.tokens.label(), "b", "the machine is on a token: its name stays");
        // the old claude-switch's one token (token.env) is moved into the folder, as the script does
        std::fs::write(dir.with_file_name("token.env"), "CLAUDE_CODE_OAUTH_TOKEN=sk-ant-oat01-old111\n").unwrap();
        t.apply(vec![Act::TokensRefresh]);
        assert_eq!(t.app.m.tokens.get("main").map(|k| k.last6.as_str()), Some("old111"));
        assert!(t.toast().contains("saved as “main”"), "{}", t.toast());
    }

    #[test]
    fn act_reopen() {
        let mut t = t("reopen");
        t.token("b", "fake-oat-bbbbbb123456");
        let (a, b) = (t.tab(Some("s-alpha")), t.tab(Some("s-beta")));
        t.apply(vec![Act::Select(a)]);
        let old = t.app.m.tabs[a].id;
        t.apply(vec![Act::Reopen(a, Account::Token("b".into()))]);
        t.tick();
        assert_eq!(t.started().last().unwrap(), &format!("tab: claude --resume s-alpha {}", t.token_arg("b")));
        let tab = &t.app.m.tabs[a];
        assert_eq!((tab.account.clone(), tab.started_with.as_deref(), tab.session.as_deref()), (Account::Token("b".into()), Some("b"), Some("s-alpha")));
        assert_ne!(tab.id, old, "a new tab id: the old claude's hooks aren't the new one's");
        assert_eq!((t.app.m.tabs.len(), t.app.v.sel, t.app.m.tabs[b].session.as_deref()), (2, Some(a), Some("s-beta")), "same place, selection kept");
        t.apply(vec![Act::Reopen(a, Account::Login)]);
        t.tick();
        assert_eq!(t.started().last().unwrap(), &format!("tab: claude --resume s-alpha {LOGIN_ARG}"));
        assert_eq!(t.app.m.tabs[a].started_with.as_deref(), Some("login"));
        t.apply(vec![Act::Reopen(a, Account::Machine)]);
        t.tick();
        assert_eq!(t.started().last().unwrap(), "tab: claude --resume s-alpha");
        // a token whose file is gone: the machine's, and said so
        t.apply(vec![Act::Reopen(a, Account::Token("gone".into()))]);
        t.tick();
        assert_eq!(t.started().last().unwrap(), "tab: claude --resume s-alpha");
        assert_eq!(t.app.m.tabs[a].account, Account::Machine);
        assert!(t.toast().contains("“gone” is gone"), "{}", t.toast());
        // a name that isn't one never reaches a path
        t.apply(vec![Act::Reopen(a, Account::Token("../x".into()))]);
        t.tick();
        assert_eq!(t.app.m.tabs[a].account, Account::Machine);
        // Claude working in it: asked first, nothing started
        let n = t.started().len();
        t.app.m.tabs[a].state = State::Running;
        t.apply(vec![Act::Reopen(a, Account::Login)]);
        assert_eq!((t.started().len(), t.app.v.reopen_ask.clone().map(|(_, a)| a)), (n, Some(Account::Login)));
        // no session yet: nothing to resume
        let new = t.tab(None);
        t.apply(vec![Act::Reopen(new, Account::Login)]);
        assert_eq!(t.started().len(), n + 1, "only the new tab started");
        assert!(t.toast().contains("no session yet"), "{}", t.toast());
    }

    #[test]
    fn act_reopen_now() {
        let mut t = t("reopen-now");
        t.token("b", "fake-oat-bbbbbb123456");
        let a = t.tab(Some("s-alpha"));
        t.app.m.tabs[a].state = State::Running;
        let id = t.app.m.tabs[a].id;
        t.apply(vec![Act::ReopenNow(id, Account::Token("b".into()))]);
        t.tick();
        assert_eq!(t.started().last().unwrap(), &format!("tab: claude --resume s-alpha {}", t.token_arg("b")));
        assert!(t.app.m.tabs[a].state == State::Idle && t.app.m.tabs[a].account == Account::Token("b".into()));
        assert_eq!(t.toast(), "Reopened on b");
        let n = t.started().len();
        t.apply(vec![Act::ReopenNow(id, Account::Login)]);
        assert_eq!(t.started().len(), n, "the tab is gone under that id");
    }

    #[test]
    fn act_switch_machine() {
        let mut t = t("switch");
        t.token("b", "sk-ant-oat01-bbbbbb123456");
        let settings = t.app.m.out.settings_file.clone();
        std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
        std::fs::write(&settings, "{\"model\": \"opus\"}").unwrap();
        t.apply(vec![Act::SwitchMachine(Some("b".into()))]);
        assert_eq!(t.started(), ["claude -p (token …123456)"], "tried first, never the token whole");
        assert_eq!(t.app.m.switching.as_deref(), Some("b"));
        assert_eq!(t.app.m.tokens.label(), "login", "nothing written before the token is tried");
        // one at a time
        t.apply(vec![Act::SwitchMachine(None)]);
        assert_eq!(t.started().len(), 1);
        assert!(t.toast().contains("still being tried"), "{}", t.toast());
        // it works: settings.json written (its other settings kept), read again, said
        t.tick();
        assert_eq!(t.app.m.switching, None);
        assert_eq!(t.toast(), "Whole machine now on b");
        assert_eq!(tokens::machine_value(&settings).as_deref(), Some("sk-ant-oat01-bbbbbb123456"));
        assert!(std::fs::read_to_string(&settings).unwrap().contains("\"model\": \"opus\""));
        // back to /login: at once, nothing to try
        t.apply(vec![Act::SwitchMachine(None)]);
        assert_eq!(t.started().len(), 1);
        assert_eq!(t.toast(), "Whole machine now on login");
        assert_eq!(t.app.m.tokens.machine, tokens::Machine::Login);
        assert!(std::fs::read_to_string(&settings).unwrap().contains("\"model\": \"opus\""));
        // from a token no saved one has: it is kept as manual-<last 6>
        t.machine(Some("sk-ant-oat01-mmmmmm777777"));
        t.apply(vec![Act::SwitchMachine(None)]);
        assert_eq!(t.toast(), "Whole machine now on login · the token it was on is saved as “manual-777777”");
        assert!(t.app.m.tokens.get("manual-777777").is_some());
        // onto a saved token from one set by hand: that one is kept too (12-19: it was lost)
        t.machine(Some("sk-ant-oat01-hhhhhh555555"));
        t.apply(vec![Act::SwitchMachine(Some("b".into()))]);
        t.tick();
        assert_eq!(t.toast(), "Whole machine now on b · the token it was on is saved as “manual-555555”");
        assert_eq!(tokens::value_named(&t.app.m.out.tokens_dir, "manual-555555").as_deref(), Some("sk-ant-oat01-hhhhhh555555"));
        // a name that isn't one, a token that isn't saved, a file that isn't a setup-token token: nothing tried
        let n = t.started().len();
        t.token("odd", "fake-oat-x");
        t.apply(vec![Act::SwitchMachine(Some("--x".into())), Act::SwitchMachine(Some("gone".into()))]);
        assert_eq!(t.toast(), "No saved token “gone”");
        t.apply(vec![Act::SwitchMachine(Some("odd".into()))]);
        assert!(t.toast().contains("isn't a token"), "{}", t.toast());
        assert_eq!(t.started().len(), n);
    }

    #[test]
    fn a_failed_switch_says_why_and_the_demo_never_runs_it() {
        let mut t = t("switch-fail");
        t.token("b", "sk-ant-oat01-bbbbbb123456");
        t.machine(Some("sk-ant-oat01-mmmmmm777777"));
        let settings = std::fs::read_to_string(&t.app.m.out.settings_file).unwrap();
        t.app.m.out.switch = SwitchBy::Never;
        t.apply(vec![Act::SwitchMachine(Some("b".into()))]);
        t.tick();
        assert!(t.toast().starts_with("Couldn't switch: demo"), "{}", t.toast());
        t.apply(vec![Act::SwitchMachine(None)]);
        assert!(t.toast().starts_with("Couldn't switch: demo"), "{}", t.toast());
        t.apply(vec![Act::AddToken("c".into(), "sk-ant-oat01-cccccc".into())]);
        t.tick();
        assert!(t.toast().starts_with("Couldn't add “c”: demo"), "{}", t.toast());
        assert!(t.started().is_empty(), "{:?}", t.started());
        assert_eq!(std::fs::read_to_string(&t.app.m.out.settings_file).unwrap(), settings, "the machine untouched");
        assert!(t.app.m.tokens.get("c").is_none() && t.app.m.tokens.get("manual-777777").is_none(), "no token saved");
    }

    #[test]
    fn act_reopen_stale() {
        let mut t = t("stale");
        t.token("b", "fake-oat-bbbbbb123456");
        let (a, b, c) = (t.tab(Some("s-alpha")), t.tab(Some("s-beta")), t.tab(None));
        let _ = c;
        t.app.m.tabs[b].state = State::Running;
        assert!(t.app.m.stale_tabs().is_empty());
        // the machine moves to b: the tabs started on login are stale (the new one has no session)
        t.machine(Some("fake-oat-bbbbbb123456"));
        assert_eq!(t.app.m.stale_tabs(), vec![0, 1], "the tab with no session can't be reopened: not counted");
        t.app.m.tabs[a].account = Account::Login;
        assert_eq!(t.app.m.stale_tabs(), vec![1], "a tab on its own account is never stale");
        t.app.m.tabs[a].account = Account::Machine;
        let n = t.started().len();
        t.apply(vec![Act::ReopenStale]);
        let toast = t.toast();
        t.tick();
        assert_eq!(t.started().len(), n + 1, "only the idle one");
        assert_eq!(t.started().last().unwrap(), "tab: claude --resume s-alpha");
        assert_eq!(t.app.m.tabs[a].started_with.as_deref(), Some("b"));
        assert!(toast.starts_with("Reopened 1 tab ·") && toast.contains("“beta” (Claude is working)"), "{toast}");
        assert_eq!(t.app.m.stale_tabs(), vec![1]);
    }

    #[test]
    fn a_reopening_tab_waits_for_its_claude_to_end() {
        let mut t = t("reopen-wait");
        let (a, b) = (t.tab(Some("s-alpha")), t.tab(Some("s-beta")));
        t.apply(vec![Act::Select(a)]);
        let (old, n) = (t.app.m.tabs[a].id, t.started().len());
        t.apply(vec![Act::Reopen(a, Account::Login)]);
        // its claude hasn't ended: nothing resumed, and the tab isn't swept away
        t.app.m.tabs[a].term.exited = false;
        t.tick();
        assert_eq!((t.started().len(), t.app.m.tabs.len(), t.app.m.tabs[a].id), (n, 2, old));
        assert!(t.app.m.tabs[a].reopening.is_some());
        // still not ended after 10 s: said once, still waiting
        t.app.m.tabs[a].reopening.as_mut().unwrap().since -= 11.0;
        t.tick();
        assert!(t.toast().contains("hasn't ended yet"), "{}", t.toast());
        assert_eq!((t.started().len(), t.app.m.tabs.len()), (n, 2));
        // ended: resumed in the same place, selection kept
        t.app.m.tabs[a].term.exited = true;
        t.tick();
        assert_eq!(t.started().last().unwrap(), &format!("tab: claude --resume s-alpha {LOGIN_ARG}"));
        assert_eq!((t.app.m.tabs.len(), t.app.v.sel, t.app.m.tabs[b].session.as_deref()), (2, Some(a), Some("s-beta")));
        assert!(t.app.m.tabs[a].reopening.is_none() && t.app.m.tabs[a].id != old);
    }

    #[test]
    fn a_reopen_that_cannot_start_closes_the_tab_and_says_so() {
        let mut t = t("reopen-fail");
        let a = t.tab(Some("s-alpha"));
        t.apply(vec![Act::Reopen(a, Account::Login)]);
        t.app.m.out.broken_shell = true;
        t.tick();
        assert!(t.app.m.tabs.is_empty(), "the tab stays dead otherwise");
        assert_eq!(t.toast(), "couldn't reopen alpha; it's in Recent");
    }

    #[test]
    fn a_failed_reopen_before_another_tab_does_not_panic() {
        let mut t = t("reopen-fail-two");
        let a = t.tab(Some("s-alpha"));
        t.tab(Some("s-beta"));
        t.apply(vec![Act::Reopen(a, Account::Login)]);
        t.app.m.out.broken_shell = true;
        t.tick(); // closing tab 0 shifts tab 1 down: indexing past the end panicked
        assert_eq!(t.app.m.tabs.len(), 1);
        assert_eq!(t.app.m.tabs[0].session.as_deref(), Some("s-beta"));
    }

    #[test]
    fn a_tab_is_old_when_the_token_changed_not_when_it_was_renamed() {
        let mut t = t("stale-key");
        t.token("b", "fake-oat-bbbbbb123456");
        t.machine(Some("fake-oat-bbbbbb123456"));
        let a = t.tab(Some("s-alpha"));
        assert_eq!(t.app.m.tabs[a].started_key.as_deref(), Some("123456"));
        // the file renamed, then the token saved under no name at all: the same token
        std::fs::rename(t.app.m.out.token_file("b"), t.app.m.out.token_file("renamed")).unwrap();
        t.app.m.reload_tokens(true);
        assert!(t.app.m.stale_tabs().is_empty(), "renamed, not changed");
        std::fs::remove_file(t.app.m.out.token_file("renamed")).unwrap();
        t.app.m.reload_tokens(true);
        assert!(t.app.m.stale_tabs().is_empty(), "no name now, same token");
        // a tab from before keys: unknown, not old
        t.app.m.tabs[a].started_key = None;
        t.machine(Some("fake-oat-cccccc999999"));
        assert!(t.app.m.stale_tabs().is_empty());
        t.app.m.tabs[a].started_key = Some("123456".into());
        assert_eq!(t.app.m.stale_tabs(), vec![a], "another token");
        // a token called login isn't the /login account
        t.token("login", "fake-oat-llllll000000");
        t.machine(Some("fake-oat-llllll000000"));
        t.app.m.tabs[a].started_key = Some("login".into());
        assert_eq!(t.app.m.stale_tabs(), vec![a]);
    }

    #[test]
    fn a_switch_still_running_is_waited_for() {
        let mut t = t("switch-later");
        let (tx, rx) = std::sync::mpsc::channel();
        *t.app.m.switch_job.get() = Some(SwitchJob { rx, then: Then::Add { name: "b".into(), value: "sk-ant-oat01-bbbbbb".into() } });
        t.app.m.switching = Some("trying b".into());
        // ticks before the check answers keep the job and its label
        t.tick();
        t.tick();
        assert_eq!(t.app.m.switching.as_deref(), Some("trying b"));
        assert!(t.app.m.switch_job.get().is_some());
        assert!(tx.send(Err("bad token".into())).is_ok(), "the reply has someone to go to");
        t.tick();
        assert_eq!(t.app.m.switching, None);
        assert_eq!(t.toast(), "Couldn't add “b”: bad token");
        assert!(t.app.m.tokens.get("b").is_none(), "a token that failed isn't saved");
    }

    #[test]
    fn act_add_token() {
        let mut t = t("add");
        t.apply(vec![Act::AddToken("b".into(), "export CLAUDE_CODE_OAUTH_TOKEN='sk-ant-oat01-SECRETSECRET'\n".into())]);
        assert_eq!(t.started(), ["claude -p (token …SECRET)"], "tried first, as pasted but cleaned");
        assert!(!t.started().iter().any(|l| l.contains("SECRETSECRET")), "never the token whole");
        assert!(t.app.m.tokens.get("b").is_none(), "saved once it works");
        t.tick();
        assert_eq!(t.toast(), "Saved token “b”");
        assert_eq!(t.app.m.tokens.get("b").unwrap().last6, "SECRET");
        assert_eq!(tokens::value_named(&t.app.m.out.tokens_dir, "b").as_deref(), Some("sk-ant-oat01-SECRETSECRET"));
        // replaced while the whole machine is on it: the machine moves to the new one
        t.machine(Some("sk-ant-oat01-SECRETSECRET"));
        t.apply(vec![Act::AddToken("b".into(), "sk-ant-oat01-NEWNEW654321".into())]);
        t.tick();
        assert_eq!(t.toast(), "Replaced token “b” · the whole machine was on it: now on the new one");
        assert_eq!(tokens::machine_value(&t.app.m.out.settings_file).as_deref(), Some("sk-ant-oat01-NEWNEW654321"));
        assert_eq!(t.app.m.tokens.label(), "b");
        assert_eq!(t.app.m.tokens.get("manual-SECRET"), None, "replaced on purpose: no copy of the old one");
        // a store that fails: the machine stays on the token it was on
        t.machine(Some("sk-ant-oat01-NEWNEW654321"));
        std::fs::create_dir(t.app.m.out.tokens_dir.join(format!(".b.json.{}.tmp", std::process::id()))).unwrap();
        t.apply(vec![Act::AddToken("b".into(), "sk-ant-oat01-THIRDTHIRD99".into())]);
        t.tick();
        assert!(t.toast().starts_with("Couldn't add “b”: can't save token b"), "{}", t.toast());
        assert_eq!(tokens::machine_value(&t.app.m.out.settings_file).as_deref(), Some("sk-ant-oat01-NEWNEW654321"), "settings.json not moved to a token kept nowhere");
        assert_eq!(tokens::value_named(&t.app.m.out.tokens_dir, "b").as_deref(), Some("sk-ant-oat01-NEWNEW654321"));
        // not a name, no token, not a setup-token token, the /login account's name: nothing tried
        std::fs::write(t.app.m.out.tokens_dir.with_file_name("login-name"), "me\n").unwrap();
        t.app.m.reload_tokens(true);
        let n = t.started().len();
        t.apply(vec![Act::AddToken("a b".into(), "sk-ant-oat01-x".into()), Act::AddToken("c".into(), "  ".into())]);
        assert_eq!(t.toast(), "Needs a name (letters, digits, . _ -) and a token");
        t.apply(vec![Act::AddToken("c".into(), "sk-ant-api03-x".into())]);
        assert!(t.toast().starts_with("Not a token from"), "{}", t.toast());
        t.apply(vec![Act::AddToken("me".into(), "sk-ant-oat01-x".into())]);
        assert!(t.toast().contains("/login account's name"), "{}", t.toast());
        assert_eq!(t.started().len(), n);
    }

    #[test]
    fn tabs_json_from_before_tokens_loads() {
        let old = r#"[{"cwd":"/x","session":"s","tab":3,"sid":9,"seen":true},{"cwd":"/y","session":null}]"#;
        let saved: Vec<Saved> = serde_json::from_str(old).unwrap();
        assert_eq!((saved[0].account.clone(), saved[0].started_with.clone()), (Account::Machine, None));
        let now = Saved { cwd: "/x".into(), session: None, tab: 1, sid: None, seen: false, account: Account::Token("b".into()), started_with: Some("b".into()), started_key: Some("123456".into()), window: Default::default() };
        let back: Saved = serde_json::from_str(&serde_json::to_string(&now).unwrap()).unwrap();
        assert_eq!((back.account, back.started_with.as_deref(), back.started_key.as_deref()), (Account::Token("b".into()), Some("b"), Some("123456")));
        assert_eq!(saved[0].started_key, None, "an old file: unknown");
    }

    /// Tab `i`'s tool windows: Git, Terminal, and the maximized one.
    fn open(t: &T, i: usize) -> (bool, bool, Option<Tool>) {
        let w = t.app.m.tabs[i].tools;
        (w.git, w.terminal, w.max)
    }

    #[test]
    fn act_tool() {
        let mut t = t("tool");
        let i = t.tab(Some("s-alpha"));
        let id = t.app.m.tabs[i].id;
        // the first Terminal starts a shell in the session's folder, and gets the keyboard
        t.apply(vec![Act::Tool(id, Tool::Terminal, true)]);
        assert_eq!(t.started().last().unwrap(), &format!("shell: {}", t.work()));
        assert_eq!((open(&t, i), t.app.m.tabs[i].shells.panes().len()), ((false, true, None), 1));
        t.app.m.tabs[i].shells.panes_mut()[0].term.focus_next = false;
        t.app.m.tabs[i].term.focus_next = false;
        t.app.pass_refocus(&t.ctx);
        assert!(t.app.m.tabs[i].shells.panes()[0].term.focus_next && !t.app.m.tabs[i].term.focus_next);
        // hidden and shown again: the same shell
        let n = t.started().len();
        t.apply(vec![Act::ToolMax(id, Tool::Terminal), Act::Tool(id, Tool::Terminal, false)]);
        assert_eq!((open(&t, i), t.app.m.tabs[i].shells.panes().len()), ((false, false, None), 1));
        t.app.pass_refocus(&t.ctx);
        assert!(t.app.m.tabs[i].term.focus_next, "hidden: the keyboard is Claude's again");
        t.apply(vec![Act::Tool(id, Tool::Git, true), Act::Tool(id, Tool::Terminal, true)]);
        assert_eq!((t.started().len(), t.app.m.tabs[i].shells.panes().len()), (n, 1));
        // both at once; each is hidden on its own
        assert_eq!(open(&t, i), (true, true, None));
        t.apply(vec![Act::Tool(id, Tool::Git, false)]);
        assert_eq!(open(&t, i), (false, true, None));
        assert!(t.app.m.tabs[i].in_shell, "the keyboard stays in the shell");
        // another session has its own
        let b = t.tab(None);
        assert_eq!((open(&t, b), t.app.m.tabs[b].shells.is_empty()), ((false, false, None), true));
        // a shell that can't start: said, and no empty window
        t.app.m.out.broken_shell = true;
        t.apply(vec![Act::Tool(t.app.m.tabs[b].id, Tool::Terminal, true), Act::Tool(77, Tool::Git, true)]);
        assert_eq!(open(&t, b), (false, false, None));
        assert!(t.toast().starts_with("couldn't start a shell"), "{}", t.toast());
    }

    #[test]
    fn a_shell_starts_in_the_repo_claude_works_in() {
        let mut t = t("shell-dir");
        let i = t.tab(Some("s-alpha"));
        let id = t.app.m.tabs[i].id;
        let repo = t.root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let repo = repo.to_string_lossy().into_owned();
        let path = t.app.m.sessions[0].path.clone();
        t.app.m.watch.repos.insert(path.clone(), vec![repo.clone(), t.work()]);
        t.apply(vec![Act::ShellNew(id)]);
        assert_eq!(t.started().last().unwrap(), &format!("shell: {repo}"));
        // that repo deleted since: the session's folder
        t.app.m.watch.repos.insert(path, vec!["/no/such/repo".into()]);
        t.apply(vec![Act::ShellNew(id)]);
        assert_eq!(t.started().last().unwrap(), &format!("shell: {}", t.work()));
    }

    #[test]
    fn act_tool_max() {
        let mut t = t("tool-max");
        let i = t.tab(None);
        let id = t.app.m.tabs[i].id;
        t.apply(vec![Act::ToolMax(id, Tool::Git)]);
        assert_eq!(open(&t, i), (false, false, None), "nothing to maximize");
        t.apply(vec![Act::Tool(id, Tool::Git, true), Act::ToolMax(id, Tool::Git)]);
        assert_eq!(open(&t, i), (true, false, Some(Tool::Git)));
        assert!(t.app.v.covered(&t.app.m, i), "Claude's terminal is hidden: what it says still counts as unseen");
        t.apply(vec![Act::ToolMax(id, Tool::Git)]);
        assert!(t.app.m.tabs[i].tools.max.is_none() && !t.app.v.covered(&t.app.m, i));
        // the other one asked for: both, and Claude; it maximized, then hidden: the first one is there again
        t.apply(vec![Act::ToolMax(id, Tool::Git), Act::Tool(id, Tool::Terminal, true)]);
        assert_eq!(open(&t, i), (true, true, None));
        t.apply(vec![Act::ToolMax(id, Tool::Terminal)]);
        let tools = t.app.m.tabs[i].tools;
        assert!(tools.shown(Tool::Terminal) && !tools.shown(Tool::Git));
        t.apply(vec![Act::Tool(id, Tool::Terminal, false)]);
        assert_eq!(open(&t, i), (true, false, None));
    }

    use crate::git::tests::{Repo, file, repo};
    use crate::git::{Change, Data, DiffOf, Log};

    /// A repo of the test's own with two commits, and a tab whose Git window shows it.
    fn git_tab(t: &mut T, name: &str) -> (usize, Repo) {
        let r = repo(name);
        r.write("a.txt", "one\n");
        r.commit("first");
        r.write("a.txt", "two\n");
        r.commit("second");
        let i = t.tab(Some("s-alpha"));
        let id = t.app.m.tabs[i].id;
        t.apply(vec![Act::Tool(id, Tool::Git, true)]);
        let root = r.root();
        let log = crate::git::tests::on(move |b| git::log(b, &root).unwrap());
        t.app.m.git.data = Data { tab: id, repos: vec![r.root()], root: Some(r.root()), branch: log.branch.clone(), log: Some(std::sync::Arc::new(log)), ..Default::default() };
        (i, r)
    }

    /// The commit or push under way, to its end.
    fn git_ends(t: &mut T) {
        assert!(t.app.m.git_busy.is_some(), "nothing was started");
        assert!(eventually(|| {
            t.app.git_done(&t.ctx);
            t.app.m.git_busy.is_none()
        }));
    }

    #[test]
    fn act_git_open() {
        let mut t = t("git-open");
        let (i, r) = git_tab(&mut t, "act-git-open");
        let id = t.app.m.tabs[i].id;
        t.apply(vec![Act::Tool(id, Tool::Git, false), Act::GitOpen(77, r.root())]);
        assert_eq!(open(&t, i), (false, false, None));
        t.apply(vec![Act::GitOpen(id, r.root())]);
        assert_eq!((open(&t, i), t.app.git_want(i).pick), ((true, false, None), Some(r.root())), "on the repo the branch is of");
        // behind the maximized shells: in front
        t.apply(vec![Act::Tool(id, Tool::Terminal, true), Act::ToolMax(id, Tool::Terminal), Act::GitOpen(id, r.root())]);
        assert_eq!(open(&t, i), (true, true, None));
    }

    /// The branch in the status bar: its list opens over it, a branch picked opens Git, and the keyboard goes back to
    /// Claude; not while Esc is still held.
    #[test]
    fn the_branch_in_the_status_bar_lists_the_branches() {
        let mut t = t("branch-chip");
        let (i, r) = git_tab(&mut t, "app-branch-chip");
        r.git(&["branch", "other", "HEAD~1"]);
        let root = r.root();
        let log = crate::git::tests::on(move |b| git::log(b, &root).unwrap());
        t.app.m.git.data.log = Some(std::sync::Arc::new(log));
        t.apply(vec![Act::Tool(t.app.m.tabs[i].id, Tool::Git, false)]);
        t.frame(&[]);
        assert!(!t.app.git_want(i).open, "nothing but the branch is read");
        let name = format!("{} · main", r.root().rsplit('/').next().unwrap());
        let click = |t: &mut T, name: &str| {
            let at = lowest(t, name);
            drag(t, at, at);
        };
        click(&mut t, &name);
        assert!(t.app.v.branch_menu && t.app.git_want(i).open, "the branches are read");
        assert!(lowest(&mut t, "other").y < lowest(&mut t, &name).y);
        assert_eq!(open(&t, i), (false, false, None));
        // Esc: closed, and Claude's terminal has the keyboard once the key is up
        let esc = |t: &mut T, pressed, repeat| {
            draw(t, vec![egui::Event::Key { key: Key::Escape, physical_key: None, pressed, repeat, modifiers: Modifiers::NONE }]);
        };
        esc(&mut t, true, false);
        for _ in 0..3 {
            esc(&mut t, true, true);
            assert!(!t.app.v.branch_menu && !t.app.v.claude_focus, "a held Esc would interrupt Claude");
        }
        esc(&mut t, false, false);
        t.frame(&[]);
        t.frame(&[]);
        assert!(t.app.v.claude_focus);
        // picked: Git, on it
        click(&mut t, &name);
        click(&mut t, "other");
        assert_eq!((open(&t, i), t.app.v.branch_menu), ((true, false, None), false));
        assert_eq!(t.app.m.tabs[i].git_at, Some(r.root()));
        t.frame(&[]);
        t.frame(&[]);
        assert!(t.app.v.claude_focus);
        // opened before its branches are read, and after a search with few: as high as they need
        let tall = |t: &mut T| {
            draw(t, vec![]);
            draw(t, vec![]);
            let all = draw(t, vec![]);
            (0..9).all(|n| all.iter().any(|x| x.0 == format!("b{n}")))
        };
        for n in 0..9 {
            r.git(&["branch", &format!("b{n}")]);
        }
        let root = r.root();
        let log = std::sync::Arc::new(crate::git::tests::on(move |b| git::log(b, &root).unwrap()));
        t.app.m.git.data.log = None;
        click(&mut t, &name);
        draw(&mut t, vec![]);
        t.app.m.git.data.log = Some(log);
        assert!(tall(&mut t), "the list kept the height it had while reading");
        draw(&mut t, vec![egui::Event::Text("b1".into())]);
        assert!(!tall(&mut t));
        draw(&mut t, vec![egui::Event::Key { key: Key::Backspace, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }]);
        assert!(tall(&mut t));
        click(&mut t, &name);
        // a second click on it closes it
        click(&mut t, &name);
        assert!(t.app.v.branch_menu);
        click(&mut t, &name);
        assert!(!t.app.v.branch_menu);
    }

    #[test]
    fn act_git_repo() {
        let mut t = t("git-repo");
        let (i, _r) = git_tab(&mut t, "act-repo");
        let id = t.app.m.tabs[i].id;
        let path = t.app.m.sessions[0].path.clone();
        t.app.m.watch.repos.insert(path, vec!["/r/new".into(), "/r/old".into()]);
        t.app.m.tabs[i].git_at = Some("/r/old".into());
        assert_eq!(t.app.git_want(i).pick.as_deref(), Some("/r/old"), "the one it was opened on, though Claude went elsewhere");
        t.apply(vec![Act::GitRepo(id, Some("/x".into())), Act::GitRepo(77, Some("/y".into()))]);
        assert_eq!((t.app.m.tabs[i].git_pick.as_deref(), t.app.git_want(i).pick.as_deref()), (Some("/x"), Some("/x")));
        assert_eq!((t.app.git_want(i).commit, t.app.git_want(i).diff), (None, None), "what is picked in the last repo isn't asked of this one");
        // the newest: followed again
        t.apply(vec![Act::GitRepo(id, Some("/r/new".into()))]);
        assert_eq!((&t.app.m.tabs[i].git_pick, t.app.git_want(i).pick, &t.app.git_want(i).repos[0]), (&None, None, &"/r/new".to_string()));
        // opened anew: on the newest
        t.app.m.tabs[i].git_at = Some("/r/old".into());
        t.apply(vec![Act::Tool(id, Tool::Git, false), Act::Tool(id, Tool::Git, true)]);
        assert_eq!(t.app.m.tabs[i].git_at, None);
    }

    #[test]
    fn act_commit() {
        let mut t = t("commit");
        let (_, r) = git_tab(&mut t, "act-commit");
        r.write("a.txt", "three\n");
        r.write("b.txt", "new\n");
        let view = |t: &mut T| t.app.v.git.entry(r.root()).or_default().failed.clone();
        t.apply(vec![Act::Commit(r.root(), git::ToCommit { files: vec![file("a.txt", Change::Modified)], merging: false, message: "third".into() }, false), Act::PushAsk(r.root())]);
        assert!(t.toast().contains("Committing…"), "one thing at a time: {}", t.toast());
        git_ends(&mut t);
        assert!(t.toast().starts_with("Committed "), "{}", t.toast());
        assert_eq!((r.git(&["log", "--format=%s", "-1"]), r.git(&["status", "--porcelain"])), ("third".into(), "?? b.txt".into()));
        assert_eq!((view(&mut t), t.app.v.push_ask.is_some()), (None, false));
        // refused: said, and the message stays
        t.apply(vec![Act::Commit(r.root(), git::ToCommit { files: vec![file("gone.txt", Change::Modified)], merging: false, message: "fourth".into() }, true)]);
        git_ends(&mut t);
        assert_eq!((t.toast(), t.app.v.push_ask.is_some()), ("Nothing was committed: the Git window says why".into(), false));
        assert!(view(&mut t).unwrap().contains("gone.txt"));
        // Commit and Push: committed though there is nowhere to push it
        t.apply(vec![Act::Commit(r.root(), git::ToCommit { files: vec![file("b.txt", Change::Untracked)], merging: false, message: "fifth".into() }, true)]);
        assert_eq!(view(&mut t), None, "an old failure isn't this one's");
        git_ends(&mut t);
        assert!(t.toast().starts_with("Committed ") && t.toast().contains("Not pushed"), "{}", t.toast());
        assert_eq!(r.git(&["log", "--format=%s", "-1"]), "fifth");
    }

    #[test]
    fn act_push_ask() {
        let mut t = t("push-ask");
        let (_, r) = git_tab(&mut t, "act-push-ask");
        r.git(&["init", "-q", "--bare", "../there.git"]);
        r.git(&["remote", "add", "origin", "../there.git"]);
        t.apply(vec![Act::PushAsk(r.root())]);
        git_ends(&mut t);
        let (root, p) = t.app.v.push_ask.clone().expect("it is shown first");
        assert_eq!((root, p.to.as_str(), p.new, p.commits.len(), t.app.v.dialog_open()), (r.root(), "main", true, 2, true));
        assert_eq!(r.git(&["ls-remote", "origin"]), "", "nothing is sent before it is confirmed");
        t.frame(&[]); // the dialog draws
    }

    #[test]
    fn act_patch_ask() {
        let mut t = t("patch-ask");
        let (_, r) = git_tab(&mut t, "act-patch-ask");
        let of = crate::git::PatchOf::Commits(vec![r.git(&["rev-parse", "HEAD"])]);
        let ask = || Act::PatchAsk(r.root(), of.clone(), "Fix: the parser".into());
        t.apply(vec![ask()]);
        let work = PathBuf::from(t.work());
        let path = |t: &T| PathBuf::from(cs::folders::expand(&t.app.v.patch_dlg.as_ref().unwrap().path, &cs::home()));
        assert_eq!(path(&t), work.join("Fix_the_parser.patch"));
        assert!(t.app.v.dialog_open() && !path(&t).exists(), "nothing is written before it is said where");
        // a name that is taken; and the folder used last
        std::fs::write(path(&t), "mine").unwrap();
        t.apply(vec![ask()]);
        assert_eq!(path(&t), work.join("Fix_the_parser-2.patch"));
        t.app.v.ui.patch_dir = Some(t.root.to_string_lossy().into());
        t.apply(vec![ask()]);
        assert_eq!(path(&t), t.root.join("Fix_the_parser.patch"));
        // Esc: nothing
        for _ in 0..3 {
            t.frame(&[]);
        }
        press(&mut t, Key::Escape);
        assert!(t.app.v.patch_dlg.is_none() && t.app.m.git_busy.is_none());
    }

    #[test]
    fn act_patch_make() {
        let mut t = t("patch-make");
        let (_, r) = git_tab(&mut t, "act-patch-make");
        let of = crate::git::PatchOf::Commits(vec![r.git(&["rev-parse", "HEAD"])]);
        t.apply(vec![Act::PatchAsk(r.root(), of.clone(), "second".into())]);
        let file = PathBuf::from(t.work()).join("second.patch");
        // Enter in the dialog
        for _ in 0..3 {
            t.frame(&[]);
        }
        press(&mut t, Key::Enter);
        assert_eq!(t.app.running(), 0, "it changes nothing: quitting needn't wait for it");
        git_ends(&mut t);
        assert!(std::fs::read_to_string(&file).unwrap().contains("Subject: [PATCH] second"));
        assert!(t.toast().starts_with("Saved ") && t.toast().ends_with("second.patch") && t.app.v.patch_dlg.is_none(), "{}", t.toast());
        assert_eq!(t.app.v.ui.patch_dir, Some(t.work()));
        // a file that is there is never replaced, and the dialog says so
        t.apply(vec![Act::PatchAsk(r.root(), of.clone(), "second".into())]);
        std::fs::write(&file, "mine").unwrap();
        t.apply(vec![Act::PatchMake(r.root(), of.clone(), Some(file.to_string_lossy().into()))]);
        git_ends(&mut t);
        assert!(t.app.v.patch_dlg.as_ref().unwrap().why.contains("already"));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "mine");
        t.apply(vec![Act::PatchMake(r.root(), of.clone(), Some("fix.patch".into()))]);
        assert!(t.app.m.git_busy.is_none() && t.app.v.patch_dlg.as_ref().unwrap().why.contains("whole path"));
        // the clipboard
        t.apply(vec![Act::PatchMake(r.root(), of, None)]);
        let mut copied: Vec<String> = vec![];
        assert!(eventually(|| {
            t.ctx.begin_pass(egui::RawInput::default());
            t.app.git_done(&t.ctx);
            let mut out = t.ctx.end_pass();
            out.textures_delta.clear();
            copied.extend(out.platform_output.commands.iter().filter_map(|c| if let egui::OutputCommand::CopyText(t) = c { Some(t.clone()) } else { None }));
            t.app.m.git_busy.is_none()
        }));
        assert!(copied.len() == 1 && copied[0].contains("Subject: [PATCH] second"));
        assert_eq!((t.toast().as_str(), t.app.v.patch_dlg.is_none()), ("Copied the patch of 1 commit", true));
    }

    #[test]
    fn keys_meant_for_claude_never_confirm_a_push() {
        let mut t = t("push-keys");
        let (_, r) = git_tab(&mut t, "app-push-keys");
        r.git(&["init", "-q", "--bare", "../there.git"]);
        r.git(&["remote", "add", "origin", "../there.git"]);
        t.frame(&[]);
        // it comes up by itself, a while after it was asked for
        t.apply(vec![Act::PushAsk(r.root())]);
        git_ends(&mut t);
        for _ in 0..3 {
            t.frame(&[]);
        }
        for key in [Key::Space, Key::Enter] {
            press(&mut t, key);
        }
        assert!(t.app.v.push_ask.is_some() && t.app.m.git_busy.is_none(), "it still asks");
        // Esc, and the keyboard is Claude's again
        press(&mut t, Key::Escape);
        t.frame(&[]);
        assert!(t.app.v.push_ask.is_none() && t.app.m.git_busy.is_none() && t.app.v.claude_focus);
        // chosen with Tab it can be pressed
        t.apply(vec![Act::PushAsk(r.root())]);
        git_ends(&mut t);
        for _ in 0..3 {
            t.frame(&[]);
        }
        for key in [Key::Tab, Key::Enter] {
            press(&mut t, key);
        }
        git_ends(&mut t);
        assert_eq!((t.toast(), t.app.v.push_ask.is_none()), ("Pushed to origin/main".into(), true));
        t.frame(&[]);
        assert!(t.app.v.claude_focus);
    }

    #[test]
    fn the_git_window_stays_on_the_repo_it_was_opened_on() {
        let mut t = t("git-at");
        let (i, _r) = git_tab(&mut t, "app-git-at");
        let id = t.app.m.tabs[i].id;
        let path = t.app.m.sessions[0].path.clone();
        t.app.v.sel = Some(i);
        t.app.m.watch = crate::subtasks::Watch::new(&t.ctx, false); // what it has read is said here
        // its transcript isn't read yet (the app just started): what the reader has is the session's folder's
        t.app.m.git.data.root = Some("/r/folder".into());
        t.tick();
        assert_eq!(t.app.m.tabs[i].git_at, None);
        t.app.m.watch.repos.insert(path.clone(), vec!["/r/new".into(), "/r/old".into()]);
        t.tick();
        assert_eq!(t.app.m.tabs[i].git_at.as_deref(), Some("/r/new"));
        // Claude goes elsewhere: it stays; picked, it goes there, though the reader's data is the old one's still
        t.app.m.watch.repos.insert(path.clone(), vec!["/r/old".into(), "/r/new".into()]);
        t.tick();
        assert_eq!(t.app.git_want(i).pick.as_deref(), Some("/r/new"));
        t.apply(vec![Act::GitRepo(id, Some("/r/old".into()))]);
        t.tick();
        assert_eq!((&t.app.m.tabs[i].git_pick, t.app.git_want(i).pick.as_deref()), (&None, Some("/r/old")));
        // hidden: the status bar's branch is of the repo Claude works in, wherever that is now
        t.app.m.watch.repos.insert(path.clone(), vec!["/r/new".into()]);
        t.apply(vec![Act::Tool(id, Tool::Git, false)]);
        assert_eq!(t.app.git_want(i).pick, None);
        // opened anew: where Claude works now
        t.apply(vec![Act::Tool(id, Tool::Git, true)]);
        t.tick();
        assert_eq!(t.app.git_want(i).pick.as_deref(), Some("/r/new"));
        // a session that worked in no repo: its folder's, once the reader says which
        t.app.m.watch.repos.insert(path, vec![]);
        t.app.m.tabs[i].git_at = None;
        t.app.m.git.data = Data { tab: id, repos: vec!["/r/folder".into()], root: Some("/r/folder".into()), ..Default::default() };
        t.tick();
        assert_eq!(t.app.m.tabs[i].git_at.as_deref(), Some("/r/folder"));
    }

    #[test]
    fn a_push_planned_before_a_new_commit_is_shown_again() {
        let mut t = t("push-moved");
        let (_, r) = git_tab(&mut t, "app-push-moved");
        r.git(&["init", "-q", "--bare", "../there.git"]);
        r.git(&["remote", "add", "origin", "../there.git"]);
        t.apply(vec![Act::PushAsk(r.root())]);
        git_ends(&mut t);
        let (root, p) = t.app.v.push_ask.take().unwrap();
        r.write("a.txt", "Claude's\n");
        r.commit("third");
        t.apply(vec![Act::PushNow(root, p)]);
        git_ends(&mut t);
        let (_, p) = t.app.v.push_ask.as_ref().expect("asked again");
        assert_eq!((p.commits.len(), r.git(&["ls-remote", "origin"])), (3, String::new()));
        assert!(t.toast().contains("main has changed"), "{}", t.toast());
    }

    #[test]
    fn quitting_and_restarting_wait_for_a_commit() {
        let mut t = t("busy-git");
        let (_, r) = git_tab(&mut t, "app-busy");
        // reading isn't worth waiting for
        t.app.m.git_busy = Some("Reading…".into());
        assert_eq!(t.app.running(), 0);
        t.app.m.git_busy = Some("Committing…".into());
        assert_eq!(t.app.running(), 1);
        let cmds = t.apply(vec![Act::Quit]);
        assert!(t.app.v.quit_ask && !closes(&cmds));
        t.frame(&[]); // it draws
        t.app.v.quit_ask = false;
        let cmds = t.apply(vec![Act::Restart]);
        assert!(!t.app.m.allow_quit && !closes(&cmds));
        assert!(!crate::ptyd::RESTART.load(std::sync::atomic::Ordering::Relaxed) && t.toast().contains("Committing…"), "{}", t.toast());
        t.app.m.git_busy = None;
        // a message being written comes back with the app
        let file = t.root.join("ui.json");
        t.app.v.ui_file = Some(file.clone());
        t.app.v.git.insert(r.root(), GitView::with("half a message".into()));
        t.app.v.git.insert("/r/none".into(), GitView::default());
        t.apply(vec![Act::QuitNow]);
        let ui: UiPrefs = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(ui.drafts.len(), 1);
        let v = View::new(ui, None, false);
        assert_eq!(v.git[&r.root()].draft(), Some("half a message"));
    }

    #[test]
    fn close_in_the_git_window_hides_it() {
        let mut t = t("git-close");
        let (i, _r) = git_tab(&mut t, "app-git-close");
        t.app.v.sel = Some(i);
        t.frame(&[]);
        // the keyboard is the window's: a click in its fields took it from Claude
        t.ctx.memory_mut(|m| m.stop_text_input());
        t.frame(&[]);
        t.frame(&[(APP, Key::W)]);
        assert_eq!((t.app.m.tabs.len(), open(&t, i), t.app.v.close_ask), (1, (false, false, None), None));
        // Claude's: the session, as ever
        t.apply(vec![Act::Tool(t.app.m.tabs[i].id, Tool::Git, true)]);
        t.frame(&[]);
        t.frame(&[]);
        t.frame(&[(APP, Key::W)]);
        assert!(t.app.m.tabs.is_empty() || t.app.v.close_ask.is_some());
    }

    #[test]
    fn act_push_now() {
        let mut t = t("push-now");
        let (_, r) = git_tab(&mut t, "act-push-now");
        r.git(&["init", "-q", "--bare", "../there.git"]);
        r.git(&["remote", "add", "origin", "../there.git"]);
        let plan = |r: &Repo| {
            let root = r.root();
            crate::git::tests::on(move |b| git::push_plan(b, &root).unwrap())
        };
        t.apply(vec![Act::PushNow(r.root(), plan(&r))]);
        git_ends(&mut t);
        assert_eq!(t.toast(), "Pushed to origin/main");
        assert!(r.git(&["ls-remote", "origin"]).starts_with(&r.git(&["rev-parse", "HEAD"])));
        // all there: said, no question
        t.apply(vec![Act::PushAsk(r.root())]);
        git_ends(&mut t);
        assert_eq!((t.toast(), t.app.v.push_ask.is_some()), ("Nothing to push: origin/main has it all".into(), false));
        // refused: why, in the window
        r.write("a.txt", "three\n");
        r.commit("third");
        let p = plan(&r);
        r.git(&["remote", "set-url", "origin", "../nowhere.git"]);
        t.apply(vec![Act::PushNow(r.root(), p)]);
        git_ends(&mut t);
        assert_eq!(t.toast(), "The push didn't go through: the Git window says why");
        let v = &t.app.v.git[&r.root()];
        assert!(v.failed.as_ref().unwrap().contains("nowhere.git"));
        assert!(v.local, "the tab that says why, though it was asked for from the log");
    }

    /// A key pressed and released, in the app drawn.
    fn press(t: &mut T, key: Key) {
        for pressed in [true, false] {
            let events = vec![egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE }];
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1200.0, 900.0))), events, focused: true, ..Default::default() };
            t.ctx.clone().run_ui(input, |ui| t.app.draw(ui)).textures_delta.clear();
        }
    }

    #[test]
    fn a_diff_covers_claude_until_esc() {
        let mut t = t("diff");
        let (i, r) = git_tab(&mut t, "app-diff");
        let id = t.app.m.tabs[i].id;
        t.frame(&[]);
        assert!(!t.app.v.covered(&t.app.m, i));
        let of = DiffOf::Local { file: file("a.txt", Change::Modified) };
        t.app.v.beside.insert(id, Beside::new(What::Diff(DiffView::new(r.root(), of.clone()))));
        assert!(t.app.v.covered(&t.app.m, i), "what Claude says meanwhile counts as unseen");
        assert_eq!(t.app.git_want(i).diff, Some(of));
        t.ctx.memory_mut(|m| m.stop_text_input());
        t.frame(&[]);
        press(&mut t, Key::Escape);
        assert!(t.app.v.beside.is_empty(), "closed");
        assert!(t.app.m.tabs[i].term.focus_next, "the keyboard is Claude's");
        // its session picked again: the diff steps back, its tab stays
        t.app.v.beside.insert(id, Beside::new(What::Diff(DiffView::new(r.root(), DiffOf::Local { file: file("a.txt", Change::Modified) }))));
        t.apply(vec![Act::Select(i)]);
        assert!(!t.app.v.beside[&id].front && !t.app.v.covered(&t.app.m, i));
        assert_eq!(t.app.git_want(i).diff, None, "not read while it isn't shown");
        // Esc in the Git window, nothing being typed: the keyboard goes back to Claude
        t.frame(&[]);
        t.ctx.memory_mut(|m| m.stop_text_input());
        t.frame(&[]);
        assert!(!t.app.m.tabs[i].term.focus_next);
        press(&mut t, Key::Escape);
        assert!(t.app.m.tabs[i].term.focus_next);
        // ⌘W closes the diff shown, not the session
        t.app.v.beside.get_mut(&id).unwrap().front = true;
        t.frame(&[(if MAC { Modifiers::MAC_CMD | Modifiers::COMMAND } else { Modifiers::CTRL | Modifiers::SHIFT }, Key::W)]);
        assert_eq!((t.app.v.beside.len(), t.app.m.tabs.len(), t.app.v.close_ask), (0, 1, None));
        // a log of nothing, a repo gone: drawn all the same
        t.app.m.git.data.log = Some(std::sync::Arc::new(Log { head: None, branch: None, refs: vec![], commits: vec![], more: false }));
        t.frame(&[]);
        t.app.m.git.data = Data { tab: id, ..Default::default() };
        t.frame(&[]);
    }

    #[test]
    fn act_typing() {
        let mut t = t("typing");
        let (i, ids) = shells(&mut t, 2);
        let id = t.app.m.tabs[i].id;
        t.apply(vec![Act::Typing(id, Some(ids[0]))]);
        assert_eq!((t.app.m.tabs[i].in_shell, t.app.m.tabs[i].shells.focused().unwrap().id), (true, ids[0]));
        t.apply(vec![Act::Typing(id, None)]);
        assert_eq!((t.app.m.tabs[i].in_shell, t.app.m.tabs[i].shells.focused().unwrap().id), (false, ids[0]), "the shell to come back to");
        // a shell that closed meanwhile
        t.apply(vec![Act::Typing(id, Some(9999))]);
        assert_eq!(t.app.m.tabs[i].shells.focused().unwrap().id, ids[0]);
    }

    /// A frame drawn with these events, applied; every text on it and where it is.
    fn seen(t: &mut T, events: Vec<egui::Event>) -> Vec<(String, Rect)> {
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1200.0, 900.0))), events, focused: true, ..Default::default() };
        let mut out = t.ctx.clone().run_ui(input, |ui| t.app.draw(ui));
        out.textures_delta.clear();
        out.shapes.iter().filter_map(|s| if let egui::Shape::Text(t) = &s.shape { Some((t.galley.text().to_string(), t.galley.rect.translate(t.pos.to_vec2()))) } else { None }).collect()
    }

    /// A click in the middle of `words` where they are drawn, with these keys held.
    fn click_on(t: &mut T, words: &str, modifiers: Modifiers) {
        let texts = seen(t, vec![]);
        let (text, r) = texts.iter().find(|(x, _)| x.contains(words)).unwrap_or_else(|| panic!("no {words} in {texts:?}"));
        let before = text[..text.find(words).unwrap()].chars().count() + words.chars().count() / 2;
        let pos = pos2(r.left() + r.width() * (before as f32 + 0.5) / text.chars().count() as f32, r.center().y);
        seen(t, vec![egui::Event::ModifiersChanged(modifiers), egui::Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            seen(t, vec![egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers }]);
        }
        seen(t, vec![egui::Event::ModifiersChanged(Modifiers::NONE)]);
        (0..30).for_each(|_| drop(seen(t, vec![]))); // half a second: the next one isn't its double click
    }

    /// ⌘+click (Ctrl+click elsewhere) on a .md file's name in Claude's terminal: it is drawn in the terminal's place.
    #[test]
    fn act_page() {
        let mut t = t("page");
        std::fs::create_dir_all(t.root.join("work/docs")).unwrap();
        std::fs::write(t.root.join("work/docs/plan.md"), "# The plan\n\nSome **bold** words\n").unwrap();
        let i = t.tab(Some("s-alpha"));
        let id = t.app.m.tabs[i].id;
        t.frame(&[]);
        // as in Claude's full-screen view, which has the mouse
        t.app.m.tabs[i].term.write(b"\x1b[?1049h\x1b[?1002h\x1b[?1006hread docs/plan.md:3 now\r".to_vec());
        assert!(eventually(|| seen(&mut t, vec![]).iter().any(|(s, _)| s.contains("docs/plan.md")) && t.app.m.tabs[i].term.alt_screen()));
        click_on(&mut t, "docs/plan.md", Modifiers::NONE);
        assert!(t.app.v.beside.is_empty(), "a plain click is Claude's");
        click_on(&mut t, "docs/plan.md", Modifiers::COMMAND);
        assert!(t.app.v.beside.get(&id).is_some_and(|b| b.front) && t.app.v.covered(&t.app.m, i));
        let mut all = String::new();
        assert!(eventually(|| {
            all = seen(&mut t, vec![]).into_iter().map(|(s, _)| s).collect::<Vec<_>>().join("|");
            all.contains("The plan")
        }), "{all}");
        assert!(all.contains("bold") && !all.contains("**") && all.contains("work/docs/plan.md") && all.contains("plan.md|"), "{all}");
        // in the program .md files open with
        click_on(&mut t, "Open", Modifiers::NONE);
        let opened = t.started().last().unwrap().clone();
        assert!(opened.ends_with("work/docs/plan.md") && !opened.contains(":3"), "{opened}");
        press(&mut t, Key::Escape);
        assert!(t.app.v.beside.is_empty() && t.app.m.tabs[i].term.focus_next, "Esc: Claude's terminal again");
    }

    /// Clicked in a shell: looked for in that shell's folder first; a maximized tool window makes room for it.
    #[test]
    fn a_page_from_a_shell() {
        let mut t = t("page-shell");
        std::fs::create_dir_all(t.root.join("else")).unwrap();
        std::fs::write(t.root.join("work/a.md"), "of the session").unwrap();
        std::fs::write(t.root.join("else/a.md"), "of the shell").unwrap();
        let (i, _) = shells(&mut t, 1);
        let id = t.app.m.tabs[i].id;
        t.apply(vec![Act::ToolMax(id, Tool::Terminal)]);
        t.frame(&[]);
        t.frame(&[]);
        assert!(t.app.v.shell_focus.is_some());
        let dir = t.root.join("else").to_string_lossy().into_owned();
        t.apply(vec![Act::Page(id, "a.md".into(), Some(dir))]);
        assert_eq!(t.app.m.tabs[i].tools.max, None);
        t.frame(&[]);
        assert!(eventually(|| seen(&mut t, vec![]).iter().any(|(s, _)| s.contains("of the shell"))));
        // another one takes its place; its session picked again: it steps back
        t.apply(vec![Act::Page(id, "gone.md".into(), None)]);
        assert!(eventually(|| seen(&mut t, vec![]).iter().any(|(s, _)| s.contains("There is no such file in"))));
        t.apply(vec![Act::Select(i)]);
        assert!(!t.app.v.beside[&id].front && !t.app.v.covered(&t.app.m, i));
        // a tab closed meanwhile
        t.apply(vec![Act::Page(9999, "a.md".into(), None)]);
        assert_eq!(t.app.v.beside.len(), 1);
        // the shell, drawn beside the page, doesn't keep the page's Esc
        t.app.m.tabs[i].shells.panes_mut()[0].term.write(b"cd ../else; echo see a.md\r".to_vec());
        assert!(eventually(|| seen(&mut t, vec![]).iter().any(|(s, _)| s.contains("see a.md"))));
        click_on(&mut t, "a.md", Modifiers::COMMAND);
        assert!(t.app.v.beside[&id].front);
        assert!(eventually(|| seen(&mut t, vec![]).iter().any(|(s, _)| s.contains("of the shell"))), "looked for where that shell is now");
        press(&mut t, Key::Escape);
        assert!(t.app.v.beside.is_empty());
    }

    #[test]
    fn act_open_file() {
        let mut t = t("open-file");
        t.apply(vec![Act::OpenFile("/r/a b.md".into())]);
        assert_eq!(t.started(), [format!("{} /r/a b.md", if MAC { "open" } else { "xdg-open" })]);
    }

    /// A tab with `n` shells side by side; their ids.
    fn shells(t: &mut T, n: usize) -> (usize, Vec<u64>) {
        let i = t.tab(Some("s-alpha"));
        let id = t.app.m.tabs[i].id;
        t.apply(vec![Act::Tool(id, Tool::Terminal, true)]);
        for _ in 1..n {
            let last = t.app.m.tabs[i].shells.panes().last().unwrap().id;
            t.apply(vec![Act::ShellSplit(last, false)]);
        }
        let ids: Vec<u64> = t.app.m.tabs[i].shells.panes().iter().map(|p| p.id).collect();
        assert_eq!(ids.len(), n);
        (i, ids)
    }

    #[test]
    fn act_shell_new() {
        let mut t = t("shell-new");
        let (i, ids) = shells(&mut t, 1);
        let id = t.app.m.tabs[i].id;
        t.apply(vec![Act::ShellNew(id)]);
        let s = &t.app.m.tabs[i].shells;
        assert_eq!((s.groups.len(), s.sel), (2, 1));
        assert!(s.focused().unwrap().id != ids[0]);
    }

    #[test]
    fn act_shell_split() {
        let mut t = t("shell-split");
        let (i, ids) = shells(&mut t, 1);
        // the new one starts where the shell it was split from is now
        let other = std::fs::canonicalize(&t.root).unwrap().join("other dir");
        std::fs::create_dir(&other).unwrap();
        t.app.m.tabs[i].shells.get_mut(ids[0]).unwrap().term.write(format!("cd '{}'\r", other.display()));
        assert!(eventually(|| t.app.m.tabs[i].shells.get(ids[0]).unwrap().term.cwd().is_some_and(|c| c.ends_with("other dir"))));
        t.apply(vec![Act::ShellSplit(ids[0], true), Act::ShellSplit(99, true)]);
        assert_eq!(t.started().last().unwrap(), &format!("shell: {}", other.display()));
        let s = &t.app.m.tabs[i].shells;
        assert_eq!((s.groups.len(), s.panes().len()), (1, 2));
        assert_eq!(s.focused().unwrap().id, s.panes()[1].id);
        assert!(matches!(&s.groups[0].root, crate::shells::Node::Split(x) if x.down));
    }

    #[test]
    fn act_shell_close() {
        let mut t = t("shell-close");
        let (i, ids) = shells(&mut t, 2);
        // at its prompt: closed at once, the other one stays
        assert!(eventually(|| t.app.m.tabs[i].shells.get(ids[1]).unwrap().term.has_text()));
        t.apply(vec![Act::ShellClose(vec![ids[1]])]);
        assert_eq!((t.app.m.tabs[i].shells.panes().len(), t.app.v.shell_ask.clone()), (1, None));
        // a program runs in it: asked first, and it counts when the session or the app is closed
        t.app.m.tabs[i].shells.get_mut(ids[0]).unwrap().term.write("sleep 60\r");
        assert!(eventually(|| t.app.m.tabs[i].shells.get(ids[0]).unwrap().term.job().as_deref() == Some("sleep")));
        t.apply(vec![Act::ShellClose(vec![ids[0]])]);
        assert_eq!((t.app.v.shell_ask.clone(), t.app.v.dialog_open()), (Some(vec![ids[0]]), true));
        assert_eq!(t.app.m.tabs[i].shells.panes().len(), 1);
        assert_eq!(t.app.m.tabs[i].would_end().as_deref(), Some("in its terminal: sleep"));
        assert_eq!(t.app.m.tabs[i].at_stake(), None, "reopening Claude on another account leaves the shells be");
        assert_eq!(t.app.running(), 1);
        t.apply(vec![Act::Close(i)]);
        assert_eq!(t.app.v.close_ask, Some(t.app.m.tabs[i].id));
    }

    #[test]
    fn act_shell_close_now() {
        let mut t = t("shell-close-now");
        let (i, ids) = shells(&mut t, 2);
        t.app.v.shell_focus = Some(ids[1]);
        t.app.m.tabs[i].shells.get_mut(ids[0]).unwrap().term.focus_next = false;
        t.apply(vec![Act::ShellCloseNow(vec![ids[1]])]);
        t.app.pass_refocus(&t.ctx);
        assert!(t.app.m.tabs[i].shells.get(ids[0]).unwrap().term.focus_next, "the keyboard goes to the other one");
        assert_eq!(open(&t, i), (false, true, None));
        t.apply(vec![Act::ShellCloseNow(vec![ids[0], ids[0]])]);
        assert_eq!((open(&t, i), t.app.m.tabs.len()), ((false, false, None), 1), "no shell left: no window, and the session stays");
    }

    #[test]
    fn act_shell_sel() {
        let mut t = t("shell-sel");
        let (i, ids) = shells(&mut t, 1);
        let id = t.app.m.tabs[i].id;
        t.apply(vec![Act::ShellNew(id), Act::ShellSel(id, 0)]);
        assert_eq!((t.app.m.tabs[i].shells.sel, t.app.m.tabs[i].shells.focused().unwrap().id), (0, ids[0]));
        t.apply(vec![Act::ShellSel(id, 5)]);
        assert_eq!(t.app.m.tabs[i].shells.sel, 0);
    }

    #[test]
    fn act_shell_bar() {
        let mut t = t("shell-bar");
        let (i, _) = shells(&mut t, 2);
        t.apply(vec![Act::ShellBar(t.app.m.tabs[i].id, vec![], 0.3)]);
        assert!(matches!(&t.app.m.tabs[i].shells.groups[0].root, crate::shells::Node::Split(s) if s.at == 0.3));
    }

    #[test]
    fn a_shell_that_exits_leaves_the_window_and_the_keyboard_alone() {
        let mut t = t("shell-exit");
        let (i, ids) = shells(&mut t, 2);
        t.app.v.shell_focus = Some(ids[0]);
        t.app.v.refocus = false;
        t.app.m.tabs[i].shells.get_mut(ids[1]).unwrap().term.write("exit\r");
        assert!(eventually(|| {
            t.tick();
            t.app.m.tabs[i].shells.panes().len() == 1
        }));
        assert!(!t.app.v.refocus, "a shell that ends beside the one typed in takes the keyboard");
        assert_eq!(t.app.m.tabs[i].shells.panes()[0].id, ids[0]);
        // Claude's own shell ends: the session closes, its shells with it
        t.app.m.tabs[i].term.exited = true;
        t.tick();
        assert!(t.app.m.tabs.is_empty());
    }

    /// A claude started by hand in a shell isn't the session's: its hooks must not report to the tab.
    #[test]
    fn a_shell_does_not_report_to_the_tab() {
        let mut t = t("shell-env");
        let (i, ids) = shells(&mut t, 1);
        t.app.m.tabs[i].shells.get_mut(ids[0]).unwrap().term.write(format!("echo \"[${{{}}}]\"\r", crate::hooks::ENV_TAB));
        // what the test itself runs with (nothing; in one of the app's own tabs, that tab's), never this tab's
        let own = format!("[{}]", std::env::var(crate::hooks::ENV_TAB).unwrap_or_default());
        assert_ne!(own, format!("[{}]", t.app.m.tabs[i].id));
        assert!(eventually(|| t.app.m.tabs[i].shells.get(ids[0]).unwrap().term.screen_text().lines().any(|l| l.trim() == own)), "{}", t.app.m.tabs[i].shells.get(ids[0]).unwrap().term.screen_text());
    }

    /// "New build · Restart": the keeper goes on with the shells, and the next app puts them back in their places.
    #[test]
    fn shells_outlive_a_restart() {
        let (dir, mut daemon) = crate::ptyd::tests::start_keeper("shells");
        let mut t = t("shells-restart");
        let first = Box::into_raw(Box::new(crate::ptyd::tests::connect(&dir)));
        *t.app.m.keeper.get() = Some(unsafe { &*first });
        let (i, ids) = shells(&mut t, 2);
        let id = t.app.m.tabs[i].id;
        t.apply(vec![Act::ShellNew(id), Act::Tool(id, Tool::Git, true), Act::ToolMax(id, Tool::Terminal)]);
        let term = |t: &mut T, id: u64| -> String { t.app.m.tabs[0].shells.get(id).unwrap().term.screen_text() };
        t.app.m.tabs[i].shells.get_mut(ids[1]).unwrap().term.write("X=kept; echo $X-1\r");
        assert!(eventually(|| term(&mut t, ids[1]).contains("kept-1")));
        let file = t.root.join("tabs.json");
        t.app.m.out.tabs_file = Some(file.clone());
        t.app.m.tabs[i].git_pick = Some("/r/picked".into());
        t.app.save_tabs();
        let saved: Vec<Saved> = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        // the app goes; another one comes
        for p in t.app.m.tabs[i].shells.panes_mut() {
            p.term.stop_reading();
        }
        t.app.m.tabs[i].term.stop_reading();
        t.app.m.tabs.clear();
        *t.app.m.keeper.get() = None;
        // its connection ends with it: the sessions are orphans the next app adopts
        drop(unsafe { Box::from_raw(first) });
        let next: &'static crate::ptyd::Client = Box::leak(Box::new(crate::ptyd::tests::connect(&dir)));
        *t.app.m.keeper.get() = Some(next);
        let mut kept = vec![];
        assert!(eventually(|| {
            kept.extend(next.adopt().unwrap());
            kept.len() == 4
        }), "Claude's terminal and three shells: {}", kept.len());
        let s = saved.into_iter().next().unwrap();
        let a = kept.remove(kept.iter().position(|a| Some(a.sid) == s.sid).unwrap());
        let ctx = t.ctx.clone();
        t.app.take_back(&ctx, a, Some(s), &mut kept);
        assert!(kept.is_empty());
        let tab = &t.app.m.tabs[0];
        assert_eq!((tab.shells.groups.len(), tab.shells.panes().len(), tab.tools), (2, 3, Tools { git: true, terminal: true, max: Some(Tool::Terminal) }));
        assert_eq!(tab.git_pick.as_deref(), Some("/r/picked"));
        assert_eq!(tab.shells.groups[0].root.panes().iter().map(|p| p.id).collect::<Vec<_>>(), ids);
        t.app.m.tabs[0].shells.get_mut(ids[1]).unwrap().term.write("echo $X-2\r");
        assert!(eventually(|| term(&mut t, ids[1]).contains("kept-2")), "the same shell, its variables too: {}", term(&mut t, ids[1]));
        // the session closed: the keeper ends its shells
        t.apply(vec![Act::CloseNow(id)]);
        assert!(eventually(|| next.adopt().unwrap().is_empty()));
        let _ = daemon.kill();
        let _ = daemon.wait();
    }

    /// ⌘ on macOS, Ctrl+Shift elsewhere (hit)
    const APP: Modifiers = if MAC { Modifiers::MAC_CMD } else { Modifiers { alt: false, ctrl: true, shift: true, mac_cmd: false, command: true } };

    #[test]
    fn the_keys_of_the_tool_window() {
        let mut t = t("tool-keys");
        let i = t.tab(Some("s-alpha"));
        t.frame(&[]);
        let size = |t: &T| {
            let (cols, rows, _) = t.app.m.tabs[i].term.snapshot();
            (cols, rows)
        };
        let whole = size(&t);
        // Ctrl+`: shown at its right, and typed in; Claude's terminal gives the room, and keeps its height
        t.frame(&[(Modifiers::CTRL, Key::Backtick)]);
        assert_eq!(open(&t, i), (false, true, None));
        t.frame(&[]);
        let first = t.app.m.tabs[i].shells.panes()[0].id;
        assert_eq!(t.app.v.shell_focus, Some(first));
        assert!(size(&t).0 < whole.0 && size(&t).1 == whole.1, "{:?} of {whole:?}", size(&t));
        // split, and the new one is typed in
        t.frame(&[(APP, Key::D)]);
        t.frame(&[]);
        assert_eq!(t.app.m.tabs[i].shells.panes().len(), 2);
        let second = t.app.v.shell_focus.unwrap();
        assert_ne!(second, first);
        // down: ⌘⇧D, not ⌘D's right
        let down = if MAC { (Modifiers::MAC_CMD | Modifiers::SHIFT, Key::D) } else { (Modifiers::CTRL | Modifiers::SHIFT, Key::E) };
        t.frame(&[down]);
        assert_eq!(t.app.m.tabs[i].shells.panes().len(), 3, "one split, not two");
        t.frame(&[]);
        // ⌘W closes the shell typed in, not the session
        let last = t.app.v.shell_focus.unwrap();
        assert!(eventually(|| t.app.m.tabs[i].shells.get(last).unwrap().term.job().is_none()));
        t.frame(&[(APP, Key::W)]);
        t.frame(&[]);
        assert_eq!((t.app.m.tabs.len(), t.app.m.tabs[i].shells.panes().len(), t.app.v.shell_focus), (1, 2, Some(second)));
        // Claude's terminal typed in: Ctrl+` goes to the shell first, then hides it
        t.app.m.tabs[i].term.focus_next = true;
        t.frame(&[]);
        assert_eq!((t.app.v.shell_focus, t.app.m.tabs[i].in_shell), (None, false));
        t.frame(&[(Modifiers::CTRL, Key::Backtick)]);
        t.frame(&[]);
        assert_eq!((t.app.v.shell_focus, open(&t, i)), (Some(second), (false, true, None)));
        t.frame(&[(Modifiers::CTRL, Key::Backtick)]);
        t.frame(&[]);
        assert_eq!((t.app.v.shell_focus, open(&t, i)), (None, (false, false, None)));
        assert_eq!(size(&t), whole);
        // Git, on and off
        t.frame(&[(APP, Key::G)]);
        assert_eq!(open(&t, i), (true, false, None));
        t.frame(&[(APP, Key::D)]);
        assert_eq!(t.app.m.tabs[i].shells.panes().len(), 2, "no split while the shells aren't shown");
        t.frame(&[(APP, Key::G)]);
        assert_eq!(open(&t, i), (false, false, None));
    }

    /// A frame with these events; the texts it drew.
    fn draw(t: &mut T, events: Vec<egui::Event>) -> Vec<(String, Rect)> {
        fn texts(s: &egui::Shape, to: &mut Vec<(String, Rect)>) {
            match s {
                egui::Shape::Text(t) => to.push((t.galley.job.text.to_string(), t.visual_bounding_rect())),
                egui::Shape::Vec(v) => v.iter().for_each(|s| texts(s, to)),
                _ => {}
            }
        }
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1200.0, 900.0))), events, focused: true, ..Default::default() };
        let mut out = t.ctx.clone().run_ui(input, |ui| t.app.draw(ui));
        out.textures_delta.clear();
        let mut all = vec![];
        out.shapes.iter().for_each(|s| texts(&s.shape, &mut all));
        all
    }

    /// Where the lowest text of that name is drawn: the status bar's, if it has one.
    fn lowest(t: &mut T, name: &str) -> egui::Pos2 {
        let all = draw(t, vec![]);
        all.iter().filter(|x| x.0 == name).map(|x| x.1.center()).max_by(|a, b| a.y.total_cmp(&b.y)).unwrap_or_else(|| panic!("{name} isn't drawn"))
    }

    fn drag(t: &mut T, from: egui::Pos2, to: egui::Pos2) {
        let button = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        for e in [vec![egui::Event::PointerMoved(from)], vec![button(from, true)], vec![egui::Event::PointerMoved(to)], vec![button(to, false)], vec![]] {
            draw(t, e);
        }
    }

    /// The buttons at the right of the status bar open Git and the shells beside Claude, the one over the other, and hide
    /// them; the lines around them drag.
    #[test]
    fn the_status_bar_opens_both_tools() {
        let mut t = t("tools");
        let i = t.tab(Some("s-alpha"));
        t.frame(&[]);
        let (terminal, git) = (lowest(&mut t, "Terminal"), lowest(&mut t, "Git"));
        assert!(terminal.y > 870.0 && terminal.x > 600.0 && git.x > terminal.x, "at the right of the status bar: {terminal} {git}");
        drag(&mut t, terminal, terminal);
        assert_eq!(open(&t, i), (false, true, None));
        let rows = |t: &T| t.app.m.tabs[i].shells.panes()[0].term.snapshot().1;
        draw(&mut t, vec![]);
        let alone = rows(&t);
        drag(&mut t, git, git);
        assert_eq!(open(&t, i), (true, true, None), "one more, not the other instead");
        draw(&mut t, vec![]);
        let under = rows(&t);
        assert!(under < alone, "Git took the upper part: {under} of {alone} rows");
        // the line between them: dragged up, the shells under it get the room
        let (x, area) = (1000.0, 900.0 - 26.0);
        let y = toolwin::upper(0.0, area);
        drag(&mut t, pos2(x, y), pos2(x, 300.0));
        let share = t.app.v.ui.git_share;
        assert!((share - 300.0 / area).abs() < 0.01, "{share}");
        draw(&mut t, vec![]);
        assert!(rows(&t) > under);
        // and the one at their left
        let w = toolwin::width(0.0, 1200.0 - 340.0); // the tree is 340 px wide
        drag(&mut t, pos2(1200.0 - w, 500.0), pos2(1200.0 - 330.0, 500.0));
        assert_eq!(t.app.v.ui.tool_w, 330.0);
        // each is hidden by its own button; maximized, they are still there
        drag(&mut t, terminal, terminal);
        t.apply(vec![Act::ToolMax(t.app.m.tabs[i].id, Tool::Git)]);
        assert_eq!(open(&t, i), (true, false, Some(Tool::Git)));
        drag(&mut t, git, git);
        assert_eq!(open(&t, i), (false, false, None));
    }

    /// What the first build with a tool window saved: one tool, and whether it was maximized.
    #[test]
    fn the_window_an_older_build_saved_comes_back() {
        let mut t = t("tools-old");
        let i = t.tab(None);
        let ctx = t.ctx.clone();
        let mut back = |json: &str| {
            t.app.window_back(&ctx, i, serde_json::from_str(json).unwrap(), &mut vec![]);
            open(&t, i)
        };
        assert_eq!(back(r#"{"tool":"Git","tool_max":true,"git_pick":"/r"}"#), (true, false, Some(Tool::Git)));
        assert_eq!(back(r#"{"tool":"Terminal","tool_max":true}"#), (false, false, None), "its shells are gone");
        assert_eq!(back(r#"{"tools":{"git":true,"terminal":true,"max":"Terminal"}}"#), (true, false, None));
        assert_eq!(back("{}"), (false, false, None));
    }

    /// The keyboard goes back where it was typed in last, once a dialog or the log is gone.
    #[test]
    fn the_keyboard_goes_back_to_claude_when_it_was_there() {
        let mut t = t("tool-focus");
        let (i, ids) = shells(&mut t, 1);
        t.frame(&[]);
        assert_eq!(t.app.v.shell_focus, Some(ids[0]));
        t.app.m.tabs[i].term.focus_next = true;
        t.frame(&[]);
        t.app.v.refocus_terminal();
        t.frame(&[]);
        assert_eq!(t.app.v.shell_focus, None);
        // maximized: only the shell is there
        t.apply(vec![Act::ToolMax(t.app.m.tabs[i].id, Tool::Terminal)]);
        t.frame(&[]);
        t.frame(&[]);
        assert_eq!(t.app.v.shell_focus, Some(ids[0]));
        // the log asked for: shown above it
        t.apply(vec![Act::Log(i)]);
        assert!(t.app.m.tabs[i].tools.max.is_none());
    }

    /// Each Act has its test here, `act_` and its name in snake case.
    #[test]
    fn every_act_has_a_test() {
        let src = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/app.rs")).unwrap();
        let start = src.find("\nenum Act {\n").expect("no enum Act");
        let body = &src[start..start + src[start..].find("\n}\n").unwrap()];
        let mut missing = vec![];
        for l in body.lines().skip(2) {
            let Some(name) = l.strip_prefix("    ").filter(|n| n.starts_with(|c: char| c.is_ascii_uppercase())) else { continue };
            let name: String = name.chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
            let mut snake = String::new();
            for (k, c) in name.chars().enumerate() {
                if c.is_ascii_uppercase() && k > 0 {
                    snake.push('_');
                }
                snake.push(c.to_ascii_lowercase());
            }
            if !src.contains(&format!("    fn act_{snake}() {{")) {
                missing.push(format!("Act::{name} → fn act_{snake} in mod act_tests"));
            }
        }
        assert!(missing.is_empty(), "Acts with no test of what apply does:\n{}", missing.join("\n"));
        // and they run on an app of their own (fn t): never the user's sessions, trash, tabs or pins
        let tests = &src[src.find("\nmod act_tests {").unwrap()..];
        for real in [format!("Outside::{}(", "user"), format!("Places::{}(", "user"), format!("App::{}(", "new"), format!("Icons::new({})", "true")] {
            assert!(!tests.contains(&real), "an Act test reaches the user's own files through {real}: use fn t");
        }
    }
}

#[cfg(test)]
mod color_reload_tests {
    use super::*;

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
