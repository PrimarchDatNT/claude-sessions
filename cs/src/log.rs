//! A session's log, read from its transcript: each request the person typed with the first line of Claude's last
//! reply to it, the messages they typed while a turn ran, and the `! commands` they ran. No model is called.
//!
//! Same reading as agent-tools' `cc-log`: background-task notifications, compaction summaries, meta and
//! subagent lines are not the person's words; a reply after a `! command` belongs to that command.
use serde_json::Value;
use std::io::{BufRead, BufReader};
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
    /// the request's number, counted over requests only (0 on MidTurn and Bang rows)
    pub n: u32,
    pub ts: String,
    pub text: String,
    /// the first line of Claude's last reply to this row (None: no reply yet, or none)
    pub reply: Option<String>,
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
    for line in text.lines() {
        let l = line.trim();
        if l.is_empty() || l.starts_with('|') || l.starts_with("```") || l.chars().all(|c| "-|: ".contains(c)) {
            continue;
        }
        let l = l.trim_start_matches('#').trim_start();
        let l = l.strip_prefix("- ").or_else(|| l.strip_prefix("* ")).or_else(|| l.strip_prefix("> ")).unwrap_or(l);
        let l = l.replace("**", "");
        if !l.trim().is_empty() {
            return l.trim().to_string();
        }
    }
    String::new()
}

/// What a user line holds: a request, a `! command`, or nothing that is the person's words.
fn user_row(e: &Value) -> Option<(Kind, String)> {
    if e.get("isMeta").and_then(Value::as_bool) == Some(true) || e.get("isCompactSummary").and_then(Value::as_bool) == Some(true) {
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
    let text = text_of(content);
    let t = text.trim();
    // the tags open the message; a prompt that only mentions them stays a prompt
    if let Some(cmd) = t.starts_with("<bash-input>").then(|| between(t, "<bash-input>", "</bash-input>")).flatten() {
        return Some((Kind::Bang, squash(cmd)));
    }
    if let Some(name) = t.starts_with("<command-").then(|| between(t, "<command-name>", "</command-name>")).flatten() {
        // a slash command: /compact, /model …, with its arguments
        let args = between(t, "<command-args>", "</command-args>").unwrap_or("");
        return Some((Kind::Ask, squash(&format!("{name} {args}"))));
    }
    const NOT_WORDS: [&str; 7] =
        ["<task-notification", "<local-command", "<bash-", "<command-", "Caveat:", "<system-reminder>", "This session is being continued"];
    if t.is_empty() || NOT_WORDS.iter().any(|p| t.starts_with(p)) {
        return None;
    }
    Some((Kind::Ask, squash(t)))
}

/// Reads the transcript at `path` into rows, oldest first.
pub fn read(path: &Path) -> std::io::Result<Vec<Row>> {
    let f = std::fs::File::open(path)?;
    let mut rows: Vec<Row> = Vec::new();
    let mut n = 0;
    // the row the next reply belongs to: the last Ask or Bang (a MidTurn message joins the running turn)
    let mut owner: Option<usize> = None;
    for line in BufReader::with_capacity(1 << 20, f).split(b'\n') {
        let line = line?;
        // cheap filters before parsing: three kinds of line matter, and tool results (most of the bytes) don't
        let has = |p: &[u8]| memchr::memmem::find(&line, p).is_some();
        if !(has(b"\"type\":\"assistant\"") || has(b"\"queued_command\"") || has(b"\"type\":\"user\"")) {
            continue;
        }
        if has(b"\"role\":\"user\",\"content\":[{\"tool_use_id\"") && !has(b"[Request interrupted") {
            continue;
        }
        let Ok(e) = serde_json::from_slice::<Value>(&line) else { continue };
        if e.get("isSidechain").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let ts = e.get("timestamp").and_then(Value::as_str).unwrap_or("").to_string();
        match e.get("type").and_then(Value::as_str) {
            Some("assistant") => {
                if e.pointer("/message/model").and_then(Value::as_str) == Some("<synthetic>") {
                    continue;
                }
                let text = e.pointer("/message/content").map(text_of).unwrap_or_default();
                if text.trim().is_empty() {
                    continue;
                }
                if owner.is_none() {
                    // replies before any request: a resumed or headless transcript
                    n += 1;
                    rows.push(Row { kind: Kind::Ask, n, ts: ts.clone(), text: "(no request in this file: resumed)".into(), reply: None, interrupted: false });
                    owner = Some(rows.len() - 1);
                }
                let line = first_line(&text);
                if let (Some(i), false) = (owner, line.is_empty()) {
                    rows[i].reply = Some(line);
                }
            }
            Some("attachment") => {
                let a = &e["attachment"];
                if a.get("type").and_then(Value::as_str) == Some("queued_command")
                    && a.get("commandMode").and_then(Value::as_str) == Some("prompt")
                    && matches!(a.pointer("/origin/kind").and_then(Value::as_str), None | Some("human"))
                {
                    let text = squash(&text_of(&a["prompt"]));
                    if !text.is_empty() && owner.is_some() {
                        rows.push(Row { kind: Kind::MidTurn, n: 0, ts, text, reply: None, interrupted: false });
                    }
                }
            }
            Some("user") => {
                let raw = e.pointer("/message/content").map(text_of).unwrap_or_default();
                if raw.trim_start().starts_with("[Request interrupted") {
                    if let Some(i) = owner {
                        rows[i].interrupted = true;
                    }
                    continue;
                }
                if let Some((k, text)) = user_row(&e) {
                    if k == Kind::Ask {
                        n += 1;
                    }
                    rows.push(Row { kind: k, n: if k == Kind::Ask { n } else { 0 }, ts, text, reply: None, interrupted: false });
                    owner = Some(rows.len() - 1);
                }
            }
            _ => {}
        }
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(lines: &[&str]) -> Vec<Row> {
        let dir = std::env::temp_dir().join(format!("cs-log-test-{}-{}", std::process::id(), lines.len()));
        std::fs::write(&dir, lines.join("\n")).unwrap();
        let rows = read(&dir).unwrap();
        let _ = std::fs::remove_file(&dir);
        rows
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
        let rows = run(&[ASK, int, slash, summary, mention]);
        assert_eq!(rows.len(), 3);
        assert!(rows[0].interrupted);
        assert_eq!((rows[1].n, rows[1].text.as_str()), (2, "/compact"));
        assert_eq!((rows[2].kind, rows[2].text.as_str()), (Kind::Ask, "why is <bash-input>ls</bash-input> shown"));
    }

    #[test]
    fn first_line_skips_tables_and_marks() {
        assert_eq!(first_line("\n| a | b |\n|---|---|\n## **Kết luận:** không cài\n"), "Kết luận: không cài");
    }
}

