//! Claude Code hooks → tab state. `claude-sessions hook` is registered for UserPromptSubmit, Stop,
//! Notification, SessionStart and SessionEnd. It only acts inside a tab of this app (env
//! CLAUDE_SESSIONS_TAB, set when the app spawns the terminal), appends one JSON line to
//! $XDG_RUNTIME_DIR/claude-sessions/events.jsonl and exits 0 without output, so it can never
//! block or alter Claude. The app tails that file.

use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;

pub const ENV_TAB: &str = "CLAUDE_SESSIONS_TAB";
const EVENTS: [&str; 5] = ["UserPromptSubmit", "Stop", "Notification", "SessionStart", "SessionEnd"];

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct HookEvent {
    pub tab: u64,
    pub event: String,
    #[serde(default)]
    pub session: String,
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
    let mut input = String::new();
    let _ = std::io::stdin().take(1 << 20).read_to_string(&mut input);
    let v: serde_json::Value = serde_json::from_str(&input).unwrap_or_default();
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let ev = HookEvent {
        tab,
        event: s("hook_event_name"),
        session: s("session_id"),
        msg: s("message"),
        ts: now.as_secs(),
        ms: now.as_millis() as u64,
        bg: bg_tasks(&v),
        crons: v.get("session_crons").and_then(|c| c.as_array()).map_or(0, |c| c.len()),
    };
    let path = events_path();
    let _ = fs::create_dir_all(path.parent().unwrap());
    if let (Ok(mut f), Ok(line)) = (OpenOptions::new().create(true).append(true).open(&path), serde_json::to_string(&ev)) {
        let _ = writeln!(f, "{line}");
    }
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

    fn open(path: PathBuf, place: Option<PathBuf>, resume: bool) -> Self {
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
    let command = format!("{} hook", dirs_home().join(".local/bin/claude-sessions").display());
    let path = dirs_home().join(".claude/settings.json");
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
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, out).map_err(|e| e.to_string())?;
    fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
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
