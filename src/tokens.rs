//! Accounts: the whole machine's (`env.CLAUDE_CODE_OAUTH_TOKEN` in Claude's settings.json) and the named tokens
//! `claude-switch` keeps (`<config>/claude-switch/tokens/NAME.json`), which a tab can run on its own
//! (`claude --settings FILE`). The app only reads that folder; `claude-switch` writes it. A full token value is
//! compared while reading and never kept: the model holds a token's name, its last 6 characters and its file.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::time::SystemTime;

const KEY: &str = "CLAUDE_CODE_OAUTH_TOKEN";

/// The token a tab's claude runs on.
#[derive(Clone, PartialEq, Eq, Default, Debug, Serialize, Deserialize)]
pub enum Account {
    /// whatever the whole machine uses (no extra argument): follows `claude-switch`
    #[default]
    Machine,
    /// the /login account, whatever the machine uses
    Login,
    /// a saved token, by name
    Token(String),
}

/// `^[A-Za-z0-9][A-Za-z0-9._-]{0,31}$`: a token's name, which is also its file's.
pub fn valid_name(n: &str) -> bool {
    let mut c = n.chars();
    n.len() <= 32 && c.next().is_some_and(|f| f.is_ascii_alphanumeric()) && c.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// A saved token: never its value.
#[derive(Clone, Debug, PartialEq)]
pub struct Token {
    pub name: String,
    pub last6: String,
    pub path: PathBuf,
}

/// What the whole machine runs on.
#[derive(Clone, Debug, PartialEq, Default)]
pub enum Machine {
    #[default]
    Login,
    Token(String),
    /// a token in settings.json that no saved token has: its last 6 characters
    Other(String),
}

impl Machine {
    pub fn label(&self) -> String {
        match self {
            Machine::Login => "login".into(),
            Machine::Token(n) => n.clone(),
            Machine::Other(last) => format!("other token …{last}"),
        }
    }
}

/// The saved tokens and what the machine runs on, as last read.
#[derive(Default)]
pub struct Tokens {
    pub list: Vec<Token>,
    pub machine: Machine,
    /// the name `claude-switch -login-name` gave the /login account (`login-name`, next to the tokens folder); None: none or invalid
    pub login_name: Option<String>,
    /// `claude-switch` is on PATH (else the whole-machine part and "Add token" are off)
    pub switch_ok: bool,
}

impl Tokens {
    pub fn label(&self) -> String {
        match (&self.machine, &self.login_name) {
            (Machine::Login, Some(n)) => n.clone(),
            _ => self.machine.label(),
        }
    }

    /// The /login account as a menu entry: "datnt (login)" when named, else "Login".
    pub fn login_entry(&self) -> String {
        self.login_name.as_ref().map_or_else(|| "Login".into(), |n| format!("{n} (login)"))
    }

    pub fn get(&self, name: &str) -> Option<&Token> {
        self.list.iter().find(|t| t.name == name)
    }

    /// What the machine runs on, as a stable key: "login", or the token's last 6 characters (whatever it is called).
    pub fn machine_key(&self) -> String {
        match &self.machine {
            Machine::Login => "login".into(),
            Machine::Token(n) => self.get(n).map_or_else(|| n.clone(), |t| t.last6.clone()),
            Machine::Other(last) => last.clone(),
        }
    }

    /// The same key for what a tab runs on: the machine's now, "login", or a saved token's last 6 characters. None: a
    /// token that isn't saved any more.
    pub fn key_of(&self, account: &Account) -> Option<String> {
        match account {
            Account::Machine => Some(self.machine_key()),
            Account::Login => Some("login".into()),
            Account::Token(n) => self.get(n).map(|t| t.last6.clone()),
        }
    }
}

/// What a tab's account is called: a token's name, "login", and for the machine's what it runs on now.
pub fn label_of(account: &Account, machine: &Tokens) -> String {
    match account {
        Account::Machine => machine.label(),
        Account::Login => machine.login_name.clone().unwrap_or_else(|| "login".into()),
        Account::Token(n) => n.clone(),
    }
}

/// The file `claude-switch -login-name` writes, next to the tokens folder. The app never writes it.
fn login_name_file(dir: &Path) -> PathBuf {
    dir.with_file_name("login-name")
}

fn read_login_name(dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(login_name_file(dir)).ok()?;
    let n = text.lines().next()?.trim();
    valid_name(n).then(|| n.to_string())
}

fn last6(s: &str) -> String {
    let n = s.chars().count();
    s.chars().skip(n.saturating_sub(6)).collect()
}

fn value_of(text: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(text).ok()?;
    v.get("env")?.get(KEY)?.as_str().filter(|s| !s.is_empty()).map(String::from)
}

/// The files that decide what `read` finds, by their modification times: a change in any is a change in the result.
pub type Stamp = Vec<(String, Option<SystemTime>)>;

pub fn stamp(dir: &Path, settings: &Path) -> Stamp {
    let mtime = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    let mut v = vec![("".to_string(), mtime(dir)), ("settings".to_string(), mtime(settings)), ("login-name".to_string(), mtime(&login_name_file(dir)))];
    if let Ok(rd) = std::fs::read_dir(dir) {
        v.extend(rd.flatten().map(|e| (e.file_name().to_string_lossy().into_owned(), e.metadata().and_then(|m| m.modified()).ok())));
    }
    v[3..].sort();
    v
}

/// The saved tokens (sorted by name) and what settings.json says the machine runs on. Values are compared here and
/// dropped.
pub fn read(dir: &Path, settings: &Path) -> Tokens {
    let current = std::fs::read_to_string(settings).ok().and_then(|t| value_of(&t));
    let mut found: Vec<(Token, String)> = vec![];
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let path = e.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()).and_then(|n| n.strip_suffix(".json")).filter(|n| valid_name(n)) else { continue };
            let Some(value) = std::fs::read_to_string(&path).ok().and_then(|t| value_of(&t)) else { continue };
            found.push((Token { name: name.to_string(), last6: last6(&value), path }, value));
        }
    }
    found.sort_by(|a, b| a.0.name.cmp(&b.0.name));
    // two files with the machine's token: the first by name, whatever order the folder lists them in
    let machine = match &current {
        None => Machine::Login,
        Some(c) => found.iter().find(|(_, v)| v == c).map_or_else(|| Machine::Other(last6(c)), |(t, _)| Machine::Token(t.name.clone())),
    };
    Tokens { list: found.into_iter().map(|(t, _)| t).collect(), machine, login_name: read_login_name(dir), switch_ok: false }
}

/// `s` as one shell word (fish, bash and zsh all take `'…'` with a `'` written as `'\''`).
pub fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// The `--settings` argument that runs a claude on `account`, for a command line; None for the machine's.
pub fn settings_arg(account: &Account, dir: &Path) -> Option<String> {
    match account {
        Account::Machine => None,
        Account::Login => Some(format!("--settings {}", quote(&format!("{{\"env\":{{\"{KEY}\":\"\"}}}}")))),
        Account::Token(n) => Some(format!("--settings {}", quote(&dir.join(format!("{n}.json")).to_string_lossy()))),
    }
}

/// `claude-switch` as an app started from the Dock finds it: on PATH, else in `~/.local/bin` (a Finder or Dock app's PATH
/// lacks it).
pub fn find_switch(path: Option<&std::ffi::OsStr>, home: &Path) -> Option<PathBuf> {
    let local = home.join(".local/bin");
    path.into_iter().flat_map(std::env::split_paths).chain(std::iter::once(local)).map(|d| d.join("claude-switch")).find(|p| p.is_file())
}

/// `claude-switch` on this machine, for the app's own PATH and `~/.local/bin`.
pub fn switch_path() -> Option<PathBuf> {
    find_switch(std::env::var_os("PATH").as_deref(), Path::new(&std::env::var_os("HOME").unwrap_or_default()))
}

/// The PATH a tab's shell (and claude-switch) gets on macOS: the app's with `~/.local/bin` first, None when it has it.
pub fn path_with_local_bin(home: &str) -> Option<String> {
    let local_bin = format!("{home}/.local/bin");
    let path = std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin:/usr/sbin:/sbin".into());
    (!path.split(':').any(|p| p == local_bin)).then(|| format!("{local_bin}:{path}"))
}

/// How long `claude-switch` may take (it tests the token with a claude call: 5–15 s)
const LIMIT: std::time::Duration = std::time::Duration::from_secs(120);

/// Runs `claude-switch ARGS` on a thread of its own, `stdin` (a token, never an argument) written to it. The reply:
/// Ok, or the last line of its stderr.
pub fn run_switch(args: Vec<String>, stdin: Option<String>, ctx: eframe::egui::Context) -> Receiver<Result<(), String>> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let reply = match switch_path() {
            Some(program) => run(program.as_os_str(), &args, stdin.as_deref(), LIMIT, mac_path().as_deref()),
            None => Err("claude-switch isn't on PATH or in ~/.local/bin".to_string()),
        };
        let _ = tx.send(reply);
        ctx.request_repaint();
    });
    rx
}

/// On macOS the PATH tabs get (the app's lacks `~/.local/bin`); None elsewhere.
fn mac_path() -> Option<String> {
    if cfg!(target_os = "macos") { path_with_local_bin(&std::env::var("HOME").unwrap_or_default()) } else { None }
}

/// `program ARGS` with `stdin` written to it, at most `limit`; `path` replaces its PATH. stderr is read on a thread of
/// its own from the start (a child writing more than a pipe holds would block), and taken for a second after the child
/// ends (a grandchild that keeps the pipe open must not hold this up).
fn run(program: &std::ffi::OsStr, args: &[String], stdin: Option<&str>, limit: std::time::Duration, path: Option<&str>) -> Result<(), String> {
    use std::io::{Read, Write};
    use std::process::Stdio;
    let mut cmd = std::process::Command::new(program);
    cmd.args(args).stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::null()).stderr(Stdio::piped());
    if let Some(p) = path {
        cmd.env("PATH", p);
    }
    let mut child = cmd.spawn().map_err(|e| format!("can't run claude-switch: {e}"))?;
    let (etx, erx) = std::sync::mpsc::channel();
    if let Some(mut e) = child.stderr.take() {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = e.read_to_end(&mut buf);
            let _ = etx.send(buf);
        });
    }
    if let (Some(text), Some(mut w)) = (stdin, child.stdin.take()) {
        let _ = w.write_all(text.as_bytes());
        let _ = w.write_all(b"\n");
    }
    let end = std::time::Instant::now() + limit;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if std::time::Instant::now() < end => std::thread::sleep(std::time::Duration::from_millis(20)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("claude-switch took over {}", if limit.as_secs() >= 120 { "2 minutes".to_string() } else { format!("{} ms", limit.as_millis()) }));
            }
            Err(e) => return Err(e.to_string()),
        }
    };
    if status.success() {
        return Ok(());
    }
    let err = erx.recv_timeout(std::time::Duration::from_secs(1)).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    let mut line = err.lines().rev().map(str::trim).find(|l| !l.is_empty()).unwrap_or("failed").to_string();
    // a token echoed back in a message is not shown
    if let Some(t) = stdin.map(str::trim).filter(|t| !t.is_empty()) {
        line = line.replace(t, "…");
    }
    Err(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("csa-tokens-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("tokens")).unwrap();
        d
    }

    fn token(d: &Path, name: &str, value: &str) {
        std::fs::write(d.join("tokens").join(format!("{name}.json")), format!("{{\"env\":{{\"{KEY}\":\"{value}\"}}}}")).unwrap();
    }

    #[test]
    fn names_follow_the_claude_switch_rule() {
        for ok in ["a", "work", "A1.b_c-d", &"x".repeat(32)] {
            assert!(valid_name(ok), "{ok}");
        }
        for bad in ["", "-a", ".a", "_a", "a b", "a/b", "../x", "é", &"x".repeat(33)] {
            assert!(!valid_name(bad), "{bad}");
        }
    }

    #[test]
    fn the_machine_is_named_by_the_token_file_it_matches() {
        let d = dir("machine");
        token(&d, "b", "fake-oat-bbbbbbbbbb111111");
        token(&d, "a", "fake-oat-aaaaaaaaaa222222");
        std::fs::write(d.join("tokens/notes.txt"), "x").unwrap();
        std::fs::write(d.join("tokens/bad name.json"), "{}").unwrap();
        let settings = d.join("settings.json");
        let t = read(&d.join("tokens"), &settings);
        assert_eq!((t.label(), t.list.iter().map(|t| t.name.as_str()).collect::<Vec<_>>()), ("login".into(), vec!["a", "b"]));
        assert_eq!(t.get("b").unwrap().last6, "111111");
        std::fs::write(&settings, format!("{{\"env\":{{\"{KEY}\":\"fake-oat-bbbbbbbbbb111111\"}}}}")).unwrap();
        assert_eq!(read(&d.join("tokens"), &settings).label(), "b");
        std::fs::write(&settings, format!("{{\"env\":{{\"{KEY}\":\"fake-oat-zzzzzzzzzz999999\"}}}}")).unwrap();
        assert_eq!(read(&d.join("tokens"), &settings).label(), "other token …999999");
        std::fs::write(&settings, format!("{{\"env\":{{\"{KEY}\":\"\"}}}}")).unwrap();
        assert_eq!(read(&d.join("tokens"), &settings).label(), "login");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_stamp_moves_when_a_token_or_settings_change() {
        let d = dir("stamp");
        let settings = d.join("settings.json");
        let s0 = stamp(&d.join("tokens"), &settings);
        assert_eq!(s0, stamp(&d.join("tokens"), &settings));
        token(&d, "a", "fake-oat-aaaaaaaaaa222222");
        assert_ne!(s0, stamp(&d.join("tokens"), &settings));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_login_account_shows_its_name_when_it_has_one() {
        let d = dir("login-name");
        let (tokens, settings, file) = (d.join("tokens"), d.join("settings.json"), d.join("login-name"));
        let s0 = stamp(&tokens, &settings);
        let t = read(&tokens, &settings);
        assert_eq!((t.label(), t.login_entry(), label_of(&Account::Login, &t)), ("login".into(), "Login".into(), "login".into()));
        std::fs::write(&file, "datnt\n").unwrap();
        let s1 = stamp(&tokens, &settings);
        assert_ne!(s0, s1, "the stamp moves with the file");
        let t = read(&tokens, &settings);
        assert_eq!((t.label(), t.login_entry(), label_of(&Account::Login, &t)), ("datnt".into(), "datnt (login)".into(), "datnt".into()));
        assert_eq!((t.key_of(&Account::Login).as_deref(), t.machine_key().as_str()), (Some("login"), "login"), "stale keys ignore the name");
        // a token in settings.json: the machine is the token, the name stays the login's
        token(&d, "b", "fake-oat-bbbbbbbbbb111111");
        std::fs::write(&settings, format!("{{\"env\":{{\"{KEY}\":\"fake-oat-bbbbbbbbbb111111\"}}}}")).unwrap();
        assert_eq!(read(&tokens, &settings).label(), "b");
        for bad in ["", "-x", "a b", "a/b"] {
            std::fs::write(&file, format!("{bad}\n")).unwrap();
            assert_eq!(read(&tokens, &settings).login_name, None, "{bad:?}");
        }
        std::fs::write(&file, "datnt").unwrap();
        assert_eq!(read(&tokens, &settings).login_name.as_deref(), Some("datnt"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_settings_argument_is_one_quoted_word() {
        let dir = Path::new("/home/u/it's/tokens");
        assert_eq!(settings_arg(&Account::Machine, dir), None);
        assert_eq!(settings_arg(&Account::Login, dir).unwrap(), format!("--settings '{{\"env\":{{\"{KEY}\":\"\"}}}}'"));
        assert_eq!(settings_arg(&Account::Token("b".into()), dir).unwrap(), "--settings '/home/u/it'\\''s/tokens/b.json'");
    }

    fn sh(script: &str, stdin: Option<&str>, limit_ms: u64) -> (Result<(), String>, std::time::Duration) {
        let t = std::time::Instant::now();
        let r = run("sh".as_ref(), &["-c".to_string(), script.to_string()], stdin, std::time::Duration::from_millis(limit_ms), None);
        (r, t.elapsed())
    }

    #[test]
    fn the_runner_replies_with_the_last_stderr_line_and_never_the_token() {
        assert_eq!(sh("echo bad SECRET >&2; exit 1", Some("SECRET"), 5000).0, Err("bad …".into()));
        assert_eq!(sh("echo first >&2; echo last >&2; echo >&2; exit 2", None, 5000).0, Err("last".into()));
        assert_eq!(sh("exit 3", None, 5000).0, Err("failed".into()));
        assert_eq!(sh("exit 0", None, 5000).0, Ok(()));
    }

    #[test]
    fn the_runner_stops_a_child_at_its_limit() {
        let (r, took) = sh("sleep 5", None, 200);
        assert!(r.unwrap_err().starts_with("claude-switch took over"), "timeout message");
        assert!(took < std::time::Duration::from_secs(2), "{took:?}");
    }

    #[test]
    fn a_grandchild_holding_stderr_open_does_not_hold_the_runner() {
        let (r, took) = sh("echo oops >&2; sleep 5 >&2 & exit 1", None, 30_000);
        assert!(r.is_err());
        assert!(took < std::time::Duration::from_secs(3), "{took:?}");
    }

    #[test]
    fn a_child_writing_much_stderr_is_not_blocked() {
        let (r, took) = sh("head -c 300000 /dev/zero | tr '\\0' x >&2; echo >&2; echo done >&2; exit 1", None, 30_000);
        assert_eq!(r, Err("done".into()));
        assert!(took < std::time::Duration::from_secs(5), "{took:?}");
    }

    #[test]
    fn claude_switch_is_found_on_path_then_in_local_bin() {
        let d = dir("find");
        let (home, other) = (d.join("home"), d.join("other"));
        std::fs::create_dir_all(home.join(".local/bin")).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        assert_eq!(find_switch(Some(other.as_os_str()), &home), None);
        std::fs::write(home.join(".local/bin/claude-switch"), "").unwrap();
        assert_eq!(find_switch(Some(other.as_os_str()), &home), Some(home.join(".local/bin/claude-switch")));
        assert_eq!(find_switch(None, &home), Some(home.join(".local/bin/claude-switch")));
        std::fs::write(other.join("claude-switch"), "").unwrap();
        assert_eq!(find_switch(Some(other.as_os_str()), &home), Some(other.join("claude-switch")), "PATH first");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn two_files_with_the_machines_token_name_the_first_by_name() {
        let d = dir("twins");
        for n in ["m", "k", "q", "c", "z", "b", "x", "d"] {
            token(&d, n, "fake-oat-twintwin777777");
        }
        let settings = d.join("settings.json");
        std::fs::write(&settings, format!("{{\"env\":{{\"{KEY}\":\"fake-oat-twintwin777777\"}}}}")).unwrap();
        assert_eq!(read(&d.join("tokens"), &settings).machine, Machine::Token("b".into()));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_key_follows_the_token_not_its_name() {
        let d = dir("keys");
        token(&d, "a", "fake-oat-aaaaaaaaaa222222");
        let settings = d.join("settings.json");
        std::fs::write(&settings, format!("{{\"env\":{{\"{KEY}\":\"fake-oat-aaaaaaaaaa222222\"}}}}")).unwrap();
        let before = read(&d.join("tokens"), &settings).machine_key();
        std::fs::rename(d.join("tokens/a.json"), d.join("tokens/renamed.json")).unwrap();
        let t = read(&d.join("tokens"), &settings);
        assert_eq!((before.as_str(), t.machine_key().as_str()), ("222222", "222222"));
        assert_eq!(t.key_of(&Account::Token("renamed".into())).as_deref(), Some("222222"));
        assert_eq!((t.key_of(&Account::Login).as_deref(), t.key_of(&Account::Token("a".into()))), (Some("login"), None));
        let _ = std::fs::remove_dir_all(&d);
    }
}
