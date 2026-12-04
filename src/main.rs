//! cs: pick any Claude Code session on this machine (every project dir) and resume it.
//!
//! Reads ~/.claude/projects/*/<session>.jsonl incrementally (cache in ~/.cache/cs/index.json),
//! shows time, dir, title, branch, last-turn context size and whether the session is open now.
//! Enter resume · t new Konsole tab · n new session in that dir · o cd only · / filter · g group · q quit.
//! With `--emit FILE` (used by the fish function `cs`) it writes the chosen dir + action for the shell
//! to run, so the shell ends up in the project dir; without it, it chdirs and execs claude itself.

use chrono::{DateTime, Local, Utc};
use memchr::memmem;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Cell, Paragraph, Row, Table, TableState};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Seek, SeekFrom, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, UNIX_EPOCH};
use unicode_normalization::UnicodeNormalization;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

const CACHE_VERSION: u32 = 1;

#[derive(Serialize, Deserialize, Clone, Default, Debug)]
struct Info {
    path: String,
    id: String,
    folder: String,
    size: u64,
    mtime: u64,
    scanned: u64,
    cwd: Option<String>,
    branch: Option<String>,
    first_ts: Option<String>,
    last_ts: Option<String>,
    ai_title: Option<String>,
    name: Option<String>,
    last_prompt: Option<String>,
    first_prompt: Option<String>,
    model: Option<String>,
    ctx: u64,
    prompts: u32,
    sdk: Option<bool>,
}

#[derive(Serialize, Deserialize, Default)]
struct Cache {
    version: u32,
    files: HashMap<String, Info>,
}

// ---------------------------------------------------------------- scanning

fn json_string_at(line: &[u8], key: &[u8]) -> Option<String> {
    let i = memmem::find(line, key)? + key.len();
    let mut de = serde_json::Deserializer::from_slice(&line[i..]).into_iter::<String>();
    de.next()?.ok()
}

fn json_rfind_string(line: &[u8], key: &[u8]) -> Option<String> {
    let i = memmem::rfind(line, key)? + key.len();
    let mut de = serde_json::Deserializer::from_slice(&line[i..]).into_iter::<String>();
    de.next()?.ok()
}

fn json_num_at(line: &[u8], key: &[u8]) -> u64 {
    match memmem::find(line, key) {
        Some(i) => line[i + key.len()..].iter().take_while(|b| b.is_ascii_digit()).fold(0u64, |a, b| a * 10 + (b - b'0') as u64),
        None => 0,
    }
}

fn clean_prompt(s: &str) -> Option<String> {
    let t = s.trim();
    if t.is_empty() || t.starts_with("<command-") || t.starts_with("<local-command") || t.starts_with("Caveat:")
        || t.starts_with("<system-reminder>") || t.starts_with("[Request interrupted")
    {
        return None;
    }
    Some(t.split_whitespace().collect::<Vec<_>>().join(" "))
}

fn handle_line(line: &[u8], info: &mut Info) {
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

fn scan(path: &Path, info: &mut Info) -> std::io::Result<()> {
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

fn home() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/".into()))
}

fn cache_path() -> PathBuf {
    home().join(".cache/cs/index.json")
}

fn load_sessions() -> Vec<Info> {
    let root = home().join(".claude/projects");
    let mut cache: Cache = fs::read(cache_path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    if cache.version != CACHE_VERSION {
        cache = Cache { version: CACHE_VERSION, ..Default::default() };
    }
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
            }
            fresh.insert(key, info.clone());
            if info.sdk != Some(true) && (info.first_prompt.is_some() || info.last_prompt.is_some()) && info.cwd.is_some() {
                out.push(info);
            }
        }
    }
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

fn encode(dir: &str) -> String {
    dir.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect()
}

/// session path → pid, for claude processes running now (exact via --resume/--session-id, else newest file in its dir
/// modified after the process started).
fn running(sessions: &[Info]) -> HashMap<String, u32> {
    let mut res = HashMap::new();
    let btime = fs::read_to_string("/proc/stat").ok().and_then(|s| {
        s.lines().find(|l| l.starts_with("btime ")).and_then(|l| l[6..].trim().parse::<u64>().ok())
    });
    let Ok(procs) = fs::read_dir("/proc") else { return res };
    for p in procs.flatten() {
        let Ok(pid) = p.file_name().to_string_lossy().parse::<u32>() else { continue };
        let Ok(cmd) = fs::read(format!("/proc/{pid}/cmdline")) else { continue };
        let args: Vec<String> = cmd.split(|b| *b == 0).map(|a| String::from_utf8_lossy(a).to_string()).collect();
        let exe = args.first().map(|a| a.rsplit('/').next().unwrap_or("").to_string()).unwrap_or_default();
        if exe != "claude" || args.iter().any(|a| a == "-p" || a == "--print") {
            continue;
        }
        let pos = args.iter().position(|a| a == "--resume" || a == "-r" || a == "--session-id");
        if let Some(id) = pos.and_then(|i| args.get(i + 1)) {
            if let Some(s) = sessions.iter().find(|s| &s.id == id) {
                res.insert(s.path.clone(), pid);
                continue;
            }
        }
        let Ok(cwd) = fs::read_link(format!("/proc/{pid}/cwd")) else { continue };
        let folder = encode(&cwd.to_string_lossy());
        let start = fs::read_to_string(format!("/proc/{pid}/stat")).ok().and_then(|s| {
            let after = s.rsplit(')').next()?.split_whitespace().nth(19)?.parse::<u64>().ok()?;
            Some(btime? + after / 100)
        });
        let cand = sessions
            .iter()
            .filter(|s| s.folder == folder && start.map_or(true, |st| s.mtime + 5 >= st) && !res.contains_key(&s.path))
            .max_by_key(|s| s.mtime);
        if let Some(s) = cand {
            res.insert(s.path.clone(), pid);
        }
    }
    res
}

// ---------------------------------------------------------------- formatting

fn fold(s: &str) -> String {
    s.nfd()
        .filter(|c| !('\u{0300}'..='\u{036f}').contains(c))
        .map(|c| match c {
            'đ' | 'Đ' => 'd',
            c => c,
        })
        .collect::<String>()
        .to_lowercase()
}

fn ago(ts: &Option<String>, now: i64) -> String {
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

fn local(ts: &Option<String>) -> String {
    ts.as_deref()
        .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
        .map(|t| t.with_timezone(&Local).format("%d/%m %H:%M").to_string())
        .unwrap_or_else(|| "?".into())
}

fn tilde(p: &str) -> String {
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
fn left_trunc(s: &str, w: usize) -> String {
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

fn right_trunc(s: &str, w: usize) -> String {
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

fn title(s: &Info) -> String {
    s.name.clone().or_else(|| s.ai_title.clone()).or_else(|| s.last_prompt.clone()).or_else(|| s.first_prompt.clone()).unwrap_or_default()
}

fn ctx_style(ctx: u64) -> Style {
    match ctx {
        0..=199_999 => Style::default().fg(Color::DarkGray),
        200_000..=399_999 => Style::default().fg(Color::Yellow),
        _ => Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
    }
}

fn kfmt(n: u64) -> String {
    if n == 0 {
        "-".into()
    } else {
        format!("{}k", (n + 500) / 1000)
    }
}

// ---------------------------------------------------------------- app

#[derive(Clone, Copy, PartialEq)]
enum Action {
    Resume,
    New,
    Cd,
}

struct App {
    all: Vec<Info>,
    haystack: Vec<String>,
    view: Vec<usize>,
    state: TableState,
    query: String,
    searching: bool,
    group: bool,
    running: HashMap<String, u32>,
    msg: String,
    confirm: Option<usize>,
}

impl App {
    fn new(all: Vec<Info>) -> Self {
        let haystack = all
            .iter()
            .map(|s| {
                fold(&format!(
                    "{} {} {} {} {} {}",
                    title(s),
                    tilde(s.cwd.as_deref().unwrap_or("")),
                    s.branch.as_deref().unwrap_or(""),
                    s.last_prompt.as_deref().unwrap_or(""),
                    s.first_prompt.as_deref().unwrap_or(""),
                    s.id
                ))
            })
            .collect();
        let running = running(&all);
        let mut app = App { all, haystack, view: vec![], state: TableState::default(), query: String::new(), searching: false,
                            group: false, running, msg: String::new(), confirm: None };
        app.refilter();
        app
    }

    fn refilter(&mut self) {
        let terms: Vec<String> = fold(&self.query).split_whitespace().map(String::from).collect();
        self.view = (0..self.all.len()).filter(|&i| terms.iter().all(|t| self.haystack[i].contains(t.as_str()))).collect();
        if self.group {
            let all = &self.all;
            let mut latest: HashMap<&str, &str> = HashMap::new();
            for &i in &self.view {
                let d = all[i].cwd.as_deref().unwrap_or("");
                let t = all[i].last_ts.as_deref().unwrap_or("");
                let e = latest.entry(d).or_insert(t);
                if t > *e {
                    *e = t;
                }
            }
            self.view.sort_by(|&a, &b| {
                let (da, db) = (all[a].cwd.as_deref().unwrap_or(""), all[b].cwd.as_deref().unwrap_or(""));
                latest[db].cmp(latest[da]).then(da.cmp(db)).then(all[b].last_ts.cmp(&all[a].last_ts))
            });
        }
        self.state.select(if self.view.is_empty() { None } else { Some(0) });
        self.confirm = None;
    }

    fn selected(&self) -> Option<&Info> {
        self.state.selected().and_then(|i| self.view.get(i)).map(|&i| &self.all[i])
    }

    fn move_by(&mut self, d: i64) {
        if self.view.is_empty() {
            return;
        }
        let i = self.state.selected().unwrap_or(0) as i64 + d;
        self.state.select(Some(i.clamp(0, self.view.len() as i64 - 1) as usize));
        self.confirm = None;
        self.msg.clear();
    }
}

fn draw(f: &mut ratatui::Frame, app: &mut App) {
    let area = f.area();
    let [head, body, prev, foot] =
        Layout::vertical([Constraint::Length(1), Constraint::Min(3), Constraint::Length(3), Constraint::Length(1)]).areas(area);
    let now = Utc::now().timestamp();

    let q = if app.searching { format!("/{}▏", app.query) } else if app.query.is_empty() { String::new() } else { format!("/{}", app.query) };
    let head_line = Line::from(vec![
        Span::styled(format!(" Claude sessions · {}/{} ", app.view.len(), app.all.len()), Style::default().add_modifier(Modifier::BOLD)),
        Span::styled(q, Style::default().fg(Color::Cyan)),
        Span::styled(if app.group { "  [gom theo thư mục]" } else { "" }, Style::default().fg(Color::Magenta)),
        Span::styled("   ctx: <200k · ", Style::default().fg(Color::DarkGray)),
        Span::styled("<400k", Style::default().fg(Color::Yellow)),
        Span::styled(" · ", Style::default().fg(Color::DarkGray)),
        Span::styled("≥400k", Style::default().fg(Color::Red)),
    ]);
    f.render_widget(Paragraph::new(head_line), head);

    let dir_w = 30usize.min((body.width as usize).saturating_sub(40) / 2).max(12);
    let mut prev_dir = String::new();
    let rows: Vec<Row> = app
        .view
        .iter()
        .map(|&i| {
            let s = &app.all[i];
            let dir = tilde(s.cwd.as_deref().unwrap_or("?"));
            let shown_dir = if app.group && dir == prev_dir { String::new() } else { left_trunc(&dir, dir_w) };
            prev_dir = dir.clone();
            let run = if app.running.contains_key(&s.path) { "●" } else { "" };
            let warn = if s.cwd.as_deref().map(encode).as_deref() != Some(s.folder.as_str()) { "⚠ " } else { "" };
            Row::new(vec![
                Cell::from(ago(&s.last_ts, now)).style(Style::default().fg(Color::DarkGray)),
                Cell::from(shown_dir).style(Style::default().fg(Color::Blue)),
                Cell::from(format!("{warn}{}", title(s))),
                Cell::from(s.branch.clone().unwrap_or_default()).style(Style::default().fg(Color::Green)),
                Cell::from(Line::from(kfmt(s.ctx)).right_aligned()).style(ctx_style(s.ctx)),
                Cell::from(run).style(Style::default().fg(Color::LightGreen)),
            ])
        })
        .collect();
    let table = Table::new(
        rows,
        [Constraint::Length(4), Constraint::Length(dir_w as u16), Constraint::Min(20), Constraint::Length(16), Constraint::Length(5), Constraint::Length(1)],
    )
    .column_spacing(1)
    .row_highlight_style(Style::default().bg(Color::Rgb(40, 60, 48)).add_modifier(Modifier::BOLD))
    .highlight_symbol("▶ ");
    f.render_stateful_widget(table, body, &mut app.state);

    let mut lines = vec![];
    if let Some(s) = app.selected() {
        let w = prev.width as usize;
        let last = s.last_prompt.clone().or_else(|| s.first_prompt.clone()).unwrap_or_default();
        lines.push(Line::from(vec![Span::styled(" prompt cuối: ", Style::default().fg(Color::DarkGray)),
                                   Span::raw(right_trunc(&last, w.saturating_sub(16)))]));
        let run = app.running.get(&s.path).map(|p| format!(" · ĐANG MỞ (pid {p})")).unwrap_or_default();
        let model = s.model.as_deref().unwrap_or("?").trim_start_matches("claude-");
        lines.push(Line::from(Span::styled(
            format!(" {} · {} prompt · từ {} · {} · ctx {} · {:.1} MB · {}{}", tilde(s.cwd.as_deref().unwrap_or("?")), s.prompts,
                    local(&s.first_ts), model, kfmt(s.ctx), s.size as f64 / 1e6, &s.id[..8.min(s.id.len())], run),
            Style::default().fg(Color::DarkGray),
        )));
        let hint = if !app.msg.is_empty() {
            Span::styled(format!(" {}", app.msg), Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD))
        } else if s.ctx >= 400_000 {
            Span::styled(" phiên nặng: mỗi lượt gửi lại cả context — cân nhắc n (phiên mới) hoặc /compact ngay sau khi resume",
                         Style::default().fg(Color::Red))
        } else if s.cwd.as_deref().map(encode).as_deref() != Some(s.folder.as_str()) {
            Span::styled(format!(" ⚠ thư mục lưu ({}) không khớp cwd: resume có thể không thấy phiên", s.folder), Style::default().fg(Color::Yellow))
        } else {
            Span::raw("")
        };
        lines.push(Line::from(hint));
    }
    f.render_widget(Paragraph::new(lines), prev);

    let keys = if app.searching {
        " gõ để lọc · ↑↓ chọn · Enter resume · Esc thôi lọc · Tab giữ lọc"
    } else {
        " Enter resume · t tab mới · n phiên mới ở đây · o chỉ cd · / tìm · g gom thư mục · r làm mới · q thoát"
    };
    f.render_widget(Paragraph::new(Span::styled(keys, Style::default().fg(Color::DarkGray))), foot);
}

fn claude_cmd() -> Vec<String> {
    std::env::var("CS_CLAUDE").ok().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| "claude".into())
        .split_whitespace().map(String::from).collect()
}

/// New tab in the Konsole window cs runs in (D-Bus newSession), the command handed over through
/// ~/.cache/cs/pending.tsv and run by ~/.config/fish/conf.d/cs-pending.fish (Konsole blocks runCommand
/// unless its security-sensitive D-Bus API is enabled). Outside Konsole: a new terminal window.
fn open_tab(s: &Info) -> Result<String, String> {
    let dir = s.cwd.clone().unwrap_or_default();
    let cmd = claude_cmd().join(" ");
    if let (Ok(svc), Ok(win)) = (std::env::var("KONSOLE_DBUS_SERVICE"), std::env::var("KONSOLE_DBUS_WINDOW")) {
        let pending = home().join(".cache/cs/pending.tsv");
        let now = std::time::SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let real = fs::canonicalize(&dir).map(|p| p.to_string_lossy().to_string()).unwrap_or(dir.clone());
        let mut f = fs::OpenOptions::new().create(true).append(true).open(&pending).map_err(|e| e.to_string())?;
        writeln!(f, "{now}\t{real}\t{}\t{cmd}", s.id).map_err(|e| e.to_string())?;
        let q = |args: &[&str]| -> Option<String> {
            let o = Command::new("qdbus6").args(args).stderr(Stdio::null()).output().ok()?;
            o.status.success().then(|| String::from_utf8_lossy(&o.stdout).trim().to_string())
        };
        let profile = q(&[&svc, &win, "defaultProfile"]).unwrap_or_default();
        return match q(&[&svc, &win, "newSession", &profile, &dir]) {
            Some(n) => Ok(format!("đã mở tab mới (session {n}): {}", right_trunc(&title(s), 50))),
            None => Err("qdbus6 newSession lỗi: thử Enter thay vì t".into()),
        };
    }
    let term = std::env::var("CS_TERMINAL").unwrap_or_else(|_| "konsole".into());
    let mut parts = term.split_whitespace();
    let prog = parts.next().unwrap_or("konsole").to_string();
    Command::new(&prog)
        .args(parts)
        .args(["--workdir", &dir, "-e", "fish", "-C", &format!("{cmd} --resume {}", s.id)])
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
        .spawn()
        .map(|_| format!("đã mở cửa sổ mới: {}", right_trunc(&title(s), 50)))
        .map_err(|e| format!("không mở được {prog}: {e}"))
}

fn run_ui(all: Vec<Info>) -> std::io::Result<Option<(Info, Action)>> {
    let mut app = App::new(all);
    let mut terminal = ratatui::init();
    let res = loop {
        terminal.draw(|f| draw(f, &mut app))?;
        if !event::poll(Duration::from_millis(500))? {
            continue;
        }
        let Event::Key(k) = event::read()? else { continue };
        if k.kind != KeyEventKind::Press {
            continue;
        }
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        match k.code {
            KeyCode::Up => app.move_by(-1),
            KeyCode::Down => app.move_by(1),
            KeyCode::PageUp => app.move_by(-15),
            KeyCode::PageDown => app.move_by(15),
            KeyCode::Char('p') if ctrl => app.move_by(-1),
            KeyCode::Char('n') if ctrl => app.move_by(1),
            KeyCode::Char('c') if ctrl => break None,
            KeyCode::Enter => {
                let Some(i) = app.state.selected() else { continue };
                let s = app.all[app.view[i]].clone();
                if let Some(pid) = app.running.get(&s.path) {
                    if app.confirm != Some(i) {
                        app.confirm = Some(i);
                        app.msg = format!("phiên này đang mở ở cửa sổ khác (pid {pid}): Enter lần nữa để vẫn resume (2 nơi cùng ghi một phiên)");
                        continue;
                    }
                }
                break Some((s, Action::Resume));
            }
            KeyCode::Esc if app.searching => {
                app.searching = false;
                app.query.clear();
                app.refilter();
            }
            KeyCode::Tab if app.searching => app.searching = false,
            KeyCode::Backspace if app.searching => {
                app.query.pop();
                app.refilter();
            }
            KeyCode::Char(c) if app.searching && !ctrl => {
                app.query.push(c);
                app.refilter();
            }
            KeyCode::Char('/') => app.searching = true,
            KeyCode::Char('q') | KeyCode::Esc => break None,
            KeyCode::Char('k') => app.move_by(-1),
            KeyCode::Char('j') => app.move_by(1),
            KeyCode::Home => app.state.select(Some(0)),
            KeyCode::End => app.state.select(Some(app.view.len().saturating_sub(1))),
            KeyCode::Char('g') => {
                app.group = !app.group;
                app.refilter();
            }
            KeyCode::Char('r') => {
                let q = app.query.clone();
                let group = app.group;
                app = App::new(load_sessions());
                app.query = q;
                app.group = group;
                app.refilter();
                app.msg = "đã làm mới".into();
            }
            KeyCode::Char('t') => {
                if let Some(s) = app.selected().cloned() {
                    app.msg = match open_tab(&s) {
                        Ok(m) | Err(m) => m,
                    };
                }
            }
            KeyCode::Char('n') => {
                if let Some(s) = app.selected().cloned() {
                    break Some((s, Action::New));
                }
            }
            KeyCode::Char('o') => {
                if let Some(s) = app.selected().cloned() {
                    break Some((s, Action::Cd));
                }
            }
            _ => {}
        }
    };
    ratatui::restore();
    Ok(res)
}

fn list(all: &[Info]) {
    let now = Utc::now().timestamp();
    let run = running(all);
    let mut out = std::io::stdout().lock();
    for s in all {
        let r = writeln!(
            out,
            "{:>4}  {:<32}  {:<50}  {:<14}  {:>5}{}",
            ago(&s.last_ts, now),
            left_trunc(&tilde(s.cwd.as_deref().unwrap_or("?")), 32),
            right_trunc(&title(s), 50),
            right_trunc(s.branch.as_deref().unwrap_or(""), 14),
            kfmt(s.ctx),
            if run.contains_key(&s.path) { " ●" } else { "" }
        );
        if r.is_err() {
            break; // e.g. piped into head
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!("cs: chọn phiên Claude Code ở mọi thư mục rồi resume.\n\n  cs              mở TUI (hàm fish `cs` để sau khi thoát claude vẫn đứng trong thư mục project)\n  cs --list       in danh sách (không TUI)\n  cs --emit FILE  ghi lựa chọn cho shell: dòng 1 thư mục, dòng 2 `resume ID` | `new` | trống\n\nPhím: Enter resume · t tab Konsole mới · n phiên mới ở thư mục đó · o chỉ cd · / tìm (không dấu cũng được) · g gom thư mục · r làm mới · q thoát\nCS_CLAUDE: lệnh claude dùng để chạy (mặc định `claude`; hàm fish đặt `cl`).");
        return;
    }
    let all = load_sessions();
    if args.iter().any(|a| a == "--list") {
        list(&all);
        return;
    }
    let emit = args.iter().position(|a| a == "--emit").and_then(|i| args.get(i + 1)).cloned();
    let choice = match run_ui(all) {
        Ok(c) => c,
        Err(e) => {
            ratatui::restore();
            eprintln!("cs: {e}");
            std::process::exit(1);
        }
    };
    let Some((s, action)) = choice else { return };
    let dir = s.cwd.clone().unwrap_or_default();
    if let Some(path) = emit {
        let line2 = match action {
            Action::Resume => format!("resume {}", s.id),
            Action::New => "new".into(),
            Action::Cd => String::new(),
        };
        if let Ok(mut f) = File::create(path) {
            let _ = writeln!(f, "{dir}\n{line2}");
        }
        return;
    }
    if action == Action::Cd {
        println!("{dir}\n(chạy qua hàm fish `cs` thì shell tự cd vào đây)");
        return;
    }
    if let Err(e) = std::env::set_current_dir(&dir) {
        eprintln!("cs: không vào được {dir}: {e}");
        std::process::exit(1);
    }
    let mut cmd = claude_cmd();
    if action == Action::Resume {
        cmd.push("--resume".into());
        cmd.push(s.id.clone());
    }
    let err = Command::new(&cmd[0]).args(&cmd[1..]).exec();
    eprintln!("cs: không chạy được {}: {err}", cmd[0]);
    std::process::exit(1);
}
