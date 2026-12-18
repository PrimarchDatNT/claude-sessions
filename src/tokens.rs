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
    /// `claude-switch` is on PATH (else the whole-machine part and "Add token" are off)
    pub switch_ok: bool,
}

impl Tokens {
    pub fn label(&self) -> String {
        self.machine.label()
    }

    pub fn get(&self, name: &str) -> Option<&Token> {
        self.list.iter().find(|t| t.name == name)
    }
}

/// What a tab's account is called: a token's name, "login", and for the machine's what it runs on now.
pub fn label_of(account: &Account, machine: &Tokens) -> String {
    match account {
        Account::Machine => machine.label(),
        Account::Login => "login".into(),
        Account::Token(n) => n.clone(),
    }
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
    let mut v = vec![("".to_string(), mtime(dir)), ("settings".to_string(), mtime(settings))];
    if let Ok(rd) = std::fs::read_dir(dir) {
        v.extend(rd.flatten().map(|e| (e.file_name().to_string_lossy().into_owned(), e.metadata().and_then(|m| m.modified()).ok())));
    }
    v[2..].sort();
    v
}

/// The saved tokens (sorted by name) and what settings.json says the machine runs on. Values are compared here and
/// dropped.
pub fn read(dir: &Path, settings: &Path) -> Tokens {
    let current = std::fs::read_to_string(settings).ok().and_then(|t| value_of(&t));
    let mut list = vec![];
    let mut machine = current.as_deref().map(|c| Machine::Other(last6(c))).unwrap_or(Machine::Login);
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let path = e.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()).and_then(|n| n.strip_suffix(".json")).filter(|n| valid_name(n)) else { continue };
            let Some(value) = std::fs::read_to_string(&path).ok().and_then(|t| value_of(&t)) else { continue };
            if current.as_deref() == Some(value.as_str()) {
                machine = Machine::Token(name.to_string());
            }
            list.push(Token { name: name.to_string(), last6: last6(&value), path });
        }
    }
    list.sort_by(|a, b| a.name.cmp(&b.name));
    Tokens { list, machine, switch_ok: false }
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

/// `claude-switch` on PATH
pub fn switch_on_path() -> bool {
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join("claude-switch").is_file()))
}

/// How long `claude-switch` may take (it tests the token with a claude call: 5–15 s)
const LIMIT: std::time::Duration = std::time::Duration::from_secs(120);

/// Runs `claude-switch ARGS` on a thread of its own, `stdin` (a token, never an argument) written to it. The reply:
/// Ok, or the last line of its stderr.
pub fn run_switch(args: Vec<String>, stdin: Option<String>, ctx: eframe::egui::Context) -> Receiver<Result<(), String>> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let reply = run(&args, stdin.as_deref());
        let _ = tx.send(reply);
        ctx.request_repaint();
    });
    rx
}

fn run(args: &[String], stdin: Option<&str>) -> Result<(), String> {
    use std::io::{Read, Write};
    use std::process::Stdio;
    let mut child = std::process::Command::new("claude-switch")
        .args(args)
        .stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("can't run claude-switch: {e}"))?;
    if let (Some(text), Some(mut w)) = (stdin, child.stdin.take()) {
        let _ = w.write_all(text.as_bytes());
        let _ = w.write_all(b"\n");
    }
    let end = std::time::Instant::now() + LIMIT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if std::time::Instant::now() < end => std::thread::sleep(std::time::Duration::from_millis(100)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("claude-switch took over 2 minutes".into());
            }
            Err(e) => return Err(e.to_string()),
        }
    };
    if status.success() {
        return Ok(());
    }
    let mut err = String::new();
    if let Some(mut e) = child.stderr.take() {
        let _ = e.read_to_string(&mut err);
    }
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
    fn the_settings_argument_is_one_quoted_word() {
        let dir = Path::new("/home/u/it's/tokens");
        assert_eq!(settings_arg(&Account::Machine, dir), None);
        assert_eq!(settings_arg(&Account::Login, dir).unwrap(), format!("--settings '{{\"env\":{{\"{KEY}\":\"\"}}}}'"));
        assert_eq!(settings_arg(&Account::Token("b".into()), dir).unwrap(), "--settings '/home/u/it'\\''s/tokens/b.json'");
    }
}
