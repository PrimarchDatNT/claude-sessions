//! A session's log, read from its transcript: each request the person typed with the first line of Claude's last
//! reply to it, the messages they typed while a turn ran, and the `! commands` they ran. No model is called.
//!
//! Same reading as agent-tools' `cc-log`: background-task notifications, compaction summaries, meta and
//! subagent lines are not the person's words; a reply after a `! command` belongs to that command.
use serde_json::Value;
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// a request: a new numbered row
    Ask,
    /// typed while a turn was running (Claude Code queues it into the running turn)
    MidTurn,
    /// a `! command` run from the prompt
    Bang,
}

#[derive(Clone, Debug)]
pub struct Row {
    pub kind: Kind,
    /// the request's number, counted over requests only (0 on MidTurn and Bang rows, and on the placeholder for
    /// replies that came before any request)
    pub n: u32,
    pub ts: String,
    pub text: String,
    /// the first line of Claude's last reply to this row (None: no reply yet, or none)
    pub reply: Option<String>,
    /// that reply in full
    pub reply_full: Option<String>,
    pub interrupted: bool,
}

fn text_of(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter(|p| p.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn between<'a>(s: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let start = s.find(open)? + open.len();
    let end = s[start..].find(close)? + start;
    Some(&s[start..end])
}

fn squash(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A reply's first readable line: replies lead with the verdict. Skips tables, fences and rules; drops heading
/// marks, list bullets and bold.
pub fn first_line(text: &str) -> String {
    let mut code = false;
    for line in text.lines() {
        let l = line.trim();
        if l.starts_with("```") {
            // a fence line; "```npm ci``` fixed it" opens nothing
            if code || !l[3..].contains("```") {
                code = !code;
                continue;
            }
        }
        if code || l.is_empty() || l.starts_with('|') || l.chars().all(|c| "-|: ".contains(c)) {
            continue;
        }
        let heading = l.trim_start_matches('#');
        let l = if heading.len() < l.len() && heading.starts_with(' ') { heading.trim_start() } else { l };
        let l = l.strip_prefix("- ").or_else(|| l.strip_prefix("* ")).or_else(|| l.strip_prefix("> ")).unwrap_or(l);
        let l = l.replace("**", "");
        if !l.trim().is_empty() {
            return l.trim().to_string();
        }
    }
    String::new()
}

/// Replaces each `<tag …>…</tag …>` block in `s` with `rep`.
fn drop_blocks(s: &str, tag: &str, rep: &str) -> String {
    let (open, close) = (format!("<{tag}"), format!("</{tag}"));
    let mut out = String::new();
    let mut rest = s;
    while let Some(a) = rest.find(&open) {
        let Some(b) = rest[a..].find(&close).map(|b| a + b) else { break };
        let Some(end) = rest[b..].find('>').map(|e| b + e + 1) else { break };
        out.push_str(&rest[..a]);
        out.push_str(rep);
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

/// A message as the person wrote it: pasted text as [paste], what Claude Code adds around it dropped (as cc-week does)
fn clean(text: &str) -> String {
    let mut t = drop_blocks(text, "pasted_content", " [paste] ");
    for tag in ["system-reminder", "command-message", "local-command-stdout", "local-command-caveat"] {
        t = drop_blocks(&t, tag, " ");
    }
    squash(&t)
}

/// What the person typed on a transcript line
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Typed {
    /// Ask (slash commands included) or Bang
    pub kind: Kind,
    pub text: String,
    /// a slash command: /compact, /model opus …
    pub command: bool,
}

/// Claude Code's mark that the person stopped the turn (Esc), in text with its <system-reminder> blocks dropped
fn is_interrupt(text: &str) -> bool {
    text.trim_start().starts_with("[Request interrupted")
}

/// The one rule for what a line holds that the person typed: a request, a `! command`, or nothing.
fn user_row(e: &Value) -> Option<Typed> {
    let flag = |k: &str| e.get(k).and_then(Value::as_bool) == Some(true);
    if e.get("type").and_then(Value::as_str) != Some("user") || flag("isSidechain") || flag("isMeta") || flag("isCompactSummary") {
        return None;
    }
    if !matches!(e.pointer("/origin/kind").and_then(Value::as_str), None | Some("human")) {
        return None;
    }
    let content = e.pointer("/message/content")?;
    if let Value::Array(parts) = content {
        if parts.iter().any(|p| p.get("type").and_then(Value::as_str) == Some("tool_result")) {
            return None;
        }
    }
    // Claude Code may put a <system-reminder> part before what was typed
    let text = drop_blocks(&text_of(content), "system-reminder", "");
    let t = text.trim();
    if is_interrupt(t) {
        return None;
    }
    let typed = |kind, text, command| Some(Typed { kind, text, command });
    // the tags open the message; a prompt that only mentions them stays a prompt
    if let Some(cmd) = t.starts_with("<bash-input>").then(|| between(t, "<bash-input>", "</bash-input>")).flatten() {
        return typed(Kind::Bang, squash(cmd), false);
    }
    if let Some(name) = t.starts_with("<command-").then(|| between(t, "<command-name>", "</command-name>")).flatten() {
        let args = between(t, "<command-args>", "</command-args>").unwrap_or("");
        return typed(Kind::Ask, squash(&format!("{name} {args}")), true);
    }
    let t = clean(t);
    const NOT_WORDS: [&str; 6] = ["<task-notification", "<local-command", "<bash-", "<command-", "Caveat:", "This session is being continued"];
    if t.is_empty() || NOT_WORDS.iter().any(|p| t.starts_with(p)) {
        return None;
    }
    typed(Kind::Ask, t, false)
}

/// What the person typed on this transcript line, if anything. The session list counts and names requests with
/// it, so its numbers match the Log window's.
pub fn typed(line: &[u8]) -> Option<Typed> {
    // tool results are most of the bytes: skipped before parsing
    let has = |p: &[u8]| memchr::memmem::find(line, p).is_some();
    if !has(b"\"type\":\"user\"") || has(b"\"role\":\"user\",\"content\":[{\"tool_use_id\"") {
        return None;
    }
    user_row(&serde_json::from_slice::<Value>(line).ok()?)
}

/// A transcript read so far. `update` reads what was appended since the last call, so a log window can follow a
/// running session without reading the whole file again.
#[derive(Default, Clone)]
pub struct Log {
    pub rows: Vec<Row>,
    n: u32,
    /// the row the next reply belongs to: the last Ask or Bang (a MidTurn message joins the running turn)
    owner: Option<usize>,
    /// bytes read: up to the end of the last whole line
    offset: u64,
    /// times the file turned out shorter than what was read (another file, read again from the start)
    pub resets: u32,
}

impl Log {
    /// How many requests the person typed
    pub fn requests(&self) -> u32 {
        self.n
    }

    /// The row Claude's replies currently go to: the request (or `! command`) being worked on, or the last one.
    pub fn current(&self) -> Option<usize> {
        self.owner
    }

    /// Reads the lines appended to the transcript since the last call (all of them the first time); a line still
    /// being written waits for the next call. Ok(false): nothing new. A file shorter than what was read is another
    /// file: it is read again from the start (`resets` counts up, the rows' indexes change).
    pub fn update(&mut self, _: &crate::Blocking, path: &Path) -> std::io::Result<bool> {
        let mut f = std::fs::File::open(path)?;
        let len = f.metadata()?.len();
        if len < self.offset {
            *self = Log { resets: self.resets + 1, ..Log::default() };
        }
        if len == self.offset {
            return Ok(false);
        }
        let start = self.offset;
        f.seek(SeekFrom::Start(self.offset))?;
        let mut r = BufReader::with_capacity(1 << 20, f);
        let mut line = Vec::new();
        loop {
            line.clear();
            let k = r.read_until(b'\n', &mut line)?;
            // a last line without its newline is still being written, unless it is whole JSON already
            if k == 0 || (line.last() != Some(&b'\n') && serde_json::from_slice::<serde::de::IgnoredAny>(&line).is_err()) {
                break;
            }
            self.offset += k as u64;
            self.line(&line);
        }
        Ok(self.offset > start)
    }

    fn line(&mut self, line: &[u8]) {
        // cheap filters before parsing: three kinds of line matter, and tool results (most of the bytes) don't
        let has = |p: &[u8]| memchr::memmem::find(line, p).is_some();
        if !(has(b"\"type\":\"assistant\"") || has(b"\"queued_command\"") || has(b"\"type\":\"user\"")) {
            return;
        }
        if has(b"\"role\":\"user\",\"content\":[{\"tool_use_id\"") && !has(b"[Request interrupted") {
            return;
        }
        let Ok(e) = serde_json::from_slice::<Value>(line) else { return };
        if e.get("isSidechain").and_then(Value::as_bool) == Some(true) {
            return;
        }
        let ts = e.get("timestamp").and_then(Value::as_str).unwrap_or("").to_string();
        let row = |kind, n, ts, text| Row { kind, n, ts, text, reply: None, reply_full: None, interrupted: false };
        match e.get("type").and_then(Value::as_str) {
            Some("assistant") => {
                if e.pointer("/message/model").and_then(Value::as_str) == Some("<synthetic>") {
                    return;
                }
                let text = e.pointer("/message/content").map(text_of).unwrap_or_default();
                let line = first_line(&text);
                if line.is_empty() && self.owner.is_some() {
                    return;
                }
                let i = match self.owner {
                    Some(i) => i,
                    None => {
                        // replies before any request: a resumed or headless transcript (not counted as a request)
                        self.rows.push(row(Kind::Ask, 0, ts, "(no request in this file: resumed)".into()));
                        self.rows.len() - 1
                    }
                };
                self.owner = Some(i);
                // a message that is only a code block or a table leaves the row on the one before
                if !line.is_empty() {
                    self.rows[i].reply = Some(line);
                    self.rows[i].reply_full = Some(text.trim().to_string());
                }
            }
            Some("attachment") => {
                let a = &e["attachment"];
                if a.get("type").and_then(Value::as_str) == Some("queued_command")
                    && a.get("commandMode").and_then(Value::as_str) == Some("prompt")
                    && matches!(a.pointer("/origin/kind").and_then(Value::as_str), None | Some("human"))
                {
                    let text = clean(&text_of(&a["prompt"]));
                    if !text.is_empty() && self.owner.is_some() {
                        self.rows.push(row(Kind::MidTurn, 0, ts, text));
                    }
                }
            }
            Some("user") => {
                let raw = e.pointer("/message/content").map(text_of).unwrap_or_default();
                if is_interrupt(&drop_blocks(&raw, "system-reminder", "")) {
                    if let Some(i) = self.owner {
                        self.rows[i].interrupted = true;
                    }
                    return;
                }
                if let Some(Typed { kind: k, text, .. }) = user_row(&e) {
                    if k == Kind::Ask {
                        self.n += 1;
                    }
                    self.rows.push(row(k, if k == Kind::Ask { self.n } else { 0 }, ts, text));
                    self.owner = Some(self.rows.len() - 1);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(lines: &[&str]) -> Vec<Row> {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let k = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("cs-log-test-{}-{k}", std::process::id()));
        std::fs::write(&path, lines.join("\n") + "\n").unwrap();
        let mut log = Log::default();
        log.update(&crate::Blocking::no_window(), &path).unwrap();
        let _ = std::fs::remove_file(&path);
        log.rows
    }

    const ASK: &str = r#"{"type":"user","timestamp":"2026-12-09T11:00:00Z","message":{"role":"user","content":"làm 3 cái đó đi"}}"#;
    const SAY1: &str = r#"{"type":"assistant","timestamp":"2026-12-09T11:01:00Z","message":{"model":"claude-opus-5-5","content":[{"type":"text","text":"Đang làm."}]}}"#;
    const SAY2: &str = r#"{"type":"assistant","timestamp":"2026-12-09T11:02:00Z","message":{"model":"claude-opus-5-5","content":[{"type":"text","text":"\n**Xong cả 3 việc.**\n\n| a | b |"}]}}"#;
    const TOOL: &str = r#"{"type":"user","timestamp":"2026-12-09T11:01:30Z","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"x","content":"ok"}]}}"#;
    const MID: &str = r#"{"type":"attachment","timestamp":"2026-12-09T11:01:40Z","attachment":{"type":"queued_command","commandMode":"prompt","origin":{"kind":"human"},"prompt":"à còn 1 việc"}}"#;
    const NOTIF: &str = r#"{"type":"attachment","timestamp":"2026-12-09T11:01:50Z","attachment":{"type":"queued_command","commandMode":"task-notification","origin":{"kind":"task-notification"},"prompt":"<task-notification>done</task-notification>"}}"#;
    const BANG: &str = r#"{"type":"user","timestamp":"2026-12-09T11:03:00Z","message":{"role":"user","content":"<bash-input>cc--log</bash-input>"}}"#;
    const BANG_OUT: &str = r#"{"type":"user","timestamp":"2026-12-09T11:03:01Z","message":{"role":"user","content":"<bash-stdout></bash-stdout><bash-stderr>not found</bash-stderr>"}}"#;
    const SAY3: &str = r#"{"type":"assistant","timestamp":"2026-12-09T11:03:10Z","message":{"model":"claude-opus-5-5","content":[{"type":"text","text":"Gõ thừa một dấu gạch."}]}}"#;

    #[test]
    fn a_turn_with_a_mid_turn_message_a_notification_and_a_bang() {
        let rows = run(&[ASK, SAY1, TOOL, MID, NOTIF, SAY2, BANG, BANG_OUT, SAY3]);
        let shape: Vec<(Kind, u32, &str, Option<&str>)> = rows.iter().map(|r| (r.kind, r.n, r.text.as_str(), r.reply.as_deref())).collect();
        assert_eq!(
            shape,
            vec![
                (Kind::Ask, 1, "làm 3 cái đó đi", Some("Xong cả 3 việc.")),
                (Kind::MidTurn, 0, "à còn 1 việc", None),
                (Kind::Bang, 0, "cc--log", Some("Gõ thừa một dấu gạch.")),
            ]
        );
    }

    #[test]
    fn interrupts_slash_commands_summaries_and_mentions() {
        let int = r#"{"type":"user","timestamp":"t","message":{"role":"user","content":[{"type":"text","text":"[Request interrupted by user]"}]}}"#;
        let slash = r#"{"type":"user","timestamp":"t","message":{"role":"user","content":"<command-name>/compact</command-name>\n<command-args></command-args>"}}"#;
        let summary = r#"{"type":"user","timestamp":"t","isCompactSummary":true,"message":{"role":"user","content":"This session is being continued from a previous conversation"}}"#;
        let mention = r#"{"type":"user","timestamp":"t","message":{"role":"user","content":"why is <bash-input>ls</bash-input> shown"}}"#;
        let paste = r#"{"type":"user","timestamp":"t","message":{"role":"user","content":"<pasted_content>\nlong log\n</pasted_content id=\"0420\">\nxem lỗi này"}}"#;
        let reminder = r#"{"type":"user","timestamp":"t","message":{"role":"user","content":[{"type":"text","text":"<system-reminder>\nrules\n</system-reminder>"},{"type":"text","text":"fix the build"}]}}"#;
        let reminder_bang = r#"{"type":"user","timestamp":"t","message":{"role":"user","content":[{"type":"text","text":"<system-reminder>x</system-reminder>"},{"type":"text","text":"<bash-input>cargo test</bash-input>"}]}}"#;
        let rows = run(&[ASK, int, slash, summary, mention, paste, reminder, reminder_bang]);
        assert_eq!(rows.len(), 6);
        assert_eq!((rows[5].kind, rows[5].text.as_str()), (Kind::Bang, "cargo test"));
        assert_eq!(rows[3].text, "[paste] xem lỗi này");
        assert_eq!((rows[4].n, rows[4].text.as_str()), (5, "fix the build"));
        assert!(rows[0].interrupted);
        assert_eq!((rows[1].n, rows[1].text.as_str()), (2, "/compact"));
        assert_eq!((rows[2].kind, rows[2].text.as_str()), (Kind::Ask, "why is <bash-input>ls</bash-input> shown"));
    }

    #[test]
    fn follows_a_growing_file() {
        let path = std::env::temp_dir().join(format!("cs-log-grow-{}", std::process::id()));
        std::fs::write(&path, format!("{ASK}\n{}", &SAY1[..30])).unwrap(); // the reply is half written
        let mut log = Log::default();
        assert!(log.update(&crate::Blocking::no_window(), &path).unwrap());
        assert_eq!((log.rows.len(), log.rows[0].reply.as_deref()), (1, None));
        std::fs::write(&path, format!("{ASK}\n{SAY1}\n{BANG}")).unwrap(); // whole, though its newline isn't there yet
        assert!(log.update(&crate::Blocking::no_window(), &path).unwrap());
        assert_eq!(log.rows[0].reply.as_deref(), Some("Đang làm."));
        assert_eq!((log.rows.len(), log.current()), (2, Some(1)));
        assert!(!log.update(&crate::Blocking::no_window(), &path).unwrap());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn first_line_skips_tables_and_marks() {
        assert_eq!(first_line("\n| a | b |\n|---|---|\n## **Kết luận:** không cài\n"), "Kết luận: không cài");
        assert_eq!(first_line("```bash\ncargo build\n```\n#123 merged"), "#123 merged");
        assert_eq!(first_line("```npm ci``` fixed it\nDone."), "```npm ci``` fixed it");
    }
}

