//! cs: pick any Claude Code session on this machine (every project dir) and open it in a new terminal window.
//!
//! Reads ~/.claude/projects/*/<session>.jsonl incrementally (cache in ~/.cache/cs/index.json),
//! shows time, dir, title, branch, last-turn context size and whether the session is open now.
//! Enter: new window (TRE `terminal`, e.g. konsole-zed) in the session's dir running `cl --resume ID`, then cs quits.
//! n: same, new session in that dir · / filter · g group · r reload · q quit.

use chrono::Utc;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Cell, Paragraph, Row, Table, TableState};
use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;
use cs::*;

/// by how full the context is against the session's auto-compact window
fn ctx_style(ctx: u64, window: u64) -> Style {
    match ctx_level(ctx, window) {
        0 => Style::default().fg(Color::DarkGray),
        1 => Style::default().fg(Color::Yellow),
        _ => Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
    }
}

// ---------------------------------------------------------------- app

#[derive(Clone, Copy, PartialEq)]
enum Action {
    Resume,
    New,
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
        Span::styled(if app.group { "  [grouped by folder]" } else { "" }, Style::default().fg(Color::Magenta)),
        // against each session's auto-compact window (ctx_level): half of it / 80% of it, at most 200k / 400k
        Span::styled("   ctx: ", Style::default().fg(Color::DarkGray)),
        Span::styled("heavy", Style::default().fg(Color::Yellow)),
        Span::styled(" · ", Style::default().fg(Color::DarkGray)),
        Span::styled("near auto-compact", Style::default().fg(Color::Red)),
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
                Cell::from(Line::from(kfmt(s.ctx)).right_aligned()).style(ctx_style(s.ctx, s.window)),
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
        lines.push(Line::from(vec![Span::styled(" last prompt: ", Style::default().fg(Color::DarkGray)),
                                   Span::raw(right_trunc(&last, w.saturating_sub(16)))]));
        let run = app.running.get(&s.path).map(|p| format!(" · OPEN (pid {p})")).unwrap_or_default();
        let model = s.model.as_deref().unwrap_or("?").trim_start_matches("claude-");
        lines.push(Line::from(Span::styled(
            format!(" {} · {} request{} · since {} · {} · ctx {} · {:.1} MB · {}{}", tilde(s.cwd.as_deref().unwrap_or("?")), s.prompts, if s.prompts == 1 { "" } else { "s" },
                    local(&s.first_ts), model, format!("{} / {}", kfmt(s.ctx), tokens_short(s.window.max(1))), s.size as f64 / 1e6, &s.id[..8.min(s.id.len())], run),
            Style::default().fg(Color::DarkGray),
        )));
        let hint = if !app.msg.is_empty() {
            Span::styled(format!(" {}", app.msg), Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD))
        } else if ctx_level(s.ctx, s.window) == 2 {
            Span::styled(" heavy session: every turn resends the whole context — consider n (new session) or /compact right after resuming",
                         Style::default().fg(Color::Red))
        } else if s.cwd.as_deref().map(encode).as_deref() != Some(s.folder.as_str()) {
            Span::styled(format!(" ⚠ stored folder ({}) doesn't match cwd: resume may not find the session", s.folder), Style::default().fg(Color::Yellow))
        } else {
            Span::raw("")
        };
        lines.push(Line::from(hint));
    }
    f.render_widget(Paragraph::new(lines), prev);

    let keys = if app.searching {
        " type to filter · ↑↓ select · Enter open · Esc clear filter · Tab keep filter"
    } else {
        " Enter open in a new window · n new session in this folder · / search · g group by folder · r reload · q quit"
    };
    f.render_widget(Paragraph::new(Span::styled(keys, Style::default().fg(Color::DarkGray))), foot);
}

/// The claude command the new window runs: $CS_CLAUDE, else the user's `cl` (a fish function, or an alias or function
/// in ~/.zshrc / ~/.bashrc, run from an interactive shell) if there is one, else `claude`.
/// macOS: the window's first shell is a login shell that doesn't read .zshrc, so `cl` means what the alias says.
fn claude_cmd() -> String {
    if let Ok(c) = std::env::var("CS_CLAUDE") {
        if !c.trim().is_empty() {
            return c;
        }
    }
    if cfg!(target_os = "macos") {
        for f in [".zshrc", ".bashrc", ".bash_profile"] {
            let Ok(text) = fs::read_to_string(home().join(f)) else { continue };
            if let Some(v) = text.lines().filter_map(|l| l.trim_start().strip_prefix("alias cl=")).last() {
                let v = v.trim();
                let v = v.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')).or_else(|| v.strip_prefix('"').and_then(|v| v.strip_suffix('"'))).unwrap_or(v);
                if !v.trim().is_empty() {
                    return v.trim().to_string();
                }
            }
        }
        return "claude".into();
    }
    // a `cl` fish function, or an alias/function `cl` in ~/.zshrc or ~/.bashrc (run from an interactive shell)
    if home().join(".config/fish/functions/cl.fish").exists() || rc_defines("cl") { "cl".into() } else { "claude".into() }
}

/// macOS: a new window of Ghostty (if installed and $CS_TERMINAL isn't "terminal") or else Terminal.app, in the
/// session's dir: a login shell runs claude, then stays as an interactive shell there.
#[cfg(target_os = "macos")]
fn spawn_window(s: &Info, action: Action) -> Result<String, String> {
    let dir = s.cwd.clone().unwrap_or_default();
    if !Path::new(&dir).is_dir() {
        return Err(format!("folder no longer exists: {dir}"));
    }
    let run = match action {
        Action::Resume => format!("{} --resume {}", claude_cmd(), s.id),
        Action::New => claude_cmd(),
    };
    let sh = std::env::var("SHELL").ok().filter(|s| s.starts_with('/')).unwrap_or_else(|| "/bin/zsh".into());
    let line = format!("{run}; exec {} -l -i", sh_quote(&sh));
    let want = std::env::var("CS_TERMINAL").unwrap_or_default().to_lowercase();
    let ghostty = ["/Applications/Ghostty.app", &format!("{}/Applications/Ghostty.app", home().display())]
        .into_iter()
        .find(|p| Path::new(p).is_dir())
        .map(String::from);
    let mut cmd;
    let name;
    match ghostty.filter(|_| want != "terminal") {
        Some(app) => {
            // its own Ghostty instance (open -n) that quits with its window and restores nothing
            cmd = Command::new("open");
            cmd.args(["-na", &app, "--args"])
                .arg(format!("--working-directory={dir}"))
                .args(["--window-save-state=never", "--quit-after-last-window-closed=true", "-e", &sh, "-l", "-c", &line]);
            name = "Ghostty";
        }
        None => {
            // Terminal.app runs the line in its own login shell: cd there first
            let script = format!("cd {} && {line}", sh_quote(&dir));
            cmd = Command::new("osascript");
            cmd.args(["-e", "on run argv", "-e", "tell application \"Terminal\"", "-e", "activate", "-e", "do script (item 1 of argv)", "-e", "end tell", "-e", "end run", &script]);
            name = "Terminal";
        }
    }
    cmd.current_dir(&dir).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    match cmd.status() {
        Ok(st) if st.success() => Ok(format!("opened a new window: {} ({})", right_trunc(&title(s), 60), tilde(&dir))),
        Ok(st) => Err(format!("{name} failed: {st}")),
        Err(e) => Err(format!("couldn't open {name}: {e}")),
    }
}

/// terminal: $CS_TERMINAL, else `terminal = ...` from ~/.config/tre/config, else konsole.
#[cfg(not(target_os = "macos"))]
fn terminal_cmd() -> Vec<String> {
    let from_env = std::env::var("CS_TERMINAL").ok().filter(|s| !s.trim().is_empty());
    let from_tre = || {
        fs::read_to_string(home().join(".config/tre/config")).ok()?.lines().find_map(|l| {
            let l = l.split('#').next()?.trim();
            let (k, v) = l.split_once('=')?;
            (k.trim() == "terminal" && !v.trim().is_empty()).then(|| v.trim().to_string())
        })
    };
    from_env.or_else(from_tre).unwrap_or_else(|| "konsole".into()).split_whitespace().map(String::from).collect()
}

/// New terminal window in the session's dir running claude; after claude exits the window stays a shell in that
/// dir (fish -C for a fish user, else $SHELL as login_shell_running sets it up). setsid -f detaches it, so closing
/// the window cs ran in does not take it down.
#[cfg(not(target_os = "macos"))]
fn spawn_window(s: &Info, action: Action) -> Result<String, String> {
    let dir = s.cwd.clone().unwrap_or_default();
    if !Path::new(&dir).is_dir() {
        return Err(format!("folder no longer exists: {dir}"));
    }
    let run = match action {
        Action::Resume => format!("{} --resume {}", claude_cmd(), s.id),
        Action::New => claude_cmd(),
    };
    let term = terminal_cmd();
    let mut cmd = Command::new("setsid");
    let (sh, args) = if fish_user() { ("fish".to_string(), vec!["-C".to_string(), run]) } else { login_shell_running(&run) };
    cmd.arg("-f").args(&term).args(["--workdir", &dir, "-e", &sh]).args(&args);
    cmd.current_dir(&dir).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    match cmd.status() {
        Ok(st) if st.success() => Ok(format!("opened a new window: {} ({})", right_trunc(&title(s), 60), tilde(&dir))),
        Ok(st) => Err(format!("{} failed: {st}", term.join(" "))),
        Err(e) => Err(format!("couldn't run setsid/{}: {e}", term.first().map(String::as_str).unwrap_or("?"))),
    }
}

fn run_ui(all: Vec<Info>) -> std::io::Result<Option<String>> {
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
                        app.msg = format!("this session is open in another window (pid {pid}): Enter again to open it anyway (two places writing one session)");
                        continue;
                    }
                }
                match spawn_window(&s, Action::Resume) {
                    Ok(m) => break Some(m),
                    Err(e) => app.msg = e,
                }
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
                app = App::new(load_sessions(&Blocking::no_window()));
                app.query = q;
                app.group = group;
                app.refilter();
                app.msg = "reloaded".into();
            }
            KeyCode::Char('n') => {
                if let Some(s) = app.selected().cloned() {
                    match spawn_window(&s, Action::New) {
                        Ok(m) => break Some(m),
                        Err(e) => app.msg = e,
                    }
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
    // the windows cs opens must run claude as a session of its own (see drop_parent_claude_env)
    drop_parent_claude_env();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!(
            "cs: pick a Claude Code session from any folder and open it in a new terminal window.\n\n  cs          open the list\n  cs --list   print the list (no TUI)\n\nKeys: Enter open in a new window (resume) · n new session in that folder · / search (diacritics optional) · g group by folder · r reload · q quit\nTerminal: $CS_TERMINAL, else the `terminal =` line in ~/.config/tre/config, else konsole (macOS: Ghostty, else Terminal.app).\nClaude command: $CS_CLAUDE, else `cl` (a fish function, or an alias/function in ~/.zshrc or ~/.bashrc) if there is one, else `claude`."
        );
        return;
    }
    let all = load_sessions(&Blocking::no_window());
    if args.iter().any(|a| a == "--list") {
        list(&all);
        return;
    }
    match run_ui(all) {
        Ok(Some(msg)) => println!("{msg}"),
        Ok(None) => {}
        Err(e) => {
            ratatui::restore();
            eprintln!("cs: {e}");
            std::process::exit(1);
        }
    }
}
