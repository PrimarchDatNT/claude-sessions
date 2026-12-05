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

pub const CACHE_VERSION: u32 = 1;

/// Claude Code marks every process it starts (CLAUDECODE, CLAUDE_CODE_SESSION_ID, CLAUDE_CODE_CHILD_SESSION,
/// its messaging socket…). When this program was started from inside a Claude session, each claude it opens
/// would inherit them and run as that session's child: transcript saving off, the parent's session id.
pub fn is_parent_claude_var(name: &str) -> bool {
    name == "CLAUDECODE" || name == "CLAUDE_PID" || name == "CLAUDE_EFFORT" || name.starts_with("CLAUDE_CODE_")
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
    pub prompts: u32,
    pub sdk: Option<bool>,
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

pub fn clean_prompt(s: &str) -> Option<String> {
    let t = s.trim();
    if t.is_empty() || t.starts_with("<command-") || t.starts_with("<local-command") || t.starts_with("Caveat:")
        || t.starts_with("<system-reminder>") || t.starts_with("[Request interrupted")
    {
        return None;
    }
    Some(t.split_whitespace().collect::<Vec<_>>().join(" "))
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
            info.prompts += 1;
        }
        return;
    }
    if let Some(b) = json_rfind_string(line, b"\"gitBranch\":") {
        if !b.is_empty() {
            info.branch = Some(b);
        }
    }
    if has(b"\"type\":\"assistant\"") {
        if let Some(u) = memmem::find(line, b"\"usage\":{") {
            let usage = &line[u..(u + 2000).min(line.len())];
            let ctx = json_num_at(usage, b"\"input_tokens\":")
                + json_num_at(usage, b"\"cache_creation_input_tokens\":")
                + json_num_at(usage, b"\"cache_read_input_tokens\":");
            if ctx > 0 {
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
    if info.first_prompt.is_none() && has(b"\"type\":\"user\"") && !has(b"\"tool_use_id\"") && !has(b"\"isMeta\":true") {
        if let Some(c) = json_string_at(line, b"\"content\":").and_then(|s| clean_prompt(&s)) {
            info.first_prompt = Some(c);
        }
    }
}

pub fn scan(path: &Path, info: &mut Info) -> std::io::Result<()> {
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

pub fn load_sessions() -> Vec<Info> {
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
                let _ = scan(&p, &mut info);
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
    out.sort_by(|a, b| b.last_ts.cmp(&a.last_ts));
    out
}

// ---------------------------------------------------------------- running sessions

pub fn encode(dir: &str) -> String {
    dir.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect()
}

/// A running `claude` process (not `claude -p`): its argv, working directory and start time (unix seconds).
struct ClaudeProc {
    pid: u32,
    args: Vec<String>,
    cwd: Option<PathBuf>,
    start: Option<u64>,
}

fn is_interactive_claude(args: &[String]) -> bool {
    let exe = args.first().map(|a| a.rsplit('/').next().unwrap_or("")).unwrap_or_default();
    exe == "claude" && !args.iter().any(|a| a == "-p" || a == "--print")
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
        if !is_interactive_claude(&args) {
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
        if !is_interactive_claude(&args) {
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
    let mut res = HashMap::new();
    let mut unknown = vec![];
    for p in claude_procs() {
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
