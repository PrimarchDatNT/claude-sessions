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
    let ev = HookEvent {
        tab,
        event: s("hook_event_name"),
        session: s("session_id"),
        msg: s("message"),
        ts: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()),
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
}

impl Tail {
    pub fn new() -> Self {
        let path = events_path();
        let pos = fs::metadata(&path).map(|m| m.len()).unwrap_or(0); // only what happens from now on
        Self { path, pos }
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
