//! Accounts: the whole machine's (`env.CLAUDE_CODE_OAUTH_TOKEN` in Claude's settings.json) and the named tokens
//! kept in `claude-switch`'s folder (`<config>/claude-switch/tokens/NAME.json`), which a tab can run on its own
//! (`claude --settings FILE`). The app reads and writes those files itself, the way the `claude-switch` script does
//! (same files, names, modes and `settings.json.bak`), so the two agree and the app needs no script: `store` saves
//! a token, `set_machine` moves the machine, `check` tries a token with one `claude -p` call. A full token value is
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

/// The file `claude-switch -login-name` writes, next to the tokens folder. The app only reads it.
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
    Tokens { list: found.into_iter().map(|(t, _)| t).collect(), machine, login_name: read_login_name(dir) }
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

/// claude-switch's folder, the tokens folder's parent: `login-name`, `settings.json.bak`, the old `token.env`.
fn conf_dir(dir: &Path) -> PathBuf {
    dir.parent().map_or_else(|| dir.to_path_buf(), Path::to_path_buf)
}

/// A pasted token as claude-switch takes it: the first line with something on it, without `export `, white space,
/// quotes or a `CLAUDE_CODE_OAUTH_TOKEN=` before it.
pub fn clean_token(text: &str) -> String {
    for line in text.lines() {
        let l = line.trim_start();
        let l = l.strip_prefix("export").filter(|r| r.starts_with(char::is_whitespace)).unwrap_or(l);
        let t: String = l.chars().filter(|c| !c.is_whitespace() && *c != '"' && *c != '\'').collect();
        let t = t.strip_prefix(&format!("{KEY}=")).map_or_else(|| t.clone(), String::from);
        if !t.is_empty() {
            return t;
        }
    }
    String::new()
}

/// A token from `claude setup-token`: claude-switch takes nothing else.
pub fn looks_like_token(t: &str) -> bool {
    t.starts_with("sk-ant-oat")
}

/// The value saved as token `name`.
pub fn value_named(dir: &Path, name: &str) -> Option<String> {
    if !valid_name(name) {
        return None;
    }
    std::fs::read_to_string(dir.join(format!("{name}.json"))).ok().and_then(|t| value_of(&t))
}

/// The token settings.json puts the whole machine on (None: the /login account), read now and not kept.
pub fn machine_value(settings: &Path) -> Option<String> {
    std::fs::read_to_string(settings).ok().and_then(|t| value_of(&t))
}

/// A saved token has this value.
fn is_saved(dir: &Path, value: &str) -> bool {
    // the files `read` lists: NAME.json with a valid name, nothing else
    let named = |e: &std::fs::DirEntry| e.file_name().to_str().and_then(|n| n.strip_suffix(".json")).is_some_and(valid_name);
    std::fs::read_dir(dir).is_ok_and(|rd| rd.flatten().filter(named).any(|e| std::fs::read_to_string(e.path()).ok().and_then(|t| value_of(&t)).as_deref() == Some(value)))
}

/// A folder (and its parents) only its owner can open: 700, as claude-switch makes its own.
fn private_dir(d: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(d)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// `path` written whole or not at all: a file of its own next to it, readable by its owner only (600), renamed over it.
pub fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let dir = path.parent().unwrap_or(Path::new("."));
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    let mut open = std::fs::OpenOptions::new();
    open.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open.mode(0o600);
    }
    let written = open.open(&tmp).and_then(|mut f| {
        f.write_all(text.as_bytes())?;
        f.sync_all()
    });
    let r = written.and_then(|()| std::fs::rename(&tmp, path));
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}

/// Saves `value` as token `name`: `tokens/NAME.json`, `{"env":{"CLAUDE_CODE_OAUTH_TOKEN":…}}`, as claude-switch does.
pub fn store(dir: &Path, name: &str, value: &str) -> Result<(), String> {
    if !valid_name(name) {
        return Err(format!("“{name}” isn't a token name"));
    }
    private_dir(&conf_dir(dir)).and_then(|()| private_dir(dir)).map_err(|e| format!("can't make {}: {e}", dir.display()))?;
    let text = format!("{{\"env\":{{\"{KEY}\":{}}}}}\n", serde_json::Value::from(value));
    write_private(&dir.join(format!("{name}.json")), &text).map_err(|e| format!("can't save token {name}: {e}"))
}

/// `base`, or `base-2`, `base-3`… the first no file in `dir` has.
fn free_name(dir: &Path, base: &str) -> String {
    let (mut name, mut i) = (base.to_string(), 2);
    while dir.join(format!("{name}.json")).exists() {
        name = format!("{base}-{i}");
        i += 1;
    }
    name
}

/// The whole machine onto token `value` (Some) or the /login account (None): `env.CLAUDE_CODE_OAUTH_TOKEN` set or
/// removed in Claude's settings.json (an `env` left empty goes too), as claude-switch does it. The other settings and
/// their order are kept, the old file is copied to `settings.json.bak` next to the tokens folder, and the new one
/// replaces it whole (a symlinked settings.json: its target). The token the machine is on, when no saved token has
/// it (set by hand in settings.json), is saved first as `manual-<last 6>` before another token or /login replaces it,
/// so it can be picked again and is never lost; Ok tells its name.
pub fn set_machine(dir: &Path, settings: &Path, value: Option<&str>) -> Result<Option<String>, String> {
    let file = match std::fs::canonicalize(settings) {
        Ok(f) => f,
        // a link that leads nowhere: writing would replace the link itself
        Err(_) if std::fs::symlink_metadata(settings).is_ok_and(|m| m.is_symlink()) => return Err(format!("{} is a link that leads nowhere: nothing changed", settings.display())),
        Err(_) => settings.to_path_buf(),
    };
    let old = match std::fs::read_to_string(&file) {
        Ok(t) => Some(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("can't read {}: {e}", file.display())),
    };
    let mut root = match &old {
        Some(t) => serde_json::from_str::<serde_json::Value>(t).ok().filter(serde_json::Value::is_object).ok_or_else(|| format!("{} isn't a JSON object: nothing changed", file.display()))?,
        None => serde_json::Value::Object(Default::default()),
    };
    let obj = root.as_object_mut().expect("an object");
    let current = obj.get("env").and_then(|e| e.get(KEY)).and_then(|v| v.as_str()).filter(|v| !v.is_empty()).map(String::from);
    if value.is_none() && current.is_none() {
        return Ok(None); // on /login already: nothing written
    }
    let mut saved = None;
    if let Some(cur) = current.as_deref().filter(|c| c.starts_with("sk-ant-") && Some(*c) != value && !is_saved(dir, c)) {
        let name = free_name(dir, &format!("manual-{}", last6(cur)));
        store(dir, &name, cur)?;
        saved = Some(name);
    }
    match value {
        Some(v) => {
            let env = obj.entry("env").or_insert_with(|| serde_json::Value::Object(Default::default()));
            let Some(env) = env.as_object_mut() else { return Err(format!("env in {} isn't an object: nothing changed", file.display())) };
            env.insert(KEY.into(), v.into());
        }
        None => {
            if let Some(env) = obj.get_mut("env").and_then(|e| e.as_object_mut()) {
                env.shift_remove(KEY); // not remove: that moves the last key into the gap
                if env.is_empty() {
                    obj.shift_remove("env");
                }
            }
        }
    }
    let conf = conf_dir(dir);
    private_dir(&conf).map_err(|e| format!("can't make {}: {e}", conf.display()))?;
    if let Some(t) = &old {
        write_private(&conf.join("settings.json.bak"), t).map_err(|e| format!("can't keep a copy of settings.json: {e}"))?;
    }
    let text = serde_json::to_string_pretty(&root).expect("JSON") + "\n";
    write_private(&file, &text).map_err(|e| format!("can't write {}: {e}", file.display()))?;
    Ok(saved)
}

/// The old claude-switch's one token (`token.env`) moved to `tokens/main.json` (`main-<last 6>` when main is another
/// token) and the old file removed, as claude-switch does on each run. Some: the name it got.
pub fn migrate(dir: &Path) -> Option<String> {
    let old = conf_dir(dir).join("token.env");
    let text = std::fs::read_to_string(&old).ok()?;
    let t = text.lines().map(clean_token).rfind(|t| t.starts_with("sk-ant-"))?;
    let name = match value_named(dir, "main") {
        Some(v) if v != t => free_name(dir, &format!("main-{}", last6(&t))),
        // main.json there but unreadable as a token: not overwritten either
        None if dir.join("main.json").exists() => free_name(dir, &format!("main-{}", last6(&t))),
        _ => "main".to_string(),
    };
    store(dir, &name, &t).ok()?;
    let _ = std::fs::remove_file(&old);
    Some(name)
}

/// `claude` as an app started from the Dock finds it: on PATH, else `~/.local/bin` (a Dock app's PATH lacks it),
/// else `~/.claude/local` (an older install).
pub fn find_claude(path: Option<&std::ffi::OsStr>, home: &Path) -> Option<PathBuf> {
    let more = [home.join(".local/bin"), home.join(".claude/local")];
    path.into_iter().flat_map(std::env::split_paths).chain(more).map(|d| d.join("claude")).find(|p| p.is_file())
}

/// The PATH a tab's shell (and the token check's claude) gets on macOS: the app's with `~/.local/bin` first, None when it has it.
pub fn path_with_local_bin(home: &str) -> Option<String> {
    let local_bin = format!("{home}/.local/bin");
    let path = std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin:/usr/sbin:/sbin".into());
    (!path.split(':').any(|p| p == local_bin)).then(|| format!("{local_bin}:{path}"))
}

/// How long the token check may take (one short `claude -p` call: 5–15 s)
const LIMIT: std::time::Duration = std::time::Duration::from_secs(120);

/// `check` on a thread of its own, the reply through the receiver.
pub fn check_on_thread(value: String, dir: PathBuf, ctx: eframe::egui::Context) -> Receiver<Result<(), String>> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(check(&value, &dir));
        ctx.request_repaint();
    });
    rx
}

/// Tries token `value` with one `claude -p` call that saves no session, as claude-switch does before it saves or
/// uses a token. The token goes in the environment (never on a command line), the user's settings are left out (a
/// token in them would win over this one), and it runs in claude-switch's folder. Err: why, the token masked.
pub fn check(value: &str, dir: &Path) -> Result<(), String> {
    if !looks_like_token(value) {
        return Err("not a token from `claude setup-token` (sk-ant-oat…)".into());
    }
    let conf = conf_dir(dir);
    private_dir(&conf).map_err(|e| format!("can't make {}: {e}", conf.display()))?;
    let home = std::env::var("HOME").unwrap_or_default();
    let claude = find_claude(std::env::var_os("PATH").as_deref(), Path::new(&home)).ok_or("claude isn't on PATH or in ~/.local/bin")?;
    let mut cmd = std::process::Command::new(claude);
    cmd.args(["-p", "Reply with exactly: ok", "--model", "haiku", "--setting-sources", "project", "--strict-mcp-config", "--no-session-persistence"]);
    cmd.current_dir(&conf).env(KEY, value).env_remove("ANTHROPIC_API_KEY").env_remove("ANTHROPIC_AUTH_TOKEN");
    if let Some(p) = path_with_local_bin(&home) {
        cmd.env("PATH", p);
    }
    run(cmd, LIMIT, Some(value)).map_err(|e| format!("the token didn't work: {e}"))
}

/// `text` with every `sk-ant-…` token, and `secret`, written as `sk-ant-…` / `…`.
fn mask(text: &str, secret: Option<&str>) -> String {
    let mut text = text.to_string();
    if let Some(s) = secret.map(str::trim).filter(|s| !s.is_empty()) {
        text = text.replace(s, "…");
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text.as_str();
    while let Some(i) = rest.find("sk-ant-") {
        out.push_str(&rest[..i + 7]);
        rest = &rest[i + 7..];
        let end = rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-')).unwrap_or(rest.len());
        if end > 0 {
            out.push('…');
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

/// `cmd` with nothing on its stdin, at most `limit`. Its stdout and stderr are one pipe, read on a thread of its own
/// from the start (a child writing more than a pipe holds would block) and taken for a second after the child ends
/// (a grandchild that keeps the pipe open must not hold this up). Err: the last line it wrote, `secret` masked.
fn run(mut cmd: std::process::Command, limit: std::time::Duration, secret: Option<&str>) -> Result<(), String> {
    use std::io::Read;
    use std::process::Stdio;
    let (mut reader, writer) = std::io::pipe().map_err(|e| e.to_string())?;
    cmd.stdin(Stdio::null()).stdout(writer.try_clone().map_err(|e| e.to_string())?).stderr(writer);
    let spawned = cmd.spawn();
    // the pipe's write ends the command holds: closed, so the reader ends with the child
    drop(cmd);
    let mut child = spawned.map_err(|e| format!("can't run claude: {e}"))?;
    let (otx, orx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = reader.read_to_end(&mut buf);
        let _ = otx.send(buf);
    });
    let end = std::time::Instant::now() + limit;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if std::time::Instant::now() < end => std::thread::sleep(std::time::Duration::from_millis(20)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("no answer within {}", if limit.as_secs() >= 60 { format!("{} minutes", limit.as_secs() / 60) } else { format!("{} ms", limit.as_millis()) }));
            }
            Err(e) => return Err(e.to_string()),
        }
    };
    if status.success() {
        return Ok(());
    }
    let out = orx.recv_timeout(std::time::Duration::from_secs(1)).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    let line = out.lines().rev().map(str::trim).find(|l| !l.is_empty()).unwrap_or("failed");
    Err(mask(line, secret))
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

    fn sh(script: &str, secret: Option<&str>, limit_ms: u64) -> (Result<(), String>, std::time::Duration) {
        let t = std::time::Instant::now();
        let mut cmd = std::process::Command::new("sh");
        cmd.args(["-c", script]);
        let r = run(cmd, std::time::Duration::from_millis(limit_ms), secret);
        (r, t.elapsed())
    }

    #[test]
    fn the_runner_replies_with_the_last_line_and_never_the_token() {
        assert_eq!(sh("echo bad SECRET >&2; exit 1", Some("SECRET"), 5000).0, Err("bad …".into()));
        assert_eq!(sh("echo first >&2; echo last; echo >&2; exit 2", None, 5000).0, Err("last".into()), "stdout too: claude -p says why there");
        assert_eq!(sh("echo 'Invalid token sk-ant-oat01-Ab_c-9 (401)'; exit 1", None, 5000).0, Err("Invalid token sk-ant-… (401)".into()));
        assert_eq!(sh("exit 3", None, 5000).0, Err("failed".into()));
        assert_eq!(sh("exit 0", None, 5000).0, Ok(()));
        assert!(sh("read x; exit 0", None, 5000).1 < std::time::Duration::from_secs(2), "nothing on its stdin");
    }

    #[test]
    fn the_runner_stops_a_child_at_its_limit() {
        let (r, took) = sh("sleep 5", None, 200);
        assert!(r.unwrap_err().starts_with("no answer within"), "timeout message");
        assert!(took < std::time::Duration::from_secs(2), "{took:?}");
    }

    #[test]
    fn a_grandchild_holding_the_output_open_does_not_hold_the_runner() {
        let (r, took) = sh("echo oops >&2; sleep 5 >&2 & exit 1", None, 30_000);
        assert!(r.is_err());
        assert!(took < std::time::Duration::from_secs(3), "{took:?}");
    }

    #[test]
    fn a_child_writing_much_output_is_not_blocked() {
        let (r, took) = sh("head -c 300000 /dev/zero | tr '\\0' x >&2; echo >&2; echo done; exit 1", None, 30_000);
        assert_eq!(r, Err("done".into()));
        assert!(took < std::time::Duration::from_secs(5), "{took:?}");
    }

    #[test]
    fn claude_is_found_on_path_then_in_local_bin() {
        let d = dir("find");
        let (home, other) = (d.join("home"), d.join("other"));
        std::fs::create_dir_all(home.join(".local/bin")).unwrap();
        std::fs::create_dir_all(home.join(".claude/local")).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        assert_eq!(find_claude(Some(other.as_os_str()), &home), None);
        std::fs::write(home.join(".claude/local/claude"), "").unwrap();
        assert_eq!(find_claude(Some(other.as_os_str()), &home), Some(home.join(".claude/local/claude")));
        std::fs::write(home.join(".local/bin/claude"), "").unwrap();
        assert_eq!(find_claude(Some(other.as_os_str()), &home), Some(home.join(".local/bin/claude")));
        assert_eq!(find_claude(None, &home), Some(home.join(".local/bin/claude")));
        std::fs::write(other.join("claude"), "").unwrap();
        assert_eq!(find_claude(Some(other.as_os_str()), &home), Some(other.join("claude")), "PATH first");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_pasted_token_is_cleaned_as_claude_switch_does() {
        for pasted in ["sk-ant-oat01-abc", "  sk-ant-oat01-abc \n", "\n\nexport CLAUDE_CODE_OAUTH_TOKEN='sk-ant-oat01-abc'\nnext", "CLAUDE_CODE_OAUTH_TOKEN=\"sk-ant-oat01-abc\"", "sk-ant-oat01-a bc"] {
            assert_eq!(clean_token(pasted), "sk-ant-oat01-abc", "{pasted:?}");
        }
        assert_eq!(clean_token(" \n\t\n"), "");
        assert_eq!(clean_token("exporter"), "exporter", "only `export ` is dropped");
        assert!(looks_like_token("sk-ant-oat01-abc") && !looks_like_token("sk-ant-api03-abc") && !looks_like_token(""));
    }

    #[cfg(unix)]
    fn mode(p: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn a_token_is_stored_as_claude_switch_stores_it() {
        let d = dir("store");
        let tokens = d.join("conf/tokens");
        store(&tokens, "work", "sk-ant-oat01-a\"b").unwrap();
        let f = tokens.join("work.json");
        assert_eq!(std::fs::read_to_string(&f).unwrap(), format!("{{\"env\":{{\"{KEY}\":\"sk-ant-oat01-a\\\"b\"}}}}\n"));
        assert_eq!(value_named(&tokens, "work").as_deref(), Some("sk-ant-oat01-a\"b"));
        #[cfg(unix)]
        assert_eq!((mode(&f), mode(&tokens), mode(&d.join("conf"))), (0o600, 0o700, 0o700));
        // replaced whole, no temp file left
        store(&tokens, "work", "sk-ant-oat01-new").unwrap();
        assert_eq!(value_named(&tokens, "work").as_deref(), Some("sk-ant-oat01-new"));
        assert_eq!(std::fs::read_dir(&tokens).unwrap().count(), 1);
        assert!(store(&tokens, "../x", "sk-ant-oat01-z").is_err());
        assert_eq!(value_named(&tokens, "../work"), None);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_machine_moves_in_settings_json_keeping_the_rest() {
        let d = dir("set-machine");
        let (tokens, settings) = (d.join("tokens"), d.join("settings.json"));
        let before = "{\n  \"permissions\": {\"allow\": [\"Bash\"]},\n  \"env\": {\"ZED\": \"1\"},\n  \"alpha\": \"é\"\n}\n";
        std::fs::write(&settings, before).unwrap();
        assert_eq!(set_machine(&tokens, &settings, Some("sk-ant-oat01-aaaaaa111111")), Ok(None));
        let after = std::fs::read_to_string(&settings).unwrap();
        assert_eq!(after, format!("{{\n  \"permissions\": {{\n    \"allow\": [\n      \"Bash\"\n    ]\n  }},\n  \"env\": {{\n    \"ZED\": \"1\",\n    \"{KEY}\": \"sk-ant-oat01-aaaaaa111111\"\n  }},\n  \"alpha\": \"é\"\n}}\n"), "the keys keep their order");
        assert_eq!(std::fs::read_to_string(d.join("settings.json.bak")).unwrap(), before);
        #[cfg(unix)]
        assert_eq!((mode(&settings), mode(&d.join("settings.json.bak"))), (0o600, 0o600));
        assert_eq!(read(&tokens, &settings).machine, Machine::Other("111111".into()));
        // back to /login: the token no saved one has is kept as manual-<last 6>; env keeps ZED
        assert_eq!(set_machine(&tokens, &settings, None), Ok(Some("manual-111111".into())));
        assert_eq!(value_named(&tokens, "manual-111111").as_deref(), Some("sk-ant-oat01-aaaaaa111111"));
        let t = read(&tokens, &settings);
        assert_eq!(t.machine, Machine::Login);
        assert!(std::fs::read_to_string(&settings).unwrap().contains("\"ZED\": \"1\""));
        // already on /login: nothing written
        let stamp = std::fs::metadata(&settings).unwrap().modified().unwrap();
        assert_eq!(set_machine(&tokens, &settings, None), Ok(None));
        assert_eq!(std::fs::metadata(&settings).unwrap().modified().unwrap(), stamp);
        // a saved token, then /login: nothing more saved; an env left empty goes
        std::fs::write(&settings, "{}").unwrap();
        set_machine(&tokens, &settings, Some("sk-ant-oat01-aaaaaa111111")).unwrap();
        assert_eq!(read(&tokens, &settings).machine, Machine::Token("manual-111111".into()));
        assert_eq!(set_machine(&tokens, &settings, None), Ok(None));
        assert_eq!(std::fs::read_to_string(&settings).unwrap(), "{}\n");
        // the same last 6 characters, another token: a name of its own
        std::fs::write(&settings, format!("{{\"env\":{{\"{KEY}\":\"sk-ant-oat01-bbbbbb111111\"}}}}")).unwrap();
        assert_eq!(set_machine(&tokens, &settings, None), Ok(Some("manual-111111-2".into())));
        // onto another token from one set by hand: kept too, before it is replaced (12-19: it was lost)
        std::fs::write(&settings, format!("{{\"env\":{{\"{KEY}\":\"sk-ant-oat01-cccccc333333\"}}}}")).unwrap();
        assert_eq!(set_machine(&tokens, &settings, Some("sk-ant-oat01-aaaaaa111111")), Ok(Some("manual-333333".into())));
        assert_eq!(value_named(&tokens, "manual-333333").as_deref(), Some("sk-ant-oat01-cccccc333333"));
        assert_eq!(read(&tokens, &settings).machine, Machine::Token("manual-111111".into()));
        // from a saved one, or onto the token it is on already: nothing more saved
        let n = std::fs::read_dir(&tokens).unwrap().count();
        assert_eq!(set_machine(&tokens, &settings, Some("sk-ant-oat01-cccccc333333")), Ok(None));
        assert_eq!(set_machine(&tokens, &settings, Some("sk-ant-oat01-cccccc333333")), Ok(None));
        assert_eq!(std::fs::read_dir(&tokens).unwrap().count(), n);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn leaving_the_machine_keeps_the_order_of_the_other_keys() {
        let d = dir("order");
        let (tokens, settings) = (d.join("tokens"), d.join("settings.json"));
        let on = format!("{{\"a\":1,\"env\":{{\"x\":1,\"{KEY}\":\"sk-ant-oat01-aaaaaa111111\",\"y\":2,\"z\":3}},\"b\":2,\"c\":3}}");
        std::fs::write(&settings, &on).unwrap();
        store(&tokens, "t", "sk-ant-oat01-aaaaaa111111").unwrap();
        set_machine(&tokens, &settings, None).unwrap();
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
        let keys = |v: &serde_json::Value| v.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
        assert_eq!(keys(&v["env"]), ["x", "y", "z"]);
        assert_eq!(keys(&v), ["a", "env", "b", "c"]);
        std::fs::write(&settings, format!("{{\"a\":1,\"env\":{{\"{KEY}\":\"sk-ant-oat01-aaaaaa111111\"}},\"b\":2,\"c\":3}}")).unwrap();
        set_machine(&tokens, &settings, None).unwrap();
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
        assert_eq!(keys(&v), ["a", "b", "c"]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn an_old_token_env_never_replaces_a_saved_file() {
        let d = dir("migrate-free");
        let tokens = d.join("tokens");
        let env = |t: &str| std::fs::write(d.join("token.env"), format!("{KEY}={t}\n")).unwrap();
        store(&tokens, "main", "sk-ant-oat01-aaaaaa111111").unwrap();
        store(&tokens, "main-222222", "sk-ant-oat01-keepme222222").unwrap();
        env("sk-ant-oat01-bbbbbb222222");
        assert_eq!(migrate(&tokens), Some("main-222222-2".into()));
        assert_eq!(value_named(&tokens, "main-222222").as_deref(), Some("sk-ant-oat01-keepme222222"));
        // a main.json that isn't a token is kept too
        std::fs::write(tokens.join("main.json"), "not json").unwrap();
        env("sk-ant-oat01-cccccc333333");
        assert_eq!(migrate(&tokens), Some("main-333333".into()));
        assert_eq!(std::fs::read_to_string(tokens.join("main.json")).unwrap(), "not json");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn only_the_files_read_lists_count_as_saved() {
        let d = dir("is-saved");
        let (tokens, settings) = (d.join("tokens"), d.join("settings.json"));
        let body = format!("{{\"env\":{{\"{KEY}\":\"sk-ant-oat01-aaaaaa111111\"}}}}");
        std::fs::write(tokens.join("my token.json"), &body).unwrap();
        std::fs::write(tokens.join("b.json.bak"), &body).unwrap();
        assert!(!is_saved(&tokens, "sk-ant-oat01-aaaaaa111111"));
        std::fs::write(&settings, &body).unwrap();
        assert_eq!(set_machine(&tokens, &settings, None), Ok(Some("manual-111111".into())));
        assert!(read(&tokens, &settings).get("manual-111111").is_some());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(unix)]
    #[test]
    fn a_dangling_settings_link_is_not_replaced() {
        let d = dir("dangling");
        let (tokens, settings) = (d.join("tokens"), d.join("settings.json"));
        std::os::unix::fs::symlink(d.join("gone/settings.json"), &settings).unwrap();
        assert!(set_machine(&tokens, &settings, Some("sk-ant-oat01-aaaaaa111111")).is_err());
        assert!(std::fs::symlink_metadata(&settings).unwrap().is_symlink(), "the link is still there");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn settings_json_that_isnt_an_object_is_left_alone() {
        let d = dir("bad-settings");
        let (tokens, settings) = (d.join("tokens"), d.join("settings.json"));
        for bad in ["[1]", "{\"a\":1} {}", "{oops", "{\"env\": \"x\"}"] {
            std::fs::write(&settings, bad).unwrap();
            assert!(set_machine(&tokens, &settings, Some("sk-ant-oat01-x")).is_err(), "{bad}");
            assert_eq!(std::fs::read_to_string(&settings).unwrap(), bad);
        }
        // none yet: made
        std::fs::remove_file(&settings).unwrap();
        set_machine(&tokens, &settings, Some("sk-ant-oat01-x")).unwrap();
        assert_eq!(read(&tokens, &settings).machine, Machine::Other("at01-x".into()));
        assert!(!d.join("settings.json.bak").exists(), "nothing to copy");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_settings_json_has_its_target_written() {
        let d = dir("symlink");
        let (tokens, link, target) = (d.join("tokens"), d.join("settings.json"), d.join("dotfiles-settings.json"));
        std::fs::write(&target, "{}").unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();
        set_machine(&tokens, &link, Some("sk-ant-oat01-zzzzzz999999")).unwrap();
        assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink(), "still a link");
        assert_eq!(read(&tokens, &link).machine, Machine::Other("999999".into()));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_old_single_token_moves_to_main() {
        let d = dir("migrate");
        let tokens = d.join("tokens");
        assert_eq!(migrate(&tokens), None);
        std::fs::write(d.join("token.env"), "# Long-term token của claude-switch\nexport CLAUDE_CODE_OAUTH_TOKEN=\"sk-ant-oat01-old111\"\n").unwrap();
        assert_eq!(migrate(&tokens).as_deref(), Some("main"));
        assert_eq!(value_named(&tokens, "main").as_deref(), Some("sk-ant-oat01-old111"));
        assert!(!d.join("token.env").exists());
        // main is another token: main-<last 6>
        std::fs::write(d.join("token.env"), "CLAUDE_CODE_OAUTH_TOKEN=sk-ant-oat01-new222\n").unwrap();
        assert_eq!(migrate(&tokens).as_deref(), Some("main-new222"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_token_is_checked_only_when_it_looks_like_one() {
        let d = dir("check");
        assert!(check("sk-ant-api03-x", &d.join("tokens")).unwrap_err().contains("claude setup-token"));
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
