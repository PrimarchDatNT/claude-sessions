//! Claude Code hooks → tab state. `claude-sessions hook` is registered for UserPromptSubmit, Stop,
//! StopFailure, Notification, SessionStart and SessionEnd. It only acts inside a tab of this app (env
//! CLAUDE_SESSIONS_TAB, set when the app spawns the terminal), appends one JSON line to
//! $XDG_RUNTIME_DIR/claude-sessions/events.jsonl and exits 0 without output, so it can never
//! block or alter Claude. The app tails that file.

use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

pub const ENV_TAB: &str = cs::ENV_TAB;
const EVENTS: [&str; 6] = ["UserPromptSubmit", "Stop", "StopFailure", "Notification", "SessionStart", "SessionEnd"];

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct HookEvent {
    pub tab: u64,
    pub event: String,
    #[serde(default)]
    pub session: String,
    /// Notification: its text; StopFailure: the API error, as Claude shows it
    #[serde(default)]
    pub msg: String,
    #[serde(default)]
    pub ts: u64,
    /// the same moment in milliseconds (to compare with Claude Code's own status times)
    #[serde(default)]
    pub ms: u64,
    /// Stop: background work still in flight (Claude Code's `background_tasks`)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bg: Vec<BgTask>,
    /// Stop: scheduled wakeups of this session (`session_crons`: /loop, ScheduleWakeup, CronCreate)
    #[serde(default, skip_serializing_if = "is_zero")]
    pub crons: usize,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// One piece of background work a Stop left running.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct BgTask {
    /// Claude Code's type label: shell, subagent, workflow, monitor, …
    pub kind: String,
    /// the command line of a shell, else its description (or agent type, workflow name)
    pub what: String,
}

impl BgTask {
    /// subagents and workflows finish by themselves and wake Claude: until then it isn't waiting for you.
    /// Shells (a server, a training run), monitors and the rest may run for hours or forever.
    pub fn wakes_claude(&self) -> bool {
        matches!(self.kind.as_str(), "subagent" | "workflow")
    }

    /// Claude Code's watch on a claude.ai artifact the session published ("live updates for artifact URL
    /// (armed by a publish)"): it only waits for comments or edits on that page and runs nothing here, and
    /// Claude's own task list leaves it out. One per published page, re-armed on every resume: they pile up.
    pub fn is_artifact_watch(&self) -> bool {
        self.kind == "monitor" && self.what.starts_with("live updates for artifact ")
    }
}

/// The background work a tab shows and asks about: everything but artifact watches.
pub fn work(tasks: &[BgTask]) -> Vec<BgTask> {
    tasks.iter().filter(|t| !t.is_artifact_watch()).cloned().collect()
}

/// `background_tasks` of a Stop hook's input
fn bg_tasks(v: &serde_json::Value) -> Vec<BgTask> {
    let Some(list) = v.get("background_tasks").and_then(|b| b.as_array()) else { return vec![] };
    list.iter()
        .map(|t| {
            let f = |k: &str| t.get(k).and_then(|x| x.as_str()).map(str::trim).filter(|x| !x.is_empty());
            let what = f("command").or(f("description")).or(f("agent_type")).or(f("name")).or(f("tool")).unwrap_or("?");
            BgTask { kind: f("type").unwrap_or("task").to_string(), what: what.chars().take(200).collect() }
        })
        .collect()
}

pub fn events_path() -> PathBuf {
    // macOS has no XDG_RUNTIME_DIR, and TMPDIR may differ between the app and claude's hook process:
    // a fixed per-user folder both agree on
    let fallback = || if cfg!(target_os = "macos") { dirs_home().join("Library/Caches") } else { std::env::temp_dir() };
    let dir = std::env::var("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(|_| fallback());
    dir.join("claude-sessions").join("events.jsonl")
}

/// `claude-sessions hook`: called by Claude Code with the hook JSON on stdin.
pub fn run_hook() {
    let Some(tab) = std::env::var(ENV_TAB).ok().and_then(|t| t.parse::<u64>().ok()) else { return };
    if nested_claude() {
        return;
    }
    let mut input = String::new();
    let _ = std::io::stdin().take(1 << 20).read_to_string(&mut input);
    let v: serde_json::Value = serde_json::from_str(&input).unwrap_or_default();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let Some(ev) = event(tab, now.as_millis() as u64, &v) else { return };
    let path = events_path();
    let _ = fs::create_dir_all(path.parent().unwrap());
    if let (Ok(mut f), Ok(line)) = (OpenOptions::new().create(true).append(true).open(&path), serde_json::to_string(&ev)) {
        let _ = writeln!(f, "{line}");
    }
}

/// The event of a hook's input, at `ms`. None: not about the tab's own turn. A subagent that hits an API error runs
/// StopFailure too (with its `agent_id`), and the turn that started it goes on.
pub fn event(tab: u64, ms: u64, v: &serde_json::Value) -> Option<HookEvent> {
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
    let event = s("hook_event_name");
    let failed = event == "StopFailure";
    if failed && v.get("agent_id").is_some() {
        return None;
    }
    Some(HookEvent {
        tab,
        event,
        session: s("session_id"),
        msg: if failed { s("last_assistant_message").chars().take(200).collect() } else { s("message") },
        ts: ms / 1000,
        ms,
        bg: bg_tasks(v),
        crons: v.get("session_crons").and_then(|c| c.as_array()).map_or(0, |c| c.len()),
    })
}

/// Whether the claude running this hook was started by another claude: a `claude -p` that Claude runs
/// with its Bash tool inherits the tab's CLAUDE_SESSIONS_TAB, and its events would take the tab over
/// (the tab then shows that short-lived session, often as "New session"). Only the tab's own claude counts.
fn nested_claude() -> bool {
    // SAFETY: getppid has no failure mode.
    nested(unsafe { libc::getppid() }, proc_info)
}

/// Whether `pid` and its ancestors hold two claudes; `info` gives a process's (parent, is it claude).
fn nested(mut pid: libc::pid_t, info: impl Fn(libc::pid_t) -> Option<(libc::pid_t, bool)>) -> bool {
    let mut claudes = 0;
    for _ in 0..64 {
        if pid <= 1 {
            break;
        }
        let Some((parent, is_claude)) = info(pid) else { break };
        if is_claude {
            claudes += 1;
            if claudes == 2 {
                return true;
            }
        }
        pid = parent;
    }
    false
}

fn is_claude(name: &str, exe: Option<PathBuf>) -> bool {
    // the native install runs ~/.local/share/claude/versions/<version> through a `claude` symlink
    name == "claude"
        || exe.is_some_and(|e| e.parent().is_some_and(|d| d.ends_with("claude/versions")) || e.file_name().is_some_and(|n| n == "claude"))
}

/// (parent pid, is it claude) of a process.
#[cfg(target_os = "linux")]
fn proc_info(pid: libc::pid_t) -> Option<(libc::pid_t, bool)> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // "pid (comm) state ppid …": comm may hold spaces and parentheses
    let (open, close) = (stat.find('(')?, stat.rfind(')')?);
    let name = &stat[open + 1..close];
    let parent = stat[close + 1..].split_whitespace().nth(1)?.parse().ok()?;
    Some((parent, is_claude(name, fs::read_link(format!("/proc/{pid}/exe")).ok())))
}

#[cfg(target_os = "macos")]
fn proc_info(pid: libc::pid_t) -> Option<(libc::pid_t, bool)> {
    // SAFETY: a zeroed proc_bsdinfo is valid; proc_pidinfo writes at most its size.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    let got = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size) };
    if got != size {
        return None;
    }
    let name: Vec<u8> = info.pbi_comm.iter().take_while(|&&c| c != 0).map(|&c| c as u8).collect();
    let mut buf = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: buf holds PROC_PIDPATHINFO_MAXSIZE bytes.
    let n = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    let exe = (n > 0).then(|| PathBuf::from(String::from_utf8_lossy(&buf[..n as usize]).into_owned()));
    Some((info.pbi_ppid as libc::pid_t, is_claude(&String::from_utf8_lossy(&name), exe)))
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn proc_info(_pid: libc::pid_t) -> Option<(libc::pid_t, bool)> {
    None
}

/// Reads events appended since the last call.
pub struct Tail {
    path: PathBuf,
    pos: u64,
    /// where it keeps its place, for the next app (`resume`)
    place: Option<PathBuf>,
}

impl Tail {
    /// Only what happens from now on.
    pub fn new() -> Self {
        Self::open(events_path(), None, false)
    }

    /// The app's own: keeps its place (next to the events) as it reads. `resume`: go on from the place the app
    /// before this one kept (a restart, a crash: what happened in its tabs meanwhile isn't missed), else from now.
    pub fn kept(resume: bool) -> Self {
        let path = events_path();
        let place = path.with_file_name("events.pos");
        Self::open(path, Some(place), resume)
    }

    pub fn open(path: PathBuf, place: Option<PathBuf>, resume: bool) -> Self {
        let end = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let kept = || fs::read_to_string(place.as_ref()?).ok()?.trim().parse::<u64>().ok();
        let pos = if resume { kept().filter(|&p| p <= end).unwrap_or(end) } else { end };
        let t = Self { path, pos, place };
        t.keep_place();
        t
    }

    fn keep_place(&self) {
        if let Some(p) = &self.place {
            let _ = fs::write(p, self.pos.to_string());
        }
    }

    pub fn poll(&mut self) -> Vec<HookEvent> {
        let Ok(meta) = fs::metadata(&self.path) else { return vec![] };
        if meta.len() < self.pos {
            self.pos = 0; // truncated / recreated
        }
        if meta.len() == self.pos {
            return vec![];
        }
        let Ok(mut f) = File::open(&self.path) else { return vec![] };
        let _ = f.seek(SeekFrom::Start(self.pos));
        let mut buf = String::new();
        let _ = f.read_to_string(&mut buf);
        let complete = buf.rfind('\n').map_or(0, |i| i + 1);
        self.pos += complete as u64;
        if complete > 0 {
            self.keep_place();
        }
        buf[..complete].lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
    }
}

/// `claude-sessions install-hooks`: adds our command to ~/.claude/settings.json for each event
/// (keeps every existing hook; backup next to it). Prints what changed.
pub fn install() -> Result<String, String> {
    install_in(&dirs_home())
}

fn install_in(home: &Path) -> Result<String, String> {
    let command = format!("{} hook", home.join(".local/bin/claude-sessions").display());
    let path = home.join(".claude/settings.json");
    let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut v: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let hooks = v.as_object_mut().ok_or("settings.json is not an object")?.entry("hooks").or_insert_with(|| serde_json::json!({}));
    let hooks = hooks.as_object_mut().ok_or("hooks is not an object")?;
    let mut added = vec![];
    for ev in EVENTS {
        let list = hooks.entry(ev).or_insert_with(|| serde_json::json!([]));
        let arr = list.as_array_mut().ok_or(format!("hooks.{ev} is not a list"))?;
        let present = arr.iter().any(|m| {
            m.get("hooks").and_then(|h| h.as_array()).is_some_and(|h| h.iter().any(|c| c.get("command").and_then(|c| c.as_str()) == Some(command.as_str())))
        });
        if !present {
            arr.push(serde_json::json!({"hooks": [{"type": "command", "command": command, "timeout": 5}]}));
            added.push(ev);
        }
    }
    if added.is_empty() {
        return Ok(format!("hooks already present ({command})"));
    }
    let backup = path.with_extension("json.before-claude-sessions");
    if !backup.exists() {
        fs::copy(&path, &backup).map_err(|e| e.to_string())?;
    }
    let out = serde_json::to_string_pretty(&v).map_err(|e| e.to_string())? + "\n";
    // readable by its owner only, as after an account switch (tokens::set_machine): it can hold tokens
    crate::tokens::write_private(&path, &out).map_err(|e| e.to_string())?;
    Ok(format!("added `{command}` for {} (backup: {})", added.join(", "), backup.display()))
}

fn dirs_home() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/".into()))
}

#[cfg(test)]
mod bg_tests {
    use super::*;

    #[test]
    fn background_tasks_of_a_stop() {
        let v: serde_json::Value = serde_json::from_str(
            r#"{"hook_event_name":"Stop","background_tasks":[
                {"id":"b1","type":"shell","status":"running","description":"Dev server","command":"npm run dev"},
                {"id":"a1","type":"subagent","status":"running","description":"Review the diff","agent_type":"Explore"},
                {"id":"w1","type":"workflow","status":"pending","description":"","name":"review-changes"}],
               "session_crons":[{"id":"c1","schedule":"*/20 * * * *","recurring":true,"prompt":"check CI"}]}"#,
        )
        .unwrap();
        let bg = bg_tasks(&v);
        assert_eq!(bg.iter().map(|t| (t.kind.as_str(), t.what.as_str())).collect::<Vec<_>>(), [("shell", "npm run dev"), ("subagent", "Review the diff"), ("workflow", "review-changes")]);
        assert_eq!(bg.iter().map(BgTask::wakes_claude).collect::<Vec<_>>(), [false, true, true]);
        assert!(bg_tasks(&serde_json::json!({"hook_event_name": "Stop"})).is_empty());
    }

    #[test]
    fn artifact_watches_are_not_background_work() {
        let v = serde_json::json!({"hook_event_name": "Stop", "background_tasks": [
            {"type": "monitor", "description": "live updates for artifact https://claude.ai/artifact/QpoaDANsWdBTrPEY2kV8uo (re-armed on session resume)"},
            {"type": "monitor", "description": "live updates for artifact https://claude.ai/artifact/2Uq85YQDNLWh3pV6F5aDBT (armed by a publish)"},
            {"type": "monitor", "description": "errors in deploy.log"},
            {"type": "shell", "command": "echo live updates for artifact x"}]});
        let bg = bg_tasks(&v);
        assert_eq!(bg.iter().map(BgTask::is_artifact_watch).collect::<Vec<_>>(), [true, true, false, false]);
        assert_eq!(work(&bg).iter().map(|t| t.what.as_str()).collect::<Vec<_>>(), ["errors in deploy.log", "echo live updates for artifact x"]);
    }
}

#[cfg(test)]
mod install_tests {
    use super::*;

    /// Settings from a version with fewer events get the missing one and the rest stays, also in a read-only file. It is
    /// readable by its owner only after that.
    #[test]
    fn a_new_event_is_added_to_the_hooks_already_there() {
        use std::os::unix::fs::PermissionsExt;
        let home = std::env::temp_dir().join(format!("csa-install-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(home.join(".claude")).unwrap();
        let path = home.join(".claude/settings.json");
        let read = || serde_json::from_str::<serde_json::Value>(&fs::read_to_string(&path).unwrap()).unwrap();
        fs::write(&path, r#"{"model": "opus", "hooks": {"Stop": [{"hooks": [{"type": "command", "command": "other"}]}]}}"#).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o400)).unwrap();
        install_in(&home).unwrap();
        let all = read();
        assert_eq!((all["model"].as_str(), all["hooks"]["Stop"].as_array().unwrap().len()), (Some("opus"), 2), "{all}");
        let mut before = all.clone();
        before["hooks"].as_object_mut().unwrap().remove("StopFailure").expect("not registered");
        fs::remove_file(&path).unwrap();
        fs::write(&path, before.to_string()).unwrap();
        assert!(install_in(&home).unwrap().contains(" for StopFailure ("));
        assert_eq!(read(), all);
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert!(install_in(&home).unwrap().starts_with("hooks already present"));
        let _ = fs::remove_dir_all(&home);
    }
}

#[cfg(test)]
mod tail_tests {
    use super::*;

    fn event(f: &mut File, tab: u64, event: &str) {
        writeln!(f, "{}", serde_json::json!({ "tab": tab, "event": event })).unwrap();
    }

    /// The next app goes on from the place the one before kept: an event written between the two isn't missed.
    #[test]
    fn a_kept_place_carries_over() {
        let d = std::env::temp_dir().join(format!("csa-tail-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let (path, place) = (d.join("events.jsonl"), d.join("events.pos"));
        let mut f = File::create(&path).unwrap();
        event(&mut f, 1, "Old");
        let mut first = Tail::open(path.clone(), Some(place.clone()), false);
        event(&mut f, 1, "UserPromptSubmit");
        assert_eq!(first.poll().iter().map(|e| e.event.as_str()).collect::<Vec<_>>(), ["UserPromptSubmit"]);
        drop(first);
        event(&mut f, 1, "Stop"); // while no app reads
        let mut second = Tail::open(path.clone(), Some(place.clone()), true);
        assert_eq!(second.poll().iter().map(|e| e.event.as_str()).collect::<Vec<_>>(), ["Stop"]);
        // a fresh start (no resume) begins at the end; so does a place past the end (the file was recreated)
        event(&mut f, 2, "Later");
        assert!(Tail::open(path.clone(), Some(place.clone()), false).poll().is_empty());
        fs::write(&place, "999999").unwrap();
        assert!(Tail::open(path, Some(place), true).poll().is_empty());
        let _ = fs::remove_dir_all(&d);
    }
}

#[cfg(test)]
mod nested_tests {
    use super::*;

    /// A `claude -p` that the tab's claude runs with its Bash tool inherits CLAUDE_SESSIONS_TAB: its hooks must not
    /// take the tab over (they did, before e71dac8).
    #[test]
    fn a_claude_started_by_the_tabs_claude_is_nested() {
        // tab shell 10 → claude 11 → bash 12 → claude -p 13; each claude runs its hooks through sh (14, 15)
        let tree = std::collections::HashMap::from([(10, (1, false)), (11, (10, true)), (12, (11, false)), (13, (12, true)), (14, (13, false)), (15, (11, false))]);
        let info = |pid| tree.get(&pid).copied();
        assert!(nested(14, info), "the hook of claude -p");
        assert!(!nested(15, info), "the hook of the tab's own claude");
        let native = std::path::PathBuf::from("/home/u/.local/share/claude/versions/2.1.341");
        assert!(is_claude("2.1.341", Some(native)) && is_claude("claude", None) && !is_claude("bash", Some("/usr/bin/bash".into())));
    }
}
