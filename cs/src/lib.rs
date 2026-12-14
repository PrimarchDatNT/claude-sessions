//! Claude Code session index shared by `cs` (TUI) and `claude-sessions` (GUI):
//! scans ~/.claude/projects/*/<session>.jsonl incrementally (cache ~/.cache/cs/index.json).

use chrono::{DateTime, Local};
use memchr::memmem;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;
use unicode_normalization::UnicodeNormalization;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

pub mod folders;
pub mod log;
pub mod tasks;

/// Permission to read a lot: every transcript (load_sessions) or a whole one (scan, log::Log::update), seconds when the
/// disk cache is cold. A window's UI thread never holds one: `spawn` makes it inside the thread it starts, and it
/// can't be sent to another thread. Reads on the UI thread froze the window twice (the session rescans, the Log
/// window's first read); without a token they don't compile.
pub struct Blocking(std::marker::PhantomData<*const ()>);

impl Blocking {
    /// Runs `f` on a thread of its own, with the permission.
    pub fn spawn<T: Send + 'static>(f: impl FnOnce(&Blocking) -> T + Send + 'static) -> std::thread::JoinHandle<T> {
        std::thread::spawn(move || f(&Blocking(std::marker::PhantomData)))
    }

    /// For a program that draws no window (the cs TUI) and tests: their thread may wait.
    pub fn no_window() -> Blocking {
        Blocking(std::marker::PhantomData)
    }
}

/// 2: prompts counts requests as the log does (it counted last-prompt lines, which Claude Code repeats)
pub const CACHE_VERSION: u32 = 2;

/// The tab a claude runs in, for its hooks (`claude-sessions hook`): set by the app on each tab it spawns.
pub const ENV_TAB: &str = "CLAUDE_SESSIONS_TAB";

/// What a claude started from here must not inherit. Claude Code marks every process it starts (CLAUDECODE,
/// CLAUDE_CODE_SESSION_ID, CLAUDE_CODE_CHILD_SESSION, its messaging socket…): a claude that inherits them runs as
/// that session's child (transcript saving off, the parent's session id). ENV_TAB names a tab: a claude that
/// inherits it reports to that tab (a `cs` window opened from a tab's shell would take the tab over).
pub fn is_parent_claude_var(name: &str) -> bool {
    name == "CLAUDECODE" || name == "CLAUDE_PID" || name == "CLAUDE_EFFORT" || name.starts_with("CLAUDE_CODE_") || name == ENV_TAB
}

/// Drops those markers from this process's environment. Call first thing in main, before any thread starts.
pub fn drop_parent_claude_env() {
    let names: Vec<String> = std::env::vars_os().filter_map(|(k, _)| k.into_string().ok()).filter(|k| is_parent_claude_var(k)).collect();
    for k in names {
        // SAFETY: called at the start of main, single-threaded, before anything reads the environment.
        unsafe { std::env::remove_var(k) };
    }
}

#[derive(Serialize, Deserialize, Clone, Default, Debug)]
pub struct Info {
    pub path: String,
    pub id: String,
    pub folder: String,
    pub size: u64,
    pub mtime: u64,
    pub scanned: u64,
    pub cwd: Option<String>,
    pub branch: Option<String>,
    pub first_ts: Option<String>,
    pub last_ts: Option<String>,
    pub ai_title: Option<String>,
    pub name: Option<String>,
    pub last_prompt: Option<String>,
    pub first_prompt: Option<String>,
    pub model: Option<String>,
    pub ctx: u64,
    /// what the system prompt and tools add to the conversation, measured at the first reply after a compaction
    /// (its context minus the compaction's postTokens); 0 = not measured yet, see ctx_after_compact
    #[serde(default)]
    pub overhead: u64,
    /// postTokens of a compaction no reply has followed yet (0 = none)
    #[serde(default)]
    pub compacted: u64,
    pub prompts: u32,
    pub sdk: Option<bool>,
    /// Claude Code's auto-compact window for this session's model, in tokens: where its context tops out.
    /// Filled by load_sessions from the settings, never cached (see compact_window).
    #[serde(skip)]
    pub window: u64,
}

#[derive(Serialize, Deserialize, Default)]
pub struct Cache {
    pub version: u32,
    pub files: HashMap<String, Info>,
}

// ---------------------------------------------------------------- scanning

pub fn json_string_at(line: &[u8], key: &[u8]) -> Option<String> {
    let i = memmem::find(line, key)? + key.len();
    let mut de = serde_json::Deserializer::from_slice(&line[i..]).into_iter::<String>();
    de.next()?.ok()
}

pub fn json_rfind_string(line: &[u8], key: &[u8]) -> Option<String> {
    let i = memmem::rfind(line, key)? + key.len();
    let mut de = serde_json::Deserializer::from_slice(&line[i..]).into_iter::<String>();
    de.next()?.ok()
}

pub fn json_num_at(line: &[u8], key: &[u8]) -> u64 {
    match memmem::find(line, key) {
        Some(i) => line[i + key.len()..].iter().take_while(|b| b.is_ascii_digit()).fold(0u64, |a, b| a * 10 + (b - b'0') as u64),
        None => 0,
    }
}

/// Claude Code's lastPrompt is the text as typed (no tags around it: none of 19,500 lines had one, December 2026);
/// what the person typed is decided in `log::user_row`, not here.
pub fn clean_prompt(s: &str) -> Option<String> {
    Some(s.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|t| !t.is_empty())
}

pub fn handle_line(line: &[u8], info: &mut Info) {
    let has = |pat: &[u8]| memmem::find(line, pat).is_some();
    if info.sdk.is_none() {
        if let Some(e) = json_string_at(line, b"\"entrypoint\":") {
            info.sdk = Some(e.starts_with("sdk"));
        }
    }
    if info.cwd.is_none() {
        if let Some(c) = json_string_at(line, b"\"cwd\":") {
            info.cwd = Some(c);
        }
    }
    if let Some(ts) = json_string_at(line, b"\"timestamp\":") {
        if info.first_ts.is_none() {
            info.first_ts = Some(ts.clone());
        }
        if info.last_ts.as_deref().map_or(true, |l| ts.as_str() > l) {
            info.last_ts = Some(ts);
        }
    }
    if has(b"\"type\":\"ai-title\"") {
        if let Some(t) = json_string_at(line, b"\"aiTitle\":") {
            info.ai_title = Some(t);
        }
        return;
    }
    if has(b"\"type\":\"agent-name\"") {
        if let Some(t) = json_string_at(line, b"\"agentName\":") {
            info.name = Some(t);
        }
        return;
    }
    if has(b"\"type\":\"custom-title\"") {
        if let Some(t) = json_string_at(line, b"\"customTitle\":") {
            info.name = Some(t);
        }
        return;
    }
    if has(b"\"type\":\"last-prompt\"") {
        if let Some(t) = json_string_at(line, b"\"lastPrompt\":").and_then(|s| clean_prompt(&s)) {
            info.last_prompt = Some(t);
        }
        return;
    }
    if let Some(b) = json_rfind_string(line, b"\"gitBranch\":") {
        if !b.is_empty() {
            info.branch = Some(b);
        }
    }
    // /compact (or auto-compact): the context is now the summary and what was kept, no longer the last reply's
    // usage, which would show a full context until the next reply (forever after a /compact nobody follows up)
    if has(b"\"subtype\":\"compact_boundary\"") {
        let post = json_num_at(line, b"\"postTokens\":");
        info.ctx = ctx_after_compact(post, info.overhead);
        info.compacted = post;
        return;
    }
    if has(b"\"type\":\"assistant\"") {
        if let Some(u) = memmem::find(line, b"\"usage\":{") {
            let usage = &line[u..(u + 2000).min(line.len())];
            let ctx = json_num_at(usage, b"\"input_tokens\":")
                + json_num_at(usage, b"\"cache_creation_input_tokens\":")
                + json_num_at(usage, b"\"cache_read_input_tokens\":");
            if ctx > 0 {
                if info.compacted > 0 {
                    info.overhead = ctx.saturating_sub(info.compacted);
                    info.compacted = 0;
                }
                info.ctx = ctx;
            }
        }
        if let Some(m) = json_string_at(line, b"\"model\":") {
            if m.starts_with("claude") {
                info.model = Some(m);
            }
        }
        return;
    }
    if let Some(t) = log::typed(line).filter(|t| t.kind == log::Kind::Ask) {
        info.prompts += 1;
        // a slash command makes a poor title
        if info.first_prompt.is_none() && !t.command {
            info.first_prompt = Some(t.text);
        }
    }
}

/// What the system prompt and tools usually add to a compaction's postTokens (the median over 164 compactions
/// on one machine, December 2026: 56k; 39k to 82k).
pub const TYPICAL_OVERHEAD: u64 = 55_000;

/// The context right after a compaction, until the next reply tells: its postTokens (the summary and the messages
/// kept) plus what the system prompt and tools add, as measured after this session's last compaction (else typical).
/// 0 (unknown: the bar hides) when Claude Code wrote no postTokens.
pub fn ctx_after_compact(post: u64, overhead: u64) -> u64 {
    if post == 0 {
        return 0;
    }
    post + if overhead > 0 { overhead } else { TYPICAL_OVERHEAD }
}

pub fn scan(_: &Blocking, path: &Path, info: &mut Info) -> std::io::Result<()> {
    let mut f = File::open(path)?;
    f.seek(SeekFrom::Start(info.scanned))?;
    let mut r = BufReader::with_capacity(1 << 20, f);
    let mut buf = Vec::with_capacity(1 << 16);
    let mut pos = info.scanned;
    loop {
        buf.clear();
        let n = r.read_until(b'\n', &mut buf)?;
        if n == 0 || buf.last() != Some(&b'\n') {
            break; // EOF, or a line still being written: rescan it next time
        }
        pos += n as u64;
        handle_line(&buf, info);
    }
    info.scanned = pos;
    Ok(())
}

pub fn home() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/".into()))
}

// ---------------------------------------------------------------- the shell claude runs in (terminal tabs, windows)

/// Linux: a fish user (a `cl` fish function, or fish as $SHELL) gets `fish -C CMD`, as this was first written for.
pub fn fish_user() -> bool {
    home().join(".config/fish/functions/cl.fish").exists() || std::env::var("SHELL").is_ok_and(|s| s.ends_with("/fish"))
}

/// `name` is an alias or a function in ~/.zshrc or ~/.bashrc (e.g. `alias cl=…`, `cl() {`, `function cl`).
pub fn rc_defines(name: &str) -> bool {
    [".zshrc", ".bashrc"].iter().any(|f| fs::read_to_string(home().join(f)).is_ok_and(|t| defines(&t, name)))
}

fn defines(rc: &str, name: &str) -> bool {
    rc.lines().map(str::trim_start).any(|l| {
        if let Some(a) = l.strip_prefix("alias ") {
            return a.trim_start().starts_with(&format!("{name}="));
        }
        let (func, rest) = match l.strip_prefix("function ") {
            Some(r) => (true, r.trim_start()),
            None => (false, l),
        };
        let Some(after) = rest.strip_prefix(name) else { return false };
        let after = after.trim_start();
        after.starts_with('(') || (func && (after.is_empty() || after.starts_with('{')))
    })
}

/// 'text' for a shell command line (single quotes, ' as '\'').
pub fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// $SHELL and its argv to run CMD, then stay an interactive shell in the same dir. CMD runs in an interactive
/// child shell, so aliases and functions from the rc file work (a zsh `cl()`); the login shell then execs an
/// interactive one: each process initialises once (prompt daemons such as gitstatus don't start twice in one pid).
pub fn login_shell_running(cmd: &str) -> (String, Vec<String>) {
    let sh = std::env::var("SHELL").ok().filter(|s| s.starts_with('/')).unwrap_or_else(|| "/bin/bash".into());
    let q = sh_quote(&sh);
    (sh, vec!["-l".into(), "-c".into(), format!("{q} -i -c {}; exec {q} -l -i", sh_quote(cmd))])
}

#[cfg(test)]
mod compact_tests {
    use super::*;

    fn reply(ctx: u64) -> String {
        format!(r#"{{"type":"assistant","message":{{"model":"claude-opus-5-5","usage":{{"input_tokens":2,"cache_creation_input_tokens":{},"cache_read_input_tokens":0}}}}}}"#, ctx - 2)
    }

    fn compact(post: Option<u64>) -> String {
        let post = post.map(|p| format!(r#","postTokens":{p}"#)).unwrap_or_default();
        format!(r#"{{"isSidechain":false,"type":"system","subtype":"compact_boundary","compactMetadata":{{"trigger":"manual","preTokens":966068{post}}}}}"#)
    }

    #[test]
    fn compaction_drops_the_context_until_the_next_reply() {
        let mut info = Info::default();
        handle_line(reply(966_068).as_bytes(), &mut info);
        assert_eq!(info.ctx, 966_068);
        // the first compaction: what tools add is not measured yet
        handle_line(compact(Some(23_797)).as_bytes(), &mut info);
        assert_eq!(info.ctx, 23_797 + TYPICAL_OVERHEAD);
        handle_line(reply(70_614).as_bytes(), &mut info);
        assert_eq!((info.ctx, info.overhead, info.compacted), (70_614, 70_614 - 23_797, 0));
        // the next one uses what this session measured
        handle_line(reply(969_615).as_bytes(), &mut info);
        handle_line(compact(Some(43_531)).as_bytes(), &mut info);
        assert_eq!(info.ctx, 43_531 + 46_817);
        handle_line(reply(109_626).as_bytes(), &mut info);
        assert_eq!(info.ctx, 109_626);
        // no postTokens: unknown, not the old full context
        handle_line(compact(None).as_bytes(), &mut info);
        assert_eq!(info.ctx, 0);
    }

    #[test]
    fn a_quoted_boundary_is_not_a_compaction() {
        // the words in a tool result are escaped JSON: \"subtype\":\"compact_boundary\"
        let mut info = Info::default();
        handle_line(reply(500_000).as_bytes(), &mut info);
        let quoted = r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"{\"type\":\"system\",\"subtype\":\"compact_boundary\",\"postTokens\":1}"}]}}"#;
        handle_line(quoted.as_bytes(), &mut info);
        assert_eq!(info.ctx, 500_000);
    }
}

#[cfg(test)]
mod shell_tests {
    use super::{defines, sh_quote};

    #[test]
    fn rc_definitions() {
        assert!(defines("# Claude\ncl() {\n  claude --x \"$@\"\n}\n", "cl"));
        assert!(defines("function cl {\n}", "cl"));
        assert!(defines("  alias cl='claude --dangerously-skip-permissions'", "cl"));
        assert!(defines("cl () { claude; }", "cl"));
        assert!(!defines("clear() { }\nalias cls=clear\n# cl() {", "cl"));
        assert_eq!(sh_quote("it's"), "'it'\\''s'");
    }
}

pub fn cache_path() -> PathBuf {
    home().join(".cache/cs/index.json")
}

pub fn load_sessions(b: &Blocking) -> Vec<Info> {
    let root = home().join(".claude/projects");
    let loaded: Option<Cache> = fs::read(cache_path()).ok().and_then(|b| serde_json::from_slice(&b).ok());
    // written back only when something changed: the app rescans every few seconds
    let mut dirty = !matches!(&loaded, Some(c) if c.version == CACHE_VERSION);
    let mut cache = loaded.filter(|c| c.version == CACHE_VERSION).unwrap_or_else(|| Cache { version: CACHE_VERSION, ..Default::default() });
    let mut out = Vec::new();
    let mut fresh = HashMap::new();
    let Ok(dirs) = fs::read_dir(&root) else { return out };
    for d in dirs.flatten() {
        if !d.path().is_dir() {
            continue;
        }
        let folder = d.file_name().to_string_lossy().to_string();
        let Ok(files) = fs::read_dir(d.path()) else { continue };
        for e in files.flatten() {
            let p = e.path();
            if p.extension().and_then(|x| x.to_str()) != Some("jsonl") {
                continue;
            }
            let Ok(meta) = e.metadata() else { continue };
            let size = meta.len();
            let mtime = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
            let key = p.to_string_lossy().to_string();
            let mut info = match cache.files.remove(&key) {
                Some(c) if c.size == size && c.mtime == mtime => c,
                Some(c) if size >= c.scanned && c.scanned > 0 => c, // appended: scan only the new part
                _ => Info { path: key.clone(), folder: folder.clone(), ..Default::default() },
            };
            info.id = p.file_stem().unwrap_or_default().to_string_lossy().to_string();
            if info.size != size || info.mtime != mtime {
                let _ = scan(b, &p, &mut info);
                info.size = size;
                info.mtime = mtime;
                dirty = true;
            }
            fresh.insert(key, info.clone());
            if info.sdk != Some(true) && (info.first_prompt.is_some() || info.last_prompt.is_some()) && info.cwd.is_some() {
                out.push(info);
            }
        }
    }
    // what is left in the old cache are files that are gone
    if dirty || !cache.files.is_empty() {
        let c = Cache { version: CACHE_VERSION, files: fresh };
        if let Some(dir) = cache_path().parent() {
            let _ = fs::create_dir_all(dir);
        }
        if let Ok(b) = serde_json::to_vec(&c) {
            let tmp = cache_path().with_extension("tmp");
            if fs::write(&tmp, b).is_ok() {
                let _ = fs::rename(tmp, cache_path());
            }
        }
    }
    // the same session can show up twice when one project folder is a symlink of another:
    // keep the copy whose folder matches its cwd (that is where `claude --resume` looks)
    let mut best: HashMap<String, Info> = HashMap::new();
    for s in out {
        let fits = s.cwd.as_deref().map(encode).as_deref() == Some(s.folder.as_str());
        match best.get(&s.id) {
            Some(b) if b.cwd.as_deref().map(encode).as_deref() == Some(b.folder.as_str()) || !fits => {}
            _ => {
                best.insert(s.id.clone(), s);
            }
        }
    }
    let mut out: Vec<Info> = best.into_values().collect();
    for s in out.iter_mut() {
        if s.branch.as_deref() == Some("HEAD") {
            s.branch = None; // not a git repo (or detached): nothing useful to show
        }
    }
    let mut windows = Windows::load();
    for s in out.iter_mut() {
        s.window = windows.of(s.model.as_deref(), s.cwd.as_deref());
    }
    out.sort_by(|a, b| b.last_ts.cmp(&a.last_ts));
    out
}

/// Why session `s` mustn't be deleted now, None when nothing uses it: a claude has it open (as `running` finds
/// them, or one run with its id, `claude -p --resume ID` included), or Claude Code's background job for it isn't over.
/// Walks the processes once (a few ms): ask on a click, not every frame.
pub fn in_use(sessions: &[Info], s: &Info) -> Option<&'static str> {
    let procs = claude_procs();
    if procs.iter().any(|p| p.args.iter().any(|a| a == &s.id)) || running_among(procs, sessions).contains_key(&s.path) {
        return Some("a claude has it open");
    }
    job_active(&home().join(".claude"), &s.id).then_some("its background job isn't over")
}

/// A background job of Claude Code's (~/.claude/jobs/<short>/state.json) runs session `id` or waits for an answer
/// in it: any state but done or stopped.
fn job_active(claude: &Path, id: &str) -> bool {
    let Ok(jobs) = fs::read_dir(claude.join("jobs")) else { return false };
    jobs.flatten().any(|j| {
        let Ok(b) = fs::read(j.path().join("state.json")) else { return false };
        let Ok(v) = serde_json::from_slice::<serde_json::Value>(&b) else { return false };
        let ours = [&v["sessionId"], &v["resumeSessionId"]].iter().any(|x| x.as_str() == Some(id));
        ours && !matches!(v["state"].as_str(), Some("done" | "stopped"))
    })
}

/// Deletes session `id` for good: its transcript in every project folder, the folder beside it (subagents, tool
/// results) and what Claude Code keeps under its id (file-history: backups of the files it edited, for rewind;
/// session-env). Not resumable after. Check `in_use` first.
pub fn delete_session(id: &str) -> std::io::Result<()> {
    delete_session_in(&home().join(".claude"), id)
}

fn delete_session_in(claude: &Path, id: &str) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind};
    // an id with no path in it: nothing outside the session's own files can be removed from here
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err(Error::new(ErrorKind::InvalidInput, format!("not a session id: {id}")));
    }
    let transcripts: Vec<PathBuf> =
        fs::read_dir(claude.join("projects"))?.flatten().map(|d| d.path().join(format!("{id}.jsonl"))).filter(|t| t.is_file()).collect();
    if transcripts.is_empty() {
        return Err(Error::new(ErrorKind::NotFound, "its transcript is gone already"));
    }
    // the transcripts go last: when something fails before, the session is still listed and can be deleted again.
    // NotFound is fine: a symlinked project folder lists the same files twice.
    let dirs = transcripts.iter().map(|t| t.with_extension("")).chain([claude.join("file-history").join(id), claude.join("session-env").join(id)]);
    for d in dirs {
        match fs::remove_dir_all(&d) {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    for t in &transcripts {
        match fs::remove_file(t) {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod delete_tests {
    use super::*;

    #[test]
    fn deletes_the_session_and_nothing_else() {
        let c = std::env::temp_dir().join(format!("cs-delete-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&c);
        let (id, other) = ("4a1b-9c", "77e0-12");
        let (a, b) = (c.join("projects/-home-x"), c.join("projects/-home-y"));
        for d in [a.join(id).join("subagents"), a.join(other), c.join("file-history").join(id), c.join("file-history").join(other), c.join("session-env").join(id)] {
            fs::create_dir_all(&d).unwrap();
            fs::write(d.join("f"), "x").unwrap();
        }
        fs::create_dir_all(&b).unwrap();
        // a copy of the session in a second project folder goes too
        for t in [a.join(format!("{id}.jsonl")), b.join(format!("{id}.jsonl")), a.join(format!("{other}.jsonl"))] {
            fs::write(t, "{}\n").unwrap();
        }
        assert!(delete_session_in(&c, "../-home-x/77e0-12").is_err(), "an id with a path in it");
        assert!(delete_session_in(&c, "").is_err());
        assert!(a.join(format!("{other}.jsonl")).exists());

        delete_session_in(&c, id).unwrap();
        for gone in [a.join(format!("{id}.jsonl")), b.join(format!("{id}.jsonl")), a.join(id), c.join("file-history").join(id), c.join("session-env").join(id)] {
            assert!(!gone.exists(), "{} is still there", gone.display());
        }
        for kept in [a.join(format!("{other}.jsonl")), a.join(other), c.join("file-history").join(other)] {
            assert!(kept.exists(), "{} was deleted", kept.display());
        }
        assert_eq!(delete_session_in(&c, id).unwrap_err().kind(), std::io::ErrorKind::NotFound, "gone already");
        fs::remove_dir_all(&c).unwrap();
    }

    #[test]
    fn a_job_not_over_keeps_its_session() {
        let c = std::env::temp_dir().join(format!("cs-jobs-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&c);
        for (short, id, state) in [("aaaa1111", "aaaa1111-x", "blocked"), ("bbbb2222", "bbbb2222-x", "done"), ("cccc3333", "cccc3333-x", "working")] {
            fs::create_dir_all(c.join("jobs").join(short)).unwrap();
            fs::write(c.join("jobs").join(short).join("state.json"), format!(r#"{{"state":"{state}","sessionId":"{id}"}}"#)).unwrap();
        }
        assert!(job_active(&c, "aaaa1111-x"), "waits for an answer");
        assert!(job_active(&c, "cccc3333-x"));
        assert!(!job_active(&c, "bbbb2222-x"), "done");
        assert!(!job_active(&c, "dddd4444-x"), "no job");
        fs::remove_dir_all(&c).unwrap();
    }
}

// ---------------------------------------------------------------- context window

/// A model's full context when nothing lowers it (Claude 5 models have 1M).
pub const FULL_CONTEXT: u64 = 1_000_000;

/// Claude Code's auto-compact window, resolved as Claude Code does:
/// - CLAUDE_CODE_AUTO_COMPACT_WINDOW (the environment, or the `env` of a settings file);
/// - else `autoCompactWindow` for the model (`modelSettings`), then for all models, from the first settings file that
///   has one: managed, the project's local and shared settings, the user's;
/// - unset = the full context, unless the user took the lower window Claude Code offered (`lowerAutoWindowToldTo`
///   in ~/.claude.json); "auto" or that = the window Claude Code tuned for the model (cached there too).
struct Windows {
    managed: Option<serde_json::Value>,
    user: Option<serde_json::Value>,
    project: HashMap<String, [Option<serde_json::Value>; 2]>,
    tuned: HashMap<String, u64>,
    lowered: bool,
    env: Option<u64>,
}

enum Win {
    Tokens(u64),
    Auto,
}

fn read_json(p: &Path) -> Option<serde_json::Value> {
    serde_json::from_slice(&fs::read(p).ok()?).ok()
}

/// "400000", 400000, "400k", "0.4m"; a bare number under 10000 counts in thousands ("400")
fn parse_tokens(v: &serde_json::Value) -> Option<Win> {
    if let Some(n) = v.as_u64() {
        return (n > 0).then_some(Win::Tokens(n));
    }
    let t = v.as_str()?.trim().to_ascii_lowercase().replace('_', "");
    if t == "auto" {
        return Some(Win::Auto);
    }
    let (num, mul) = match t.chars().last()? {
        'k' => (&t[..t.len() - 1], 1e3),
        'm' => (&t[..t.len() - 1], 1e6),
        _ => (t.as_str(), 0.0),
    };
    let n: f64 = num.trim().parse().ok()?;
    let tokens = if mul > 0.0 { n * mul } else if n < 10_000.0 { n * 1e3 } else { n };
    (tokens >= 1.0).then_some(Win::Tokens(tokens as u64))
}

/// the name settings key models by: dated, [1m], Bedrock and Vertex spellings all become claude-opus-5-5
pub fn canonical_model(m: &str) -> String {
    let m = m.to_ascii_lowercase().replace("[1m]", "");
    let m = m.find("claude-").map_or(m.as_str(), |i| &m[i..]).to_string();
    let m = m.split(['@', ':']).next().unwrap_or("").trim_end_matches("-v1").to_string();
    // a trailing date: -20251001
    match m.rsplit_once('-') {
        Some((head, tail)) if tail.len() == 8 && tail.chars().all(|c| c.is_ascii_digit()) => head.to_string(),
        _ => m,
    }
}

fn window_in(settings: &serde_json::Value, model: &str) -> Option<Win> {
    if let Some(per) = settings.get("modelSettings").and_then(|m| m.as_object()) {
        for (k, v) in per {
            if canonical_model(k) == model {
                if let Some(w) = v.get("autoCompactWindow").and_then(parse_tokens) {
                    return Some(w);
                }
            }
        }
    }
    settings.get("autoCompactWindow").and_then(parse_tokens)
}

fn env_window(settings: &serde_json::Value) -> Option<u64> {
    match settings.get("env")?.get("CLAUDE_CODE_AUTO_COMPACT_WINDOW").and_then(parse_tokens)? {
        Win::Tokens(n) => Some(n),
        Win::Auto => None,
    }
}

impl Windows {
    fn load() -> Self {
        let managed_path = if cfg!(target_os = "macos") {
            "/Library/Application Support/ClaudeCode/managed-settings.json"
        } else {
            "/etc/claude-code/managed-settings.json"
        };
        let config = read_json(&home().join(".claude.json"));
        let blanket = config.as_ref().and_then(|c| {
            ["cachedGrowthBookFeatures", "cachedFeatureFlags"].iter().find_map(|k| c.get(*k)?.get("tengu_glimmering_blanket")?.get("windows")?.as_object().cloned())
        });
        let tuned = blanket.into_iter().flatten().filter_map(|(k, v)| Some((canonical_model(&k), v.as_u64()?))).collect();
        let lowered = config.as_ref().and_then(|c| c.get("lowerAutoWindowToldTo")?.as_array().map(|a| !a.is_empty())).unwrap_or(false);
        let env = std::env::var("CLAUDE_CODE_AUTO_COMPACT_WINDOW").ok().and_then(|v| match parse_tokens(&serde_json::Value::String(v))? {
            Win::Tokens(n) => Some(n),
            Win::Auto => None,
        });
        Windows {
            managed: read_json(Path::new(managed_path)),
            user: read_json(&home().join(".claude/settings.json")),
            project: HashMap::new(),
            tuned,
            lowered,
            env,
        }
    }

    fn of(&mut self, model: Option<&str>, cwd: Option<&str>) -> u64 {
        let model = canonical_model(model.unwrap_or(""));
        let project = match cwd {
            Some(dir) => self.project.entry(dir.to_string()).or_insert_with(|| {
                let d = Path::new(dir).join(".claude");
                [read_json(&d.join("settings.local.json")), read_json(&d.join("settings.json"))]
            }),
            None => &[None, None],
        };
        let files: Vec<&serde_json::Value> = [self.managed.as_ref()].into_iter().chain(project.iter().map(|p| p.as_ref())).chain([self.user.as_ref()]).flatten().collect();
        if let Some(n) = self.env.or_else(|| files.iter().find_map(|f| env_window(f))) {
            return n;
        }
        let tuned = self.tuned.get(&model).copied().unwrap_or(FULL_CONTEXT);
        match files.iter().find_map(|f| window_in(f, &model)) {
            Some(Win::Tokens(n)) => n,
            Some(Win::Auto) => tuned,
            None if self.lowered => tuned,
            None => FULL_CONTEXT,
        }
    }
}

/// how full a context is, for its color: 0 fine, 1 heavy (from 200k, or half the window), 2 near the auto-compact
/// window or very heavy (from 400k, or 80% of the window)
pub fn ctx_level(ctx: u64, window: u64) -> u8 {
    let window = if window == 0 { FULL_CONTEXT } else { window };
    if ctx >= 400_000.min(window * 8 / 10) {
        2
    } else if ctx >= 200_000.min(window / 2) {
        1
    } else {
        0
    }
}

/// 400k, 1M, 1.5M
pub fn tokens_short(n: u64) -> String {
    if n >= 1_000_000 && n % 100_000 == 0 {
        let m = n as f64 / 1e6;
        if m.fract() == 0.0 { format!("{m:.0}M") } else { format!("{m:.1}M") }
    } else {
        format!("{}k", (n + 500) / 1000)
    }
}

#[cfg(test)]
mod window_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn model_names() {
        assert_eq!(canonical_model("claude-opus-5-5"), "claude-opus-5-5");
        assert_eq!(canonical_model("claude-opus-5-5[1m]"), "claude-opus-5-5");
        assert_eq!(canonical_model("claude-haiku-4-5-20251001"), "claude-haiku-4-5");
        assert_eq!(canonical_model("us.anthropic.claude-sonnet-5-5-20260101-v1:0"), "claude-sonnet-5-5");
        assert_eq!(canonical_model("claude-opus-5-5@20260101"), "claude-opus-5-5");
    }

    #[test]
    fn settings_values() {
        let t = |v: serde_json::Value| match parse_tokens(&v) {
            Some(Win::Tokens(n)) => Some(n),
            Some(Win::Auto) => Some(0),
            None => None,
        };
        assert_eq!(t(json!(400000)), Some(400_000));
        assert_eq!(t(json!("400k")), Some(400_000));
        assert_eq!(t(json!("0.4M")), Some(400_000));
        assert_eq!(t(json!("400")), Some(400_000));
        assert_eq!(t(json!("auto")), Some(0));
        assert_eq!(t(json!("lots")), None);
        let s = json!({"autoCompactWindow": 600000, "modelSettings": {"claude-opus-5-5": {"autoCompactWindow": "300k"}}});
        assert!(matches!(window_in(&s, "claude-opus-5-5"), Some(Win::Tokens(300_000))));
        assert!(matches!(window_in(&s, "claude-sonnet-5-5"), Some(Win::Tokens(600_000))));
    }

    #[test]
    fn resolution() {
        let mut w = Windows { managed: None, user: None, project: HashMap::new(), tuned: HashMap::from([("claude-opus-5-5".into(), 400_000)]), lowered: true, env: None };
        assert_eq!(w.of(Some("claude-opus-5-5[1m]"), None), 400_000, "took the lower window: the tuned one");
        assert_eq!(w.of(Some("claude-fable-9"), None), FULL_CONTEXT, "no tuned window for it");
        w.lowered = false;
        assert_eq!(w.of(Some("claude-opus-5-5"), None), FULL_CONTEXT);
        w.user = Some(json!({"modelSettings": {"claude-opus-5-5": {"autoCompactWindow": "auto"}}}));
        assert_eq!(w.of(Some("claude-opus-5-5"), None), 400_000);
        w.user = Some(json!({"modelSettings": {"claude-opus-5-5": {"autoCompactWindow": 1000000}}, "env": {"CLAUDE_CODE_AUTO_COMPACT_WINDOW": "250k"}}));
        assert_eq!(w.of(Some("claude-opus-5-5"), None), 250_000, "env beats the setting");
    }

    #[test]
    fn levels_and_labels() {
        assert_eq!((ctx_level(150_000, 400_000), ctx_level(210_000, 400_000), ctx_level(330_000, 400_000)), (0, 1, 2));
        assert_eq!((ctx_level(250_000, 1_000_000), ctx_level(450_000, 1_000_000)), (1, 2));
        assert_eq!((tokens_short(400_000), tokens_short(1_000_000), tokens_short(1_500_000), tokens_short(226_400)), ("400k".into(), "1M".into(), "1.5M".into(), "226k".into()));
    }
}

// ---------------------------------------------------------------- running sessions

pub fn encode(dir: &str) -> String {
    dir.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect()
}

/// A running `claude` process (`claude -p` too): its argv, working directory and start time (unix seconds).
struct ClaudeProc {
    pid: u32,
    args: Vec<String>,
    cwd: Option<PathBuf>,
    start: Option<u64>,
}

fn is_claude(args: &[String]) -> bool {
    args.first().is_some_and(|a| a.rsplit('/').next() == Some("claude"))
}

fn is_interactive_claude(args: &[String]) -> bool {
    is_claude(args) && !args.iter().any(|a| a == "-p" || a == "--print")
}

#[cfg(not(target_os = "macos"))]
fn claude_procs() -> Vec<ClaudeProc> {
    let mut out = vec![];
    let btime = fs::read_to_string("/proc/stat").ok().and_then(|s| {
        s.lines().find(|l| l.starts_with("btime ")).and_then(|l| l[6..].trim().parse::<u64>().ok())
    });
    let Ok(procs) = fs::read_dir("/proc") else { return out };
    for p in procs.flatten() {
        let Ok(pid) = p.file_name().to_string_lossy().parse::<u32>() else { continue };
        let Ok(cmd) = fs::read(format!("/proc/{pid}/cmdline")) else { continue };
        let args: Vec<String> = cmd.split(|b| *b == 0).map(|a| String::from_utf8_lossy(a).to_string()).collect();
        if !is_claude(&args) {
            continue;
        }
        let cwd = fs::read_link(format!("/proc/{pid}/cwd")).ok();
        let start = fs::read_to_string(format!("/proc/{pid}/stat")).ok().and_then(|s| {
            let after = s.rsplit(')').next()?.split_whitespace().nth(19)?.parse::<u64>().ok()?;
            Some(btime? + after / 100)
        });
        out.push(ClaudeProc { pid, args, cwd, start });
    }
    out
}

/// macOS: libproc for the pid list, name, cwd and start time; sysctl KERN_PROCARGS2 for argv.
#[cfg(target_os = "macos")]
fn claude_procs() -> Vec<ClaudeProc> {
    let mut out = vec![];
    for pid in macos::all_pids() {
        // not the process name: the native claude is a symlink to versions/<version>, so the kernel names it "2.1.x"
        let Some(args) = macos::args(pid) else { continue };
        if !is_claude(&args) {
            continue;
        }
        out.push(ClaudeProc { pid: pid as u32, args, cwd: macos::cwd(pid), start: macos::start(pid) });
    }
    out
}

#[cfg(target_os = "macos")]
pub mod macos {
    //! Process queries through libproc / sysctl (no /proc on macOS).
    use std::ffi::CStr;
    use std::path::PathBuf;

    pub fn all_pids() -> Vec<libc::pid_t> {
        // SAFETY: a null buffer asks for the count; the second call fills at most `buf.len()` pids.
        unsafe {
            let n = libc::proc_listallpids(std::ptr::null_mut(), 0);
            if n <= 0 {
                return vec![];
            }
            let mut buf = vec![0 as libc::pid_t; n as usize + 64];
            let got = libc::proc_listallpids(buf.as_mut_ptr().cast(), (buf.len() * size_of::<libc::pid_t>()) as libc::c_int);
            buf.truncate(got.max(0) as usize);
            buf.retain(|&p| p > 0);
            // oldest first, like /proc: running() lets older claudes claim their session files first
            buf.sort_unstable();
            buf
        }
    }

    pub fn children(pid: libc::pid_t) -> Vec<libc::pid_t> {
        let mut buf = vec![0 as libc::pid_t; 256];
        // SAFETY: the buffer size passed is the buffer's size in bytes.
        let got = unsafe { libc::proc_listchildpids(pid, buf.as_mut_ptr().cast(), (buf.len() * size_of::<libc::pid_t>()) as libc::c_int) };
        buf.truncate(got.max(0) as usize);
        buf.retain(|&p| p > 0);
        buf
    }

    /// argv[0]'s file name: the name a process was started as ("claude" for the symlinked native claude,
    /// whose own file name is its version).
    pub fn arg0_name(pid: libc::pid_t) -> Option<String> {
        let a = args(pid)?;
        Some(a.first()?.rsplit('/').next()?.to_string())
    }

    pub fn name(pid: libc::pid_t) -> Option<String> {
        let mut buf = [0u8; 256];
        // SAFETY: proc_name writes at most `buf.len()` bytes and returns the length.
        let n = unsafe { libc::proc_name(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
        (n > 0).then(|| String::from_utf8_lossy(&buf[..n as usize]).into_owned())
    }

    pub fn args(pid: libc::pid_t) -> Option<Vec<String>> {
        let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
        let mut size: libc::size_t = 0;
        // SAFETY: standard two-step sysctl (size, then data into a buffer of that size).
        unsafe {
            if libc::sysctl(mib.as_mut_ptr(), 3, std::ptr::null_mut(), &mut size, std::ptr::null_mut(), 0) != 0 || size < 4 {
                return None;
            }
            let mut buf = vec![0u8; size];
            if libc::sysctl(mib.as_mut_ptr(), 3, buf.as_mut_ptr().cast(), &mut size, std::ptr::null_mut(), 0) != 0 {
                return None;
            }
            buf.truncate(size);
            // layout: argc (i32), exec path, NUL padding, then argc NUL-terminated strings
            let argc = i32::from_ne_bytes(buf[..4].try_into().ok()?).max(0) as usize;
            let mut rest = &buf[4..];
            let path_end = rest.iter().position(|&b| b == 0)?;
            rest = &rest[path_end..];
            let start = rest.iter().position(|&b| b != 0)?;
            rest = &rest[start..];
            let args: Vec<String> = rest.split(|&b| b == 0).take(argc).map(|a| String::from_utf8_lossy(a).into_owned()).collect();
            (!args.is_empty()).then_some(args)
        }
    }

    pub fn cwd(pid: libc::pid_t) -> Option<PathBuf> {
        // SAFETY: proc_pidinfo fills a plain C struct of the size given.
        unsafe {
            let mut info: libc::proc_vnodepathinfo = std::mem::zeroed();
            let size = size_of::<libc::proc_vnodepathinfo>() as libc::c_int;
            if libc::proc_pidinfo(pid, libc::PROC_PIDVNODEPATHINFO, 0, (&mut info as *mut libc::proc_vnodepathinfo).cast(), size) != size {
                return None;
            }
            let raw = &info.pvi_cdir.vip_path;
            let bytes = std::slice::from_raw_parts(raw.as_ptr().cast::<u8>(), size_of_val(raw));
            let s = CStr::from_bytes_until_nul(bytes).ok()?.to_str().ok()?;
            (!s.is_empty()).then(|| PathBuf::from(s))
        }
    }

    pub fn start(pid: libc::pid_t) -> Option<u64> {
        // SAFETY: as in cwd().
        unsafe {
            let mut info: libc::proc_bsdinfo = std::mem::zeroed();
            let size = size_of::<libc::proc_bsdinfo>() as libc::c_int;
            if libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&mut info as *mut libc::proc_bsdinfo).cast(), size) != size {
                return None;
            }
            Some(info.pbi_start_tvsec)
        }
    }
}

/// The session a running claude has open now, from Claude Code's own registry ~/.claude/sessions/<pid>.json
/// (written by every interactive claude, kept current across /clear and /resume). Ignored when it is older than
/// the process (a file left by an earlier process with the same pid).
/// Whether a running claude is mid-turn, from its own registry (~/.claude/sessions/<pid>.json: status busy/idle),
/// with the time that status was set (ms). Claude Code keeps it current even for turns no prompt started: a
/// background task finishing or a scheduled wakeup.
pub fn claude_busy(pid: u32) -> Option<(bool, u64)> {
    #[derive(Deserialize)]
    struct Entry {
        #[serde(default)]
        status: String,
        #[serde(rename = "statusUpdatedAt", default)]
        status_updated_at: u64,
    }
    let e: Entry = serde_json::from_slice(&fs::read(home().join(format!(".claude/sessions/{pid}.json"))).ok()?).ok()?;
    (!e.status.is_empty()).then(|| (e.status == "busy", e.status_updated_at))
}

/// When a running claude started (ms), from its own registry (~/.claude/sessions/<pid>.json): a background task begun
/// before it was the claude before's (a restart, a resume), which took it along when it went.
pub fn claude_started(pid: u32) -> Option<u64> {
    #[derive(Deserialize)]
    struct Entry {
        #[serde(rename = "startedAt", default)]
        started_at: u64,
    }
    let e: Entry = serde_json::from_slice(&fs::read(home().join(format!(".claude/sessions/{pid}.json"))).ok()?).ok()?;
    (e.started_at > 0).then_some(e.started_at)
}

fn registered_session(pid: u32, start: Option<u64>) -> Option<String> {
    parse_registry(&fs::read(home().join(format!(".claude/sessions/{pid}.json"))).ok()?, start)
}

fn parse_registry(bytes: &[u8], start: Option<u64>) -> Option<String> {
    #[derive(Deserialize)]
    struct Entry {
        #[serde(rename = "sessionId", default)]
        session_id: String,
        #[serde(rename = "startedAt", default)]
        started_at: u64,
    }
    let e: Entry = serde_json::from_slice(bytes).ok()?;
    if let Some(st) = start {
        if e.started_at > 0 && e.started_at / 1000 + 5 < st {
            return None;
        }
    }
    (!e.session_id.is_empty()).then_some(e.session_id)
}

/// session path → pid, for claude processes running now. Exact first: Claude Code's registry, else
/// --resume/--session-id. Only a claude with neither gets a guess: the newest session in its dir modified after
/// it started. A claude whose session is known but not listed (no messages yet) marks nothing.
pub fn running(sessions: &[Info]) -> HashMap<String, u32> {
    running_among(claude_procs(), sessions)
}

fn running_among(procs: Vec<ClaudeProc>, sessions: &[Info]) -> HashMap<String, u32> {
    let mut res = HashMap::new();
    let mut unknown = vec![];
    for p in procs.into_iter().filter(|p| is_interactive_claude(&p.args)) {
        let from_args = || {
            let pos = p.args.iter().position(|a| a == "--resume" || a == "-r" || a == "--session-id");
            pos.and_then(|i| p.args.get(i + 1)).cloned()
        };
        match registered_session(p.pid, p.start).or_else(from_args) {
            Some(id) => {
                if let Some(s) = sessions.iter().find(|s| s.id == id) {
                    res.insert(s.path.clone(), p.pid);
                }
            }
            None => unknown.push(p),
        }
    }
    for p in unknown {
        let Some(cwd) = &p.cwd else { continue };
        let folder = encode(&cwd.to_string_lossy());
        let start = p.start;
        let cand = sessions
            .iter()
            .filter(|s| s.folder == folder && start.map_or(true, |st| s.mtime + 5 >= st) && !res.contains_key(&s.path))
            .max_by_key(|s| s.mtime);
        if let Some(s) = cand {
            res.insert(s.path.clone(), p.pid);
        }
    }
    res
}

// ---------------------------------------------------------------- formatting

pub fn fold(s: &str) -> String {
    s.nfd()
        .filter(|c| !('\u{0300}'..='\u{036f}').contains(c))
        .map(|c| match c {
            'đ' | 'Đ' => 'd',
            c => c,
        })
        .collect::<String>()
        .to_lowercase()
}

pub fn ago(ts: &Option<String>, now: i64) -> String {
    let Some(t) = ts.as_deref().and_then(|t| DateTime::parse_from_rfc3339(t).ok()) else { return "?".into() };
    let s = (now - t.timestamp()).max(0);
    match s {
        0..=59 => format!("{s}s"),
        60..=3599 => format!("{}m", s / 60),
        3600..=86399 => format!("{}h", s / 3600),
        86400..=5_183_999 => format!("{}d", s / 86400),
        _ => format!("{}mo", s / 2_592_000),
    }
}

pub fn local(ts: &Option<String>) -> String {
    ts.as_deref()
        .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
        .map(|t| t.with_timezone(&Local).format("%d/%m %H:%M").to_string())
        .unwrap_or_else(|| "?".into())
}

pub fn tilde(p: &str) -> String {
    let h = home().to_string_lossy().to_string();
    if p == h {
        "~".into()
    } else if let Some(r) = p.strip_prefix(&(h + "/")) {
        format!("~/{r}")
    } else {
        p.into()
    }
}

/// keep the end of a path: "~/a/very/long/dir" → "…long/dir"
pub fn left_trunc(s: &str, w: usize) -> String {
    if s.width() <= w {
        return s.into();
    }
    let mut out: Vec<char> = Vec::new();
    let mut used = 1;
    for c in s.chars().rev() {
        let cw = c.width().unwrap_or(0);
        if used + cw > w {
            break;
        }
        used += cw;
        out.push(c);
    }
    out.reverse();
    format!("…{}", out.into_iter().collect::<String>())
}

pub fn right_trunc(s: &str, w: usize) -> String {
    if s.width() <= w {
        return s.into();
    }
    let mut out = String::new();
    let mut used = 1;
    for c in s.chars() {
        let cw = c.width().unwrap_or(0);
        if used + cw > w {
            break;
        }
        used += cw;
        out.push(c);
    }
    out + "…"
}

pub fn title(s: &Info) -> String {
    s.name.clone().or_else(|| s.ai_title.clone()).or_else(|| s.last_prompt.clone()).or_else(|| s.first_prompt.clone()).unwrap_or_default()
}

pub fn kfmt(n: u64) -> String {
    if n == 0 {
        "-".into()
    } else {
        format!("{}k", (n + 500) / 1000)
    }
}

#[cfg(test)]
mod registry_tests {
    use super::parse_registry;

    #[test]
    fn session_of_a_running_claude() {
        let j = br#"{"pid":3262,"sessionId":"6477f390-f7cc","cwd":"/x","startedAt":1796402193758,"kind":"interactive"}"#;
        assert_eq!(parse_registry(j, Some(1796402192)).as_deref(), Some("6477f390-f7cc"));
        assert_eq!(parse_registry(j, None).as_deref(), Some("6477f390-f7cc"));
        // left by an earlier process with this pid: older than the process
        assert_eq!(parse_registry(j, Some(1796402193 + 3600)), None);
        assert_eq!(parse_registry(br#"{"pid":1}"#, None), None);
        assert_eq!(parse_registry(b"not json", None), None);
    }
}

#[cfg(test)]
mod prompt_tests {
    use super::*;

    /// The session list counts and names the person's requests as the log lists them. Claude Code writes
    /// last-prompt lines again and again, and wraps commands, pastes and reminders in tags.
    #[test]
    fn the_list_counts_requests_as_the_log_does() {
        let lines = [
            r#"{"type":"user","isMeta":true,"message":{"role":"user","content":"<local-command-caveat>Caveat: x</local-command-caveat>"}}"#,
            r#"{"type":"user","message":{"role":"user","content":"<command-name>/model</command-name>\n<command-args>opus</command-args>"}}"#,
            r#"{"type":"user","message":{"role":"user","content":"<bash-input>ls</bash-input>"}}"#,
            r#"{"type":"user","message":{"role":"user","content":"<system-reminder>notes</system-reminder>\nfix the build"}}"#,
            r#"{"type":"last-prompt","lastPrompt":"fix the build"}"#,
            r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"x","content":"ok"}]}}"#,
            r#"{"type":"last-prompt","lastPrompt":"fix the build"}"#,
            r#"{"type":"user","message":{"role":"user","content":"[Request interrupted by user]"}}"#,
            r#"{"type":"user","message":{"role":"user","content":"<task-notification>done</task-notification>"}}"#,
            r#"{"type":"user","isCompactSummary":true,"message":{"role":"user","content":"This session is being continued from a previous conversation."}}"#,
            r#"{"type":"user","message":{"role":"user","content":"<pasted_content>a b c</pasted_content>\nxem lỗi này"}}"#,
            r#"{"type":"last-prompt","lastPrompt":"xem lỗi này"}"#,
            r#"{"type":"last-prompt","lastPrompt":"xem lỗi này"}"#,
            r#"{"type":"user","message":{"role":"user","content":[{"tool_use_id":"y","type":"tool_result","content":"[Request interrupted by user for tool use]"}]}}"#,
            r#"{"type":"user","isSidechain":true,"message":{"role":"user","content":"a subagent's brief"}}"#,
            r#"{"type":"attachment","attachment":{"type":"queued_command","commandMode":"prompt","prompt":"typed mid-turn"}}"#,
            r#"{"type":"user","message":{"role":"user","content":"<system-reminder>r</system-reminder>[Request interrupted by user]"}}"#,
        ];
        let mut info = Info::default();
        for l in lines {
            handle_line(l.as_bytes(), &mut info);
        }
        let path = std::env::temp_dir().join(format!("cs-prompt-test-{}", std::process::id()));
        std::fs::write(&path, lines.join("\n") + "\n").unwrap();
        let mut log = log::Log::default();
        log.update(&Blocking::no_window(), &path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!((info.prompts, log.requests()), (3, 3));
        assert_eq!(info.first_prompt.as_deref(), Some("fix the build"));
        assert_eq!(info.last_prompt.as_deref(), Some("xem lỗi này"));
    }
}

#[cfg(test)]
mod title_tests {
    use super::*;

    #[test]
    fn a_prompt_that_starts_with_a_path_is_not_a_slash_command() {
        let mut info = Info::default();
        handle_line(r#"{"type":"user","message":{"role":"user","content":"<command-name>/clear</command-name>"}}"#.as_bytes(), &mut info);
        handle_line(r#"{"type":"user","message":{"role":"user","content":"/home/me/a.html xem giúp"}}"#.as_bytes(), &mut info);
        assert_eq!((info.prompts, info.first_prompt.as_deref()), (2, Some("/home/me/a.html xem giúp")));
    }
}
