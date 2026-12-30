//! A session's sub tasks: the work Claude starts beside its turn (subagents, background shells, monitors, workflows),
//! the list Claude Code's own /tasks shows, read from the session's transcript. And what one of them did: an agent's
//! steps from its own transcript (`<session>/subagents/agent-<id>.jsonl`), a shell's or a monitor's output from the
//! file Claude Code writes it to. No model is called.
//!
//! A task begins at its tool call (Agent, Bash with run_in_background, Monitor, Workflow) or, for a Bash call that ran
//! past its timeout and was moved to the background, at that call's result; so does a skill that runs as an agent of its
//! own (/code-review). It ends at its <task-notification>, at a
//! foreground agent's result, or at Claude's TaskStop. SendMessage to an agent that finished starts it again.
use serde_json::Value;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use memchr::memmem;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Agent,
    Shell,
    Monitor,
    Workflow,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Agent => "agent",
            Kind::Shell => "shell",
            Kind::Monitor => "monitor",
            Kind::Workflow => "workflow",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Running,
    Done,
    Failed,
    /// stopped by Claude (TaskStop), or killed
    Stopped,
    /// it was running when the claude that started it went away (exited, restarted): nothing will finish it
    Lost,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Status::Running => "running",
            Status::Done => "done",
            Status::Failed => "failed",
            Status::Stopped => "stopped",
            Status::Lost => "ended with its claude",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Task {
    pub kind: Kind,
    /// Claude Code's id for it: the agent's id, the shell's or the monitor's task id (empty until its call returns)
    pub id: String,
    /// the tool call that started it
    pub tool_use: String,
    /// its description, else its command
    pub title: String,
    /// a shell's or a monitor's command, an agent's type, a workflow's name
    pub detail: String,
    pub model: Option<String>,
    /// an agent's size: its last call's context and answer, which is the count Claude Code gives for it
    pub tokens: Option<u64>,
    /// the request it was started in (1 = the session's first, as the log counts them; 0 = before any)
    pub request: u32,
    pub started: String,
    pub ended: Option<String>,
    pub status: Status,
    /// its notification's summary: `Background command "x" completed (exit code 0)`
    pub summary: Option<String>,
    /// what an agent answered (its notification's result, a foreground agent's tool result); a monitor's last event
    pub result: Option<String>,
    /// the file Claude Code writes its output to
    pub output: Option<String>,
    /// the agent that started it (a nested agent, listed under that one)
    pub parent: Option<String>,
}

/// Rough milliseconds since the epoch of an RFC 3339 time (0 when it doesn't parse).
pub fn ms(ts: &str) -> u64 {
    ts.parse::<jiff::Timestamp>().map_or(0, |t| t.as_millisecond().max(0) as u64)
}

/// A session's tasks as the tree and the inspector show them: what the reader found, without its reading state.
#[derive(Default, Clone, Debug)]
pub struct List {
    /// in the order they started, a nested agent right after the one that started it
    pub tasks: Vec<Task>,
    /// the requests the person typed so far
    pub requests: u32,
}

impl List {
    /// A task's status as it stands. One still running when its claude went away is Lost: `claude` is when the claude
    /// running the session started (ms; None: no claude runs it now). A nested agent goes with the one that started it.
    pub fn now(&self, i: usize, claude: Option<u64>) -> Status {
        self.now_depth(i, claude, 0)
    }

    fn now_depth(&self, i: usize, claude: Option<u64>, depth: u32) -> Status {
        let t = &self.tasks[i];
        if t.status != Status::Running {
            return t.status;
        }
        if let Some(p) = t.parent.as_deref().and_then(|p| self.tasks.iter().position(|x| x.id == p)) && depth < 8 && self.now_depth(p, claude, depth + 1) != Status::Running {
            return Status::Lost;
        }
        match claude {
            None => Status::Lost,
            // a task begun before this claude started was the claude before's, which took it along
            Some(since) => {
                if ms(&t.started) + 5_000 < since {
                    Status::Lost
                } else {
                    Status::Running
                }
            }
        }
    }

    /// What the tree lists under a session: the tasks running now and those of its latest request, in the order of
    /// `arrange`; and how many earlier ones that leaves out.
    pub fn shown(&self, claude: Option<u64>) -> (Vec<usize>, usize) {
        let mut shown: Vec<usize> = (0..self.tasks.len())
            .filter(|&i| self.tasks[i].request == self.requests || self.now(i, claude) == Status::Running)
            .collect();
        let earlier = self.tasks.len() - shown.len();
        self.arrange(&mut shown, claude);
        (shown, earlier)
    }

    /// Puts the tasks `idx` names in the order the tree lists them: newest first (by when it started); two that
    /// began at once keep their transcript order. A nested agent stays right under the listed agent that started
    /// it, ordered the same way among the others that agent started.
    pub fn arrange(&self, idx: &mut Vec<usize>, _claude: Option<u64>) {
        use std::cmp::Reverse;
        let set = std::mem::take(idx);
        let n = set.len();
        let parent: Vec<Option<usize>> = (0..n)
            .map(|j| {
                let p = self.tasks[set[j]].parent.as_deref().filter(|p| !p.is_empty())?;
                (0..n).find(|&q| q != j && self.tasks[set[q]].id == p)
            })
            .collect();
        // newest start first; the later in the list when two began at once
        let keys: Vec<(Reverse<u64>, Reverse<usize>)> =
            set.iter().map(|&k| (Reverse(ms(&self.tasks[k].started)), Reverse(k))).collect();
        let sorted = |mut v: Vec<usize>| {
            v.sort_by_key(|&j| keys[j]);
            v
        };
        let mut kids: Vec<Vec<usize>> = vec![vec![]; n];
        for (j, &p) in parent.iter().enumerate() {
            if let Some(p) = p {
                kids[p].push(j);
            }
        }
        let kids: Vec<Vec<usize>> = kids.into_iter().map(sorted).collect();
        fn visit(j: usize, kids: &[Vec<usize>], seen: &mut [bool], set: &[usize], out: &mut Vec<usize>) {
            if std::mem::replace(&mut seen[j], true) {
                return;
            }
            out.push(set[j]);
            for &c in &kids[j] {
                visit(c, kids, seen, set, out);
            }
        }
        let mut seen = vec![false; n];
        for r in sorted((0..n).filter(|&j| parent[j].is_none()).collect()) {
            visit(r, &kids, &mut seen, &set, idx);
        }
        // a cycle of parents (never seen, but kept rather than lost)
        idx.extend((0..n).filter(|&j| !seen[j]).map(|j| set[j]));
    }

    pub fn find(&self, tool_use: &str) -> Option<usize> {
        self.tasks.iter().position(|t| t.tool_use == tool_use)
    }

    /// How deep a task is nested (0: started by the session's own claude)
    pub fn depth(&self, i: usize) -> usize {
        let mut d = 0;
        let mut cur = i;
        while let Some(p) = self.tasks[cur].parent.as_deref().and_then(|p| self.tasks.iter().position(|x| x.id == p)) {
            d += 1;
            cur = p;
            if d >= 8 {
                break;
            }
        }
        d
    }
}

/// A tool call whose result may start, stop or restart a task
#[derive(Clone)]
struct Call {
    tool: String,
    ts: String,
    request: u32,
    title: String,
    detail: String,
    /// TaskStop's task, SendMessage's agent
    target: String,
}

/// A session's tasks, read so far from its transcript. `update` reads what was appended since the last call.
#[derive(Default, Clone)]
pub struct Tasks {
    pub list: List,
    by_tool: HashMap<String, usize>,
    by_id: HashMap<String, usize>,
    pending: HashMap<String, Call>,
    offset: u64,
    /// times the file turned out shorter than what was read (another file, read again from the start)
    pub resets: u32,
    /// the agents' files read, with their size and mtime: only those that change are read again
    files: HashMap<PathBuf, (u64, u64)>,
    /// the folders it worked in, from the same lines
    pub worked: crate::worked::Worked,
}

/// A line of Claude Code's own records ({"type":"api-request-blob"…, copies of the conversation among them), not a
/// message: those lead with their type, messages with their parentUuid (a message that leads with its type is one too)
fn record(line: &[u8]) -> bool {
    line.starts_with(b"{\"type\":\"") && ![&b"user"[..], b"assistant", b"attachment"].iter().any(|t| line[9..].starts_with(t) && line.get(9 + t.len()) == Some(&b'"'))
}

/// The tools a task starts, stops or restarts with, as they appear in an assistant line
const TOOLS: [&[u8]; 8] =
    [b"\"name\":\"Agent\"", b"\"name\":\"Skill\"", b"\"name\":\"Task\"", b"\"name\":\"Bash\"", b"\"name\":\"Monitor\"", b"\"name\":\"Workflow\"", b"\"name\":\"TaskStop\"", b"\"name\":\"SendMessage\""];

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).map(str::trim).unwrap_or("")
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

/// The text of `<tag>…</tag>` in a notification; the result runs to its last closing tag (it may quote others)
fn tag<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let open = format!("<{name}>");
    let close = format!("</{name}>");
    let a = text.find(&open)? + open.len();
    let b = if name == "result" || name == "event" { text.rfind(&close)? } else { a + text[a..].find(&close)? };
    (b >= a).then(|| text[a..b].trim())
}

/// A notification's text with its XML escapes undone (`&gt;` → `>`)
fn unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&#39;", "'").replace("&amp;", "&")
}

/// A workflow's name from its script's `export const meta = { name: '…', description: '…' }`
fn meta_field(script: &str, key: &str) -> Option<String> {
    let meta = &script[script.find("meta")?..];
    let rest = &meta[meta.find(&format!("{key}:"))? + key.len() + 1..];
    let rest = rest.trim_start();
    let q = rest.chars().next().filter(|c| "'\"`".contains(*c))?;
    let body = &rest[1..];
    Some(body[..body.find(q)?].to_string())
}

/// The part of a string in quotes: `Agent "Review the diff" finished` → Review the diff
fn quoted(s: &str) -> Option<&str> {
    let a = s.find('"')? + 1;
    let b = a + s[a..].find('"')?;
    Some(&s[a..b])
}

impl Tasks {
    /// Reads the lines appended to the transcript since the last call (all of them the first time). Ok(false): nothing
    /// new. A file shorter than what was read is another file: it is read again from the start.
    pub fn update(&mut self, _: &crate::Blocking, path: &Path) -> std::io::Result<bool> {
        let mut f = std::fs::File::open(path)?;
        let len = f.metadata()?.len();
        if len < self.offset {
            *self = Tasks { resets: self.resets + 1, ..Tasks::default() };
        }
        if len == self.offset {
            return Ok(false);
        }
        let before = self.list.tasks.len();
        let start = self.offset;
        f.seek(SeekFrom::Start(self.offset))?;
        let mut r = BufReader::with_capacity(1 << 20, f);
        let mut line = Vec::new();
        let mut changed = false;
        loop {
            line.clear();
            let k = r.read_until(b'\n', &mut line)?;
            // a last line without its newline is still being written, unless it is whole JSON already
            if k == 0 || (line.last() != Some(&b'\n') && serde_json::from_slice::<serde::de::IgnoredAny>(&line).is_err()) {
                break;
            }
            self.offset += k as u64;
            changed |= self.line(&line);
            if !record(&line) {
                changed |= self.worked.line(&line);
            }
        }
        if self.list.tasks.len() != before {
            self.order();
        }
        Ok(changed || (self.offset > start && self.list.tasks.len() != before))
    }

    /// One transcript line; true when it changed a task or the request count.
    fn line(&mut self, line: &[u8]) -> bool {
        let has = |p: &[u8]| memmem::find(line, p).is_some();
        // Claude Code's own records: of those, only a notification queued for Claude counts
        if record(line) {
            if line.starts_with(b"{\"type\":\"queue-operation\"") && has(b"<task-notification>") && let Ok(e) = serde_json::from_slice::<Value>(line) && s(&e, "operation") == "enqueue" {
                let ts = s(&e, "timestamp").to_string();
                return self.notification(&text_of(&e["content"]), &ts, false);
            }
            return false;
        }
        // a tool's result: only those of calls that may start or end a task are read
        if has(b"\"type\":\"tool_result\"") {
            let ids: Vec<String> = memmem::find_iter(line, b"\"tool_use_id\":\"")
                .filter_map(|i| crate::json_string_at(&line[i..], b"\"tool_use_id\":"))
                .filter(|id| self.pending.contains_key(id))
                .collect();
            if ids.is_empty() {
                return false;
            }
            // a Bash call's result matters only when the call went to the background
            let all_plain_bash = ids.iter().all(|id| self.pending[id].tool == "Bash" && !self.by_tool.contains_key(id)) && !has(b"\"backgroundTaskId\":\"");
            if all_plain_bash {
                for id in ids {
                    self.pending.remove(&id);
                }
                return false;
            }
            let Ok(e) = serde_json::from_slice::<Value>(line) else { return false };
            if e.get("isSidechain").and_then(Value::as_bool) == Some(true) {
                return false;
            }
            let ts = s(&e, "timestamp").to_string();
            let mut changed = false;
            if let Some(Value::Array(parts)) = e.pointer("/message/content") {
                for p in parts.iter().filter(|p| s(p, "type") == "tool_result") {
                    if let Some(call) = self.pending.remove(s(p, "tool_use_id")) {
                        changed |= self.result(s(p, "tool_use_id"), call, &e, p, &ts);
                    }
                }
            }
            return changed;
        }
        if has(b"\"type\":\"assistant\"") && has(b"\"type\":\"tool_use\"") && TOOLS.iter().any(|t| has(t)) {
            let Ok(e) = serde_json::from_slice::<Value>(line) else { return false };
            if s(&e, "type") != "assistant" || e.get("isSidechain").and_then(Value::as_bool) == Some(true) {
                return false;
            }
            let ts = s(&e, "timestamp").to_string();
            let mut changed = false;
            if let Some(Value::Array(parts)) = e.pointer("/message/content") {
                for p in parts.iter().filter(|p| s(p, "type") == "tool_use") {
                    changed |= self.call(s(p, "id"), s(p, "name"), &p["input"], &ts);
                }
            }
            return changed;
        }
        // a notification handed to Claude: in its turn (an attachment) or as a turn of its own (a user message)
        if (has(b"\"type\":\"queued_command\"") && has(b"\"prompt\":\"<task-notification>")) || has(b"\"content\":\"<task-notification>") {
            let Ok(e) = serde_json::from_slice::<Value>(line) else { return false };
            if e.get("isSidechain").and_then(Value::as_bool) == Some(true) {
                return false;
            }
            let ts = s(&e, "timestamp").to_string();
            let text = match s(&e, "type") {
                "attachment" => text_of(&e["attachment"]["prompt"]),
                "user" => e.pointer("/message/content").map(text_of).unwrap_or_default(),
                _ => return false,
            };
            return self.notification(&text, &ts, true);
        }
        // the one rule for what the person typed (crate::log): requests are counted as the log counts them
        if crate::log::typed(line).is_some_and(|t| t.kind == crate::log::Kind::Ask) {
            self.list.requests += 1;
            return true;
        }
        false
    }

    fn push(&mut self, t: Task) -> usize {
        let i = self.list.tasks.len();
        self.by_tool.insert(t.tool_use.clone(), i);
        if !t.id.is_empty() {
            self.by_id.insert(t.id.clone(), i);
        }
        self.list.tasks.push(t);
        i
    }

    fn new_task(&self, kind: Kind, tool_use: &str, title: String, detail: String, ts: &str, request: u32) -> Task {
        Task {
            kind,
            id: String::new(),
            tool_use: tool_use.to_string(),
            title,
            detail,
            model: None,
            tokens: None,
            request,
            started: ts.to_string(),
            ended: None,
            status: Status::Running,
            summary: None,
            result: None,
            output: None,
            parent: None,
        }
    }

    fn set_id(&mut self, i: usize, id: &str) {
        if !id.is_empty() && self.list.tasks[i].id != id {
            self.list.tasks[i].id = id.to_string();
            self.by_id.insert(id.to_string(), i);
        }
    }

    /// A tool call of the session's claude. True when it started a task.
    fn call(&mut self, id: &str, name: &str, input: &Value, ts: &str) -> bool {
        let first = |a: &str, b: &str| if !a.is_empty() { a.to_string() } else { b.to_string() };
        let request = self.list.requests;
        let (title, detail, target) = match name {
            "Agent" | "Task" => (first(s(input, "description"), "agent"), first(s(input, "subagent_type"), "agent"), String::new()),
            "Bash" | "Monitor" => (first(s(input, "description"), s(input, "command")), s(input, "command").to_string(), String::new()),
            "Workflow" => {
                let script = s(input, "script");
                let name = meta_field(script, "name").unwrap_or_else(|| first(s(input, "name"), "workflow"));
                (meta_field(script, "description").unwrap_or_else(|| name.clone()), name, String::new())
            }
            "Skill" => (crate::log::first_line(&format!("/{} {}", s(input, "skill"), s(input, "args"))), String::new(), String::new()),
            "TaskStop" => (String::new(), String::new(), first(s(input, "task_id"), s(input, "shell_id"))),
            "SendMessage" => (String::new(), String::new(), s(input, "to").to_string()),
            _ => return false,
        };
        let call = Call { tool: name.to_string(), ts: ts.to_string(), request, title: title.clone(), detail: detail.clone(), target };
        self.pending.insert(id.to_string(), call);
        let kind = match name {
            "Agent" | "Task" => Kind::Agent,
            "Bash" if input.get("run_in_background").and_then(Value::as_bool) == Some(true) => Kind::Shell,
            "Monitor" => Kind::Monitor,
            "Workflow" => Kind::Workflow,
            _ => return false,
        };
        let mut t = self.new_task(kind, id, title, detail, ts, request);
        if kind == Kind::Agent {
            t.model = Some(s(input, "model")).filter(|m| !m.is_empty()).map(String::from);
        }
        self.push(t);
        true
    }

    /// The result of a call that may start or end a task. True when it changed one.
    fn result(&mut self, tool_use: &str, call: Call, e: &Value, part: &Value, ts: &str) -> bool {
        let tur = &e["toolUseResult"];
        let error = part.get("is_error").and_then(Value::as_bool) == Some(true);
        let text = text_of(&part["content"]);
        let end = |t: &mut Task, status: Status| {
            t.status = status;
            t.ended = Some(ts.to_string());
        };
        match call.tool.as_str() {
            "Bash" => {
                let bg = s(tur, "backgroundTaskId");
                let i = match self.by_tool.get(tool_use) {
                    Some(&i) => i,
                    None if !bg.is_empty() => {
                        // ran past its timeout (or was sent to the background by hand): a task from its call on
                        let t = self.new_task(Kind::Shell, tool_use, call.title, call.detail, &call.ts, call.request);
                        self.push(t);
                        self.order();
                        self.by_tool[tool_use]
                    }
                    None => return false,
                };
                if bg.is_empty() {
                    end(&mut self.list.tasks[i], Status::Failed);
                    self.list.tasks[i].result = Some(text);
                    return true;
                }
                self.set_id(i, bg);
                let out = Some(s(tur, "backgroundOutputPath"))
                    .filter(|p| !p.is_empty())
                    .map(String::from)
                    .or_else(|| text.split("Output is being written to: ").nth(1).and_then(|r| r.split_whitespace().next()).map(|p| p.trim_end_matches('.').to_string()));
                self.list.tasks[i].output = out;
                true
            }
            // a skill that runs as an agent beside the turn; the others only add to Claude's context
            "Skill" if s(tur, "status") == "forked" && tur.get("background").and_then(Value::as_bool) == Some(true) => {
                let t = self.new_task(Kind::Agent, tool_use, call.title, call.detail, &call.ts, call.request);
                self.push(t);
                self.order();
                self.set_id(self.by_tool[tool_use], s(tur, "agentId"));
                true
            }
            "Agent" | "Task" => {
                let Some(&i) = self.by_tool.get(tool_use) else { return false };
                self.set_id(i, s(tur, "agentId"));
                let t = &mut self.list.tasks[i];
                if let Some(m) = Some(s(tur, "resolvedModel")).filter(|m| !m.is_empty()) {
                    t.model = Some(m.to_string());
                }
                if let Some(o) = Some(s(tur, "outputFile")).filter(|o| !o.is_empty()) {
                    t.output = Some(o.to_string());
                }
                match s(tur, "status") {
                    "async_launched" => {}
                    _ if error => {
                        end(t, Status::Failed);
                        t.result = Some(text);
                    }
                    // a foreground agent: its answer is the call's result
                    _ => {
                        end(t, Status::Done);
                        t.result = Some(text);
                    }
                }
                true
            }
            "Monitor" | "Workflow" => {
                let Some(&i) = self.by_tool.get(tool_use) else { return false };
                let id = ["taskId", "task_id", "workflowId", "runId", "id"].iter().map(|k| s(tur, k)).find(|v| !v.is_empty()).unwrap_or("");
                self.set_id(i, id);
                if error {
                    let t = &mut self.list.tasks[i];
                    end(t, Status::Failed);
                    t.result = Some(text);
                }
                true
            }
            "TaskStop" if !error => {
                let target = if call.target.is_empty() { s(tur, "task_id").to_string() } else { call.target };
                let Some(&i) = self.by_id.get(&target) else { return false };
                let t = &mut self.list.tasks[i];
                if t.status == Status::Running {
                    end(t, Status::Stopped);
                }
                true
            }
            "SendMessage" if !error => {
                let Some(&i) = self.by_id.get(&call.target) else { return false };
                let t = &mut self.list.tasks[i];
                if t.kind != Kind::Agent || t.status == Status::Running {
                    return false;
                }
                // it works on the message: running again until its next notification
                t.status = Status::Running;
                t.ended = None;
                true
            }
            _ => false,
        }
    }

    /// A <task-notification>: a task ended (or a monitor's event). Each comes two or three times (queued, then handed
    /// to Claude): the first sets the end, the others change nothing. One for a task whose start isn't in this file
    /// makes a task only once handed to Claude (`delivered`): the queue also gets, and drops unread, those of the
    /// shells a finished agent left behind.
    fn notification(&mut self, text: &str, ts: &str, delivered: bool) -> bool {
        let id = tag(text, "task-id").unwrap_or("");
        let tool = tag(text, "tool-use-id").unwrap_or("");
        let summary = tag(text, "summary").map(unescape);
        let i = match self.by_tool.get(tool).or_else(|| self.by_id.get(id)) {
            Some(&i) => i,
            None => {
                if id.is_empty() || !delivered {
                    return false;
                }
                // its start isn't in this file (another process wrote it): known from here on
                let sm = summary.as_deref().unwrap_or("");
                let kind = if sm.starts_with("Agent") {
                    Kind::Agent
                } else if sm.starts_with("Monitor") {
                    Kind::Monitor
                } else if sm.starts_with("Workflow") {
                    Kind::Workflow
                } else {
                    Kind::Shell
                };
                let title = quoted(sm).unwrap_or(id).to_string();
                let key = if tool.is_empty() { format!("task:{id}") } else { tool.to_string() };
                let mut t = self.new_task(kind, &key, title, String::new(), ts, self.list.requests);
                t.id = id.to_string();
                let i = self.push(t);
                self.order();
                self.by_id.get(id).copied().unwrap_or(i)
            }
        };
        self.set_id(i, id);
        let t = &mut self.list.tasks[i];
        if let Some(o) = tag(text, "output-file").filter(|o| !o.is_empty()) {
            t.output = Some(o.to_string());
        }
        let status = match tag(text, "status") {
            Some("completed") => Status::Done,
            Some("failed") => Status::Failed,
            Some("killed") | Some("stopped") => Status::Stopped,
            // a monitor's event: it runs on
            _ => {
                if let Some(ev) = tag(text, "event") {
                    t.result = Some(unescape(ev));
                }
                return true;
            }
        };
        if t.status == status && t.ended.is_some() {
            return false;
        }
        t.status = status;
        t.ended = Some(ts.to_string());
        if summary.is_some() {
            t.summary = summary;
        }
        if let Some(r) = tag(text, "result").or_else(|| tag(text, "event")) {
            t.result = Some(unescape(r));
        }
        true
    }

    /// Keeps a nested agent right after the one that started it; the indexes follow. Without nested agents (most
    /// sessions) the list is in order already: tasks are only ever added at its end.
    fn order(&mut self) {
        if self.list.tasks.iter().all(|t| t.parent.is_none()) {
            return;
        }
        let tasks = std::mem::take(&mut self.list.tasks);
        let n = tasks.len();
        let pos = |id: &str| tasks.iter().position(|t| !id.is_empty() && t.id == id);
        let parent: Vec<Option<usize>> = tasks.iter().map(|t| t.parent.as_deref().and_then(pos)).collect();
        let mut out = Vec::with_capacity(n);
        let mut seen = vec![false; n];
        fn visit(i: usize, parent: &[Option<usize>], seen: &mut Vec<bool>, out: &mut Vec<usize>) {
            if seen[i] {
                return;
            }
            seen[i] = true;
            out.push(i);
            for c in (0..parent.len()).filter(|&c| parent[c] == Some(i)) {
                visit(c, parent, seen, out);
            }
        }
        for i in (0..n).filter(|&i| parent[i].is_none()) {
            visit(i, &parent, &mut seen, &mut out);
        }
        // a cycle of parents (never seen, but kept rather than lost)
        out.extend((0..n).filter(|&i| !seen[i]));
        let mut slots: Vec<Option<Task>> = tasks.into_iter().map(Some).collect();
        self.list.tasks = out.into_iter().filter_map(|i| slots[i].take()).collect();
        self.by_tool = self.list.tasks.iter().enumerate().map(|(i, t)| (t.tool_use.clone(), i)).collect();
        self.by_id = self.list.tasks.iter().enumerate().filter(|(_, t)| !t.id.is_empty()).map(|(i, t)| (t.id.clone(), i)).collect();
    }

    /// What only the agents' own files tell: how many tokens each has used, from the end of its transcript, and the
    /// agents started by the session's agents: their calls are in the agents' own transcripts, Claude Code's meta file
    /// beside each names the one that started it. Reads only files new or changed since the last call. True when it
    /// changed the list.
    pub fn read_agents(&mut self, _: &crate::Blocking, session: &Path) -> bool {
        let dir = agents_dir(session);
        let Ok(rd) = std::fs::read_dir(&dir) else { return false };
        let mut changed = false;
        for e in rd.flatten() {
            let p = e.path();
            let Some(name) = p.file_name().and_then(|n| n.to_str()) else { continue };
            let Some(name) = name.strip_prefix("agent-") else { continue };
            let transcript = name.strip_suffix(".jsonl");
            let Some(id) = transcript.or_else(|| name.strip_suffix(".meta.json")) else { continue };
            let known = self.by_id.get(id).copied();
            if transcript.is_some() && known.is_none() {
                continue; // a nested one's meta file comes first
            }
            let Ok(md) = e.metadata() else { continue };
            let stamp = (md.len(), md.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_millis() as u64));
            if self.files.get(&p) == Some(&stamp) {
                continue;
            }
            self.files.insert(p.clone(), stamp);
            if let (Some(_), Some(i)) = (transcript, known) {
                let tokens = last_tokens(&p);
                changed |= tokens.is_some() && std::mem::replace(&mut self.list.tasks[i].tokens, tokens) != tokens;
                continue;
            }
            let Some(m) = std::fs::read(&p).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) else { continue };
            let (parent, call) = (s(&m, "parentAgentId"), s(&m, "toolUseId"));
            if parent.is_empty() {
                // one Claude waits for: the session's transcript names it only once it is done
                if known.is_none() && !call.is_empty() {
                    match self.by_tool.get(call) {
                        Some(&i) if agent_file(session, id).exists() => {
                            self.set_id(i, id);
                            changed = true;
                        }
                        // its call or its own transcript isn't written yet: looked at again the next time
                        _ => {
                            self.files.remove(&p);
                        }
                    }
                }
                continue;
            }
            let finished = m.get("finished").and_then(Value::as_bool) == Some(true);
            let i = match known {
                Some(i) => i,
                None => {
                    let request = self.by_id.get(parent).map_or(self.list.requests, |&pi| self.list.tasks[pi].request);
                    let started = first_ts(&dir.join(format!("agent-{id}.jsonl"))).unwrap_or_default();
                    let mut t = self.new_task(Kind::Agent, &format!("agent:{id}"), s(&m, "description").to_string(), s(&m, "agentType").to_string(), &started, request);
                    t.id = id.to_string();
                    t.parent = Some(parent.to_string());
                    t.model = Some(s(&m, "model")).filter(|x| !x.is_empty() && *x != "inherit").map(String::from);
                    let i = self.push(t);
                    self.order();
                    self.by_id.get(id).copied().unwrap_or(i)
                }
            };
            let t = &mut self.list.tasks[i];
            if finished && t.status == Status::Running {
                t.status = Status::Done;
            }
            changed = true;
        }
        changed
    }
}

/// Where a session's agents keep their transcripts: `<project dir>/<session id>/subagents/`
pub fn agents_dir(session: &Path) -> PathBuf {
    session.with_extension("").join("subagents")
}

/// An agent's own transcript
pub fn agent_file(session: &Path, id: &str) -> PathBuf {
    agents_dir(session).join(format!("agent-{id}.jsonl"))
}

/// The tokens of the last call in an agent's transcript: what it was sent (cached or not) and what it answered.
fn last_tokens(path: &Path) -> Option<u64> {
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    // the last answer is near the end, unless a big tool result follows it
    [64 << 10, 1 << 20].into_iter().find_map(|end: u64| {
        let mut buf = Vec::new();
        f.seek(SeekFrom::Start(len.saturating_sub(end))).ok()?;
        f.by_ref().take(end).read_to_end(&mut buf).ok()?;
        buf.rsplit(|&b| b == b'\n').filter(|l| memmem::find(l, b"\"usage\"").is_some()).find_map(|l| {
            let e: Value = serde_json::from_slice(l).ok()?;
            let u = e.pointer("/message/usage").filter(|_| s(&e, "type") == "assistant")?;
            let n = ["input_tokens", "cache_read_input_tokens", "cache_creation_input_tokens", "output_tokens"].iter().filter_map(|k| u.get(k)?.as_u64()).sum();
            // 0: a message Claude Code wrote itself (an API error)
            (n > 0).then_some(n)
        })
    })
}

/// The timestamp of a transcript's first line
fn first_ts(path: &Path) -> Option<String> {
    let mut line = String::new();
    BufReader::new(std::fs::File::open(path).ok()?).take(1 << 20).read_line(&mut line).ok()?;
    let v: Value = serde_json::from_str(&line).ok()?;
    Some(s(&v, "timestamp").to_string()).filter(|t| !t.is_empty())
}

// ---------------------------------------------------------------- an agent's steps

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepKind {
    /// what the agent was asked: its first message, and each message sent to it later
    Prompt,
    /// what the agent wrote
    Text,
    /// a tool it called
    Tool,
}

#[derive(Clone, Debug)]
pub struct Step {
    pub kind: StepKind,
    pub ts: String,
    /// the tool's name (Tool steps)
    pub tool: String,
    /// one line: what the tool was given (a command, a file, a pattern), a message's first line
    pub line: String,
    /// all of it: the tool's input, the whole message
    pub full: String,
    /// the tool's result, cut at OUT_MAX bytes (None while it runs)
    pub out: Option<String>,
    pub error: bool,
}

const OUT_MAX: usize = 16 * 1024;

fn cut(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n… ({} more bytes)", &s[..end], s.len() - end)
}

/// One line saying what a tool was given: a command, a file, a pattern, a URL…
pub fn tool_line(tool: &str, input: &Value) -> String {
    let home = crate::home().to_string_lossy().to_string();
    let path = |p: &str| if !home.is_empty() && p.starts_with(&home) { format!("~{}", &p[home.len()..]) } else { p.to_string() };
    let pick = |keys: &[&str]| keys.iter().map(|k| s(input, k)).find(|v| !v.is_empty()).map(String::from);
    let line = match tool {
        "Bash" => pick(&["description", "command"]),
        "Read" | "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => pick(&["file_path", "notebook_path"]).map(|p| path(&p)),
        "Grep" => pick(&["pattern"]).map(|p| match s(input, "path") {
            "" => p,
            d => format!("{p}  in {}", path(d)),
        }),
        "Glob" => pick(&["pattern"]),
        "WebFetch" => pick(&["url"]),
        "WebSearch" | "ToolSearch" => pick(&["query"]),
        "Agent" | "Task" => pick(&["description"]),
        "Skill" => pick(&["skill"]),
        "SendMessage" => pick(&["summary", "to"]),
        _ => None,
    };
    let line = line.or_else(|| input.as_object().and_then(|o| o.values().find_map(|v| v.as_str().filter(|x| !x.trim().is_empty()).map(String::from))));
    crate::log::first_line(&line.unwrap_or_default()).chars().take(300).collect()
}

/// What an agent did, read so far from its transcript; `update` reads what was appended since the last call.
#[derive(Default, Clone)]
pub struct Trace {
    pub steps: Vec<Step>,
    pub model: Option<String>,
    by_tool: HashMap<String, usize>,
    offset: u64,
    pub resets: u32,
}

impl Trace {
    pub fn update(&mut self, _: &crate::Blocking, path: &Path) -> std::io::Result<bool> {
        let mut f = std::fs::File::open(path)?;
        let len = f.metadata()?.len();
        if len < self.offset {
            *self = Trace { resets: self.resets + 1, ..Trace::default() };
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
            if k == 0 || (line.last() != Some(&b'\n') && serde_json::from_slice::<serde::de::IgnoredAny>(&line).is_err()) {
                break;
            }
            self.offset += k as u64;
            self.line(&line);
        }
        Ok(self.offset > start)
    }

    fn line(&mut self, line: &[u8]) {
        if record(line) {
            return;
        }
        let Ok(e) = serde_json::from_slice::<Value>(line) else { return };
        let ts = s(&e, "timestamp").to_string();
        let step = |kind, tool: &str, line: String, full: String| Step { kind, ts: ts.clone(), tool: tool.to_string(), line, full, out: None, error: false };
        match s(&e, "type") {
            "assistant" => {
                if let Some(m) = e.pointer("/message/model").and_then(Value::as_str).filter(|m| *m != "<synthetic>") {
                    self.model = Some(m.to_string());
                }
                let Some(Value::Array(parts)) = e.pointer("/message/content") else { return };
                for p in parts {
                    match s(p, "type") {
                        "text" => {
                            let text = s(p, "text");
                            let first = crate::log::first_line(text);
                            if !first.is_empty() {
                                self.steps.push(step(StepKind::Text, "", first, text.to_string()));
                            }
                        }
                        "tool_use" => {
                            let name = s(p, "name");
                            let input = &p["input"];
                            let full = serde_json::to_string_pretty(input).unwrap_or_default();
                            self.by_tool.insert(s(p, "id").to_string(), self.steps.len());
                            self.steps.push(step(StepKind::Tool, name, tool_line(name, input), cut(&full, OUT_MAX)));
                        }
                        _ => {}
                    }
                }
            }
            "user" => {
                let content = e.pointer("/message/content").cloned().unwrap_or(Value::Null);
                if let Value::Array(parts) = &content {
                    let mut any = false;
                    for p in parts.iter().filter(|p| s(p, "type") == "tool_result") {
                        any = true;
                        if let Some(&i) = self.by_tool.get(s(p, "tool_use_id")) {
                            let out = match &p["content"] {
                                Value::String(t) => t.clone(),
                                c => {
                                    let t = text_of(c);
                                    if t.is_empty() && c.is_array() { "(an image or other content)".to_string() } else { t }
                                }
                            };
                            self.steps[i].out = Some(cut(&out, OUT_MAX));
                            self.steps[i].error = p.get("is_error").and_then(Value::as_bool) == Some(true);
                        }
                    }
                    if any {
                        return;
                    }
                }
                let text = text_of(&content);
                let t = text.trim();
                if t.is_empty() || t.starts_with("<system-reminder>") {
                    return;
                }
                let first = crate::log::first_line(t);
                self.steps.push(step(StepKind::Prompt, "", first, t.to_string()));
            }
            _ => {}
        }
    }
}

// ---------------------------------------------------------------- a shell's output

/// How much of an output file is kept: its end
const KEEP: u64 = 192 * 1024;

/// A shell's or a monitor's output, its last KEEP bytes as a terminal would leave them: colors dropped, a line
/// rewritten with \r (a progress bar) as it ended. `update` reads what was appended since the last call.
#[derive(Default, Clone)]
pub struct Output {
    pub text: String,
    /// the file's size, and whether its start is left out
    pub size: u64,
    pub cut: bool,
    raw: Vec<u8>,
    read: bool,
}

impl Output {
    pub fn update(&mut self, _: &crate::Blocking, path: &Path) -> std::io::Result<bool> {
        let mut f = std::fs::File::open(path)?;
        let len = f.metadata()?.len();
        if len < self.size {
            *self = Output::default();
        }
        // an empty file counts as read once
        if len == self.size && self.read {
            return Ok(false);
        }
        self.read = true;
        // more than KEEP new: only its end
        let from = self.size.max(len.saturating_sub(KEEP));
        if from > self.size {
            self.raw.clear();
            self.cut = true;
        }
        f.seek(SeekFrom::Start(from))?;
        let mut buf = Vec::new();
        f.take(len - from).read_to_end(&mut buf)?;
        self.raw.extend_from_slice(&buf);
        if self.raw.len() as u64 > KEEP {
            let drop = self.raw.len() - KEEP as usize;
            self.raw.drain(..drop);
            self.cut = true;
        }
        // a line cut at the front is dropped whole
        let start = if self.cut { self.raw.iter().position(|&b| b == b'\n').map_or(0, |i| i + 1) } else { 0 };
        self.text = clean_output(&self.raw[start..]);
        self.size = len;
        Ok(true)
    }
}

/// Terminal output as text: escape sequences (colors, cursor moves) dropped, and of a line rewritten with \r only what
/// it ended as.
pub fn clean_output(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut line = String::new();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => match chars.peek() {
                // CSI: ESC [ … final byte in @–~
                Some('[') => {
                    chars.next();
                    while let Some(&n) = chars.peek() {
                        chars.next();
                        if ('@'..='~').contains(&n) {
                            break;
                        }
                    }
                }
                // OSC: ESC ] … BEL or ESC \
                Some(']') => {
                    chars.next();
                    while let Some(n) = chars.next() {
                        if n == '\u{7}' {
                            break;
                        }
                        if n == '\u{1b}' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                Some(_) => {
                    chars.next();
                }
                None => {}
            },
            '\r' => {
                if chars.peek() != Some(&'\n') {
                    line.clear();
                }
            }
            '\n' => {
                out.push_str(&line);
                out.push('\n');
                line.clear();
            }
            c if c.is_control() && c != '\t' => {}
            c => line.push(c),
        }
    }
    out.push_str(&line);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ms_reads_the_times_transcripts_hold() {
        assert_eq!(ms("2026-12-24T07:55:00.123Z"), 1_798_098_900_123);
        assert_eq!(ms("2026-12-24T14:55:00.123+07:00"), 1_798_098_900_123);
        assert_eq!((ms(""), ms("yesterday"), ms("2026-12-24T07:55:00")), (0, 0, 0), "no time, or none that says its zone");
    }

    fn read(lines: &[&str]) -> Tasks {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let k = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("cs-tasks-test-{}-{k}", std::process::id()));
        std::fs::write(&path, lines.join("\n") + "\n").unwrap();
        let mut t = Tasks::default();
        t.update(&crate::Blocking::no_window(), &path).unwrap();
        let _ = std::fs::remove_file(&path);
        t
    }

    const ASK1: &str = r#"{"parentUuid":null,"type":"user","timestamp":"2026-12-09T11:00:00Z","message":{"role":"user","content":"chạy 2 agent"}}"#;
    const ASK2: &str = r#"{"parentUuid":"x","type":"user","timestamp":"2026-12-09T12:00:00Z","message":{"role":"user","content":"rồi sao"}}"#;
    const AGENT: &str = r#"{"parentUuid":"a","type":"assistant","timestamp":"2026-12-09T11:00:05Z","message":{"model":"claude-opus-5-5","content":[{"type":"tool_use","id":"toolu_A","name":"Agent","input":{"description":"Review the diff","subagent_type":"Explore","prompt":"look","model":"sonnet"}}]}}"#;
    const AGENT_RES: &str = r#"{"parentUuid":"b","type":"user","timestamp":"2026-12-09T11:00:06Z","message":{"role":"user","content":[{"tool_use_id":"toolu_A","type":"tool_result","content":[{"type":"text","text":"Async agent launched successfully."}]}]},"toolUseResult":{"isAsync":true,"status":"async_launched","agentId":"a1b2","resolvedModel":"claude-sonnet-5-5","outputFile":"/tmp/x/tasks/a1b2.output"}}"#;
    const SHELL: &str = r#"{"parentUuid":"c","type":"assistant","timestamp":"2026-12-09T11:00:07Z","message":{"model":"claude-opus-5-5","content":[{"type":"tool_use","id":"toolu_B","name":"Bash","input":{"command":"python train.py","description":"Train","run_in_background":true}}]}}"#;
    const SHELL_RES: &str = r#"{"parentUuid":"d","type":"user","timestamp":"2026-12-09T11:00:08Z","message":{"role":"user","content":[{"tool_use_id":"toolu_B","type":"tool_result","content":"Command running in background with ID: bx1. Output is being written to: /tmp/x/tasks/bx1.output. You will be notified"}]},"toolUseResult":{"stdout":"","backgroundTaskId":"bx1"}}"#;
    const PLAIN: &str = r#"{"parentUuid":"e","type":"assistant","timestamp":"2026-12-09T11:00:09Z","message":{"model":"claude-opus-5-5","content":[{"type":"tool_use","id":"toolu_C","name":"Bash","input":{"command":"sleep 900","description":"Wait long"}}]}}"#;
    const MOVED: &str = r#"{"parentUuid":"f","type":"user","timestamp":"2026-12-09T11:10:09Z","message":{"role":"user","content":[{"tool_use_id":"toolu_C","type":"tool_result","content":"Command did not complete within its 600s timeout and was moved to the background (ID: bm2). Output is being written to: /tmp/x/tasks/bm2.output."}]},"toolUseResult":{"stdout":"","backgroundTaskId":"bm2"}}"#;
    const NOTIF_Q: &str = r#"{"type":"queue-operation","operation":"enqueue","timestamp":"2026-12-09T11:20:00Z","content":"<task-notification>\n<task-id>a1b2</task-id>\n<tool-use-id>toolu_A</tool-use-id>\n<status>completed</status>\n<summary>Agent \"Review the diff\" finished</summary>\n<result>Two bugs found.\n<b>x</b></result>\n</task-notification>"}"#;
    const NOTIF_ATT: &str = r#"{"parentUuid":"g","type":"attachment","timestamp":"2026-12-09T11:20:30Z","attachment":{"type":"queued_command","prompt":"<task-notification>\n<task-id>a1b2</task-id>\n<tool-use-id>toolu_A</tool-use-id>\n<status>completed</status>\n<summary>Agent \"Review the diff\" finished</summary>\n</task-notification>","commandMode":"task-notification"}}"#;
    const STOP: &str = r#"{"parentUuid":"h","type":"assistant","timestamp":"2026-12-09T11:30:00Z","message":{"model":"claude-opus-5-5","content":[{"type":"tool_use","id":"toolu_D","name":"TaskStop","input":{"task_id":"bx1"}}]}}"#;
    const STOP_RES: &str = r#"{"parentUuid":"i","type":"user","timestamp":"2026-12-09T11:30:01Z","message":{"role":"user","content":[{"tool_use_id":"toolu_D","type":"tool_result","content":"stopped"}]},"toolUseResult":{"message":"stopped","task_id":"bx1","task_type":"local_bash"}}"#;
    const BLOB: &str = r#"{"type":"api-request-blob","sessionId":"s","content":"{\"type\":\"tool_use\",\"name\":\"Agent\",\"id\":\"toolu_Z\"} <task-notification><task-id>zz</task-id><status>failed</status></task-notification>"}"#;

    #[test]
    fn tasks_start_end_and_stop() {
        let t = read(&[ASK1, AGENT, AGENT_RES, SHELL, SHELL_RES, PLAIN, MOVED, BLOB, NOTIF_Q, NOTIF_ATT, STOP, STOP_RES]);
        let l = &t.list;
        let shape: Vec<(Kind, &str, &str, Status, u32)> = l.tasks.iter().map(|t| (t.kind, t.id.as_str(), t.title.as_str(), t.status, t.request)).collect();
        assert_eq!(
            shape,
            vec![
                (Kind::Agent, "a1b2", "Review the diff", Status::Done, 1),
                (Kind::Shell, "bx1", "Train", Status::Stopped, 1),
                (Kind::Shell, "bm2", "Wait long", Status::Running, 1),
            ]
        );
        let a = &l.tasks[0];
        assert_eq!((a.model.as_deref(), a.detail.as_str()), (Some("claude-sonnet-5-5"), "Explore"));
        assert_eq!(a.result.as_deref(), Some("Two bugs found.\n<b>x</b>"));
        assert_eq!(a.ended.as_deref(), Some("2026-12-09T11:20:00Z"), "the first copy of a notification sets the end");
        assert_eq!(l.tasks[1].output.as_deref(), Some("/tmp/x/tasks/bx1.output"));
        assert_eq!(l.tasks[2].started, "2026-12-09T11:00:09Z", "a call moved to the background began at the call");
        assert_eq!(l.tasks[2].output.as_deref(), Some("/tmp/x/tasks/bm2.output"));
        assert!(t.pending.is_empty());
    }

    #[test]
    fn shown_is_running_and_the_latest_request() {
        let t = read(&[ASK1, AGENT, AGENT_RES, SHELL, SHELL_RES, NOTIF_Q, ASK2]);
        let since = Some(ms("2026-12-09T10:00:00Z"));
        // request 2 started nothing: the shell still runs, the finished agent is an earlier one
        assert_eq!(t.list.shown(since), (vec![1], 1));
        // its claude started after the shell did (a restart): nothing runs any more
        assert_eq!(t.list.now(1, Some(ms("2026-12-09T13:00:00Z"))), Status::Lost);
        assert_eq!(t.list.now(1, None), Status::Lost);
        assert_eq!(t.list.now(0, None), Status::Done);
    }

    #[test]
    fn newest_first_even_when_an_older_one_still_runs() {
        // the agent finished, the two shells still run: newest first (a running shell no longer jumps the line)
        let t = read(&[ASK1, AGENT, AGENT_RES, SHELL, SHELL_RES, PLAIN, MOVED, NOTIF_Q]);
        assert_eq!(t.list.shown(Some(ms("2026-12-09T10:00:00Z"))), (vec![2, 1, 0], 0));
        // its claude restarted: nothing runs, newest first
        assert_eq!(t.list.shown(Some(ms("2026-12-09T13:00:00Z"))), (vec![2, 1, 0], 0));
        // an old shell still running stays under newer finished tasks
        let task = |id: &str, started: &str, status: Status| Task {
            kind: Kind::Shell,
            id: id.into(),
            tool_use: format!("toolu_{id}"),
            title: id.into(),
            detail: String::new(),
            model: None,
            tokens: None,
            request: 1,
            started: format!("2026-12-09T11:{started}:00Z"),
            ended: None,
            status,
            summary: None,
            result: None,
            output: None,
            parent: None,
        };
        let list = List {
            tasks: vec![task("old-run", "00", Status::Running), task("new-done", "01", Status::Done)],
            requests: 1,
        };
        let (shown, _) = list.shown(Some(ms("2026-12-09T10:00:00Z")));
        let ids: Vec<&str> = shown.iter().map(|&k| list.tasks[k].id.as_str()).collect();
        assert_eq!(ids, ["new-done", "old-run"]);
    }

    /// A skill that runs as an agent (/code-review) is listed while it runs, one that only adds to the context isn't.
    #[test]
    fn a_skill_that_runs_as_an_agent_is_a_task() {
        let call = r#"{"parentUuid":"s","type":"assistant","timestamp":"2026-12-09T11:01:00Z","message":{"content":[{"type":"tool_use","id":"toolu_S","name":"Skill","input":{"skill":"code-review","args":"medium the diff"}}]}}"#;
        let result = |status: &str| {
            format!(r#"{{"parentUuid":"t","type":"user","timestamp":"2026-12-09T11:01:01Z","message":{{"role":"user","content":[{{"tool_use_id":"toolu_S","type":"tool_result","content":"ok"}}]}},"toolUseResult":{{"success":true,{status}}}}}"#)
        };
        let done = r#"{"type":"queue-operation","operation":"enqueue","timestamp":"2026-12-09T11:05:00Z","content":"<task-notification>\n<task-id>f0f0</task-id>\n<tool-use-id>toolu_S</tool-use-id>\n<status>completed</status>\n</task-notification>"}"#;
        let forked = result(r#""status":"forked","background":true,"agentId":"f0f0""#);
        let list = |lines: &[&str]| read(lines).list.tasks.into_iter().map(|t| (t.id, t.title, t.started, t.status)).collect::<Vec<_>>();
        let task = |status| vec![("f0f0".to_string(), "/code-review medium the diff".to_string(), "2026-12-09T11:01:00Z".to_string(), status)];
        assert_eq!(list(&[ASK1, call, &forked]), task(Status::Running));
        assert_eq!(list(&[ASK1, call, &forked, done]), task(Status::Done));
        assert_eq!(list(&[ASK1, call, &result(r#""commandName":"tdd""#)]), vec![]);
    }

    /// The count Claude Code gives for an agent (`subagent_tokens`): its last call's context and answer.
    #[test]
    fn an_agents_tokens_follow_its_transcript() {
        let b = crate::Blocking::no_window();
        let dir = std::env::temp_dir().join(format!("cs-tasks-tokens-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let session = dir.join("s.jsonl");
        std::fs::create_dir_all(agents_dir(&session)).unwrap();
        std::fs::write(&session, [ASK1, AGENT, AGENT_RES].join("\n") + "\n").unwrap();
        let call = |input: u64, cached: u64, out: u64| {
            format!(r#"{{"type":"assistant","message":{{"content":[],"usage":{{"input_tokens":{input},"cache_read_input_tokens":{cached},"cache_creation_input_tokens":500,"output_tokens":{out}}}}}}}"#) + "\n"
        };
        let mut t = Tasks::default();
        t.update(&b, &session).unwrap();
        let mut read = |id: &str, text: &str| {
            std::fs::write(agent_file(&session, id), text).unwrap();
            let changed = t.read_agents(&b, &session);
            (changed, t.list.tasks.iter().find(|t| t.id == id).and_then(|t| t.tokens))
        };
        assert_eq!(read("a1b2", ""), (false, None), "just started");
        let mut text = call(2, 1000, 98);
        assert_eq!(read("a1b2", &text), (true, Some(1600)));
        // the last call counts, not the sum; what it read since is no call, and neither is an API error's message
        text += &(call(3, 9000, 497) + &format!(r#"{{"type":"user","message":{{"content":"{}"}}}}"#, "x".repeat(100_000)) + "\n");
        text += r#"{"type":"assistant","isApiErrorMessage":true,"message":{"model":"<synthetic>","usage":{"input_tokens":0,"output_tokens":0}}}"#;
        assert_eq!(read("a1b2", &text), (true, Some(10_000)));
        // an agent of that agent is known from its meta file: a transcript seen before that is read the next time
        std::fs::write(agent_file(&session, "c3"), call(1, 0, 99)).unwrap();
        t.read_agents(&b, &session);
        std::fs::write(agents_dir(&session).join("agent-c3.meta.json"), r#"{"agentType":"web-fetch","description":"docs","parentAgentId":"a1b2"}"#).unwrap();
        t.read_agents(&b, &session);
        t.read_agents(&b, &session);
        assert_eq!(t.list.tasks.iter().find(|t| t.id == "c3").and_then(|t| t.tokens), Some(600));
        // an agent Claude waits for has no id in the session's transcript until it is done: its meta file has the call,
        // and may be there before the call's line and before the agent's own transcript
        std::fs::remove_dir_all(agents_dir(&session)).unwrap();
        std::fs::create_dir_all(agents_dir(&session)).unwrap();
        std::fs::write(agents_dir(&session).join("agent-a1b2.meta.json"), r#"{"agentType":"Explore","toolUseId":"toolu_A"}"#).unwrap();
        std::fs::write(&session, ASK1.to_string() + "\n").unwrap();
        let mut t = Tasks::default();
        let mut pass = || {
            t.update(&b, &session).unwrap();
            t.read_agents(&b, &session);
            t.list.tasks.first().map(|t| (t.id.clone(), t.status, t.tokens))
        };
        assert_eq!(pass(), None);
        std::fs::write(&session, [ASK1, AGENT].join("\n") + "\n").unwrap();
        assert_eq!(pass(), Some((String::new(), Status::Running, None)), "no id while there is nothing to read");
        std::fs::write(agent_file(&session, "a1b2"), &text).unwrap();
        pass();
        assert_eq!(pass(), Some(("a1b2".into(), Status::Running, Some(10_000))));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_nested_agent_stays_under_its_agent() {
        let task = |id: &str, parent: Option<&str>, started: &str, status: Status| Task {
            kind: Kind::Agent,
            id: id.into(),
            tool_use: format!("toolu_{id}"),
            title: id.into(),
            detail: String::new(),
            model: None,
            tokens: None,
            request: 1,
            started: format!("2026-12-09T11:{started}:00Z"),
            ended: None,
            status,
            summary: None,
            result: None,
            output: None,
            parent: parent.map(Into::into),
        };
        let list = List {
            tasks: vec![
                task("a", None, "00", Status::Done),
                task("a1", Some("a"), "01", Status::Done),
                task("b", None, "02", Status::Running),
                task("b2", Some("b"), "04", Status::Running),
                task("b1", Some("b"), "05", Status::Running),
                task("c", None, "03", Status::Done),
            ],
            requests: 1,
        };
        let (shown, _) = list.shown(Some(ms("2026-12-09T10:00:00Z")));
        let ids: Vec<&str> = shown.iter().map(|&k| list.tasks[k].id.as_str()).collect();
        assert_eq!(ids, ["c", "b", "b1", "b2", "a", "a1"]);
    }

    #[test]
    fn send_message_restarts_an_agent() {
        let send = r#"{"parentUuid":"j","type":"assistant","timestamp":"2026-12-09T11:40:00Z","message":{"content":[{"type":"tool_use","id":"toolu_E","name":"SendMessage","input":{"to":"a1b2","message":"one more"}}]}}"#;
        let send_res = r#"{"parentUuid":"k","type":"user","timestamp":"2026-12-09T11:40:01Z","message":{"role":"user","content":[{"tool_use_id":"toolu_E","type":"tool_result","content":"sent"}]},"toolUseResult":{"ok":true}}"#;
        let again = NOTIF_Q.replace("11:20:00", "11:50:00");
        let t = read(&[ASK1, AGENT, AGENT_RES, NOTIF_Q, send, send_res]);
        assert_eq!((t.list.tasks[0].status, t.list.tasks[0].ended.as_deref()), (Status::Running, None));
        let t = read(&[ASK1, AGENT, AGENT_RES, NOTIF_Q, send, send_res, &again]);
        assert_eq!(t.list.tasks[0].ended.as_deref(), Some("2026-12-09T11:50:00Z"));
    }

    #[test]
    fn a_monitor_event_keeps_it_running() {
        let mon = r#"{"parentUuid":"l","type":"assistant","timestamp":"2026-12-09T11:00:00Z","message":{"content":[{"type":"tool_use","id":"toolu_M","name":"Monitor","input":{"command":"tail -f log","description":"watch the build"}}]}}"#;
        let mon_res = r#"{"parentUuid":"m","type":"user","timestamp":"2026-12-09T11:00:01Z","message":{"role":"user","content":[{"tool_use_id":"toolu_M","type":"tool_result","content":"Monitor started (task bmo)"}]},"toolUseResult":{"taskId":"bmo","timeoutMs":1200000,"persistent":false}}"#;
        let ev = r#"{"parentUuid":"n","type":"user","timestamp":"2026-12-09T11:05:00Z","message":{"role":"user","content":"<task-notification>\n<task-id>bmo</task-id>\n<summary>Monitor event</summary>\n<event>BUILD OK</event>\n</task-notification>"}}"#;
        let t = read(&[ASK1, mon, mon_res, ev]);
        let m = &t.list.tasks[0];
        assert_eq!((m.kind, m.id.as_str(), m.status, m.result.as_deref()), (Kind::Monitor, "bmo", Status::Running, Some("BUILD OK")));
    }

    #[test]
    fn records_and_messages() {
        assert!(record(br#"{"type":"api-request-blob","sessionId":"s"}"#));
        assert!(record(br#"{"type":"queue-operation","operation":"enqueue"}"#));
        assert!(!record(br#"{"type":"user","message":{}}"#));
        assert!(!record(br#"{"type":"assistant","message":{}}"#));
        assert!(!record(br#"{"parentUuid":null,"type":"user"}"#));
        assert!(record(br#"{"type":"user-ish"}"#));
    }

    #[test]
    fn workflow_names_come_from_the_script() {
        assert_eq!(meta_field("export const meta = {\n name: 'review-changes',\n description: \"Review, verify\" }", "name").as_deref(), Some("review-changes"));
        assert_eq!(meta_field("export const meta = { name: 'x', description: \"Review, verify\" }", "description").as_deref(), Some("Review, verify"));
    }

    #[test]
    fn an_agents_steps() {
        let lines = [
            r#"{"parentUuid":null,"isSidechain":true,"type":"user","timestamp":"t1","message":{"role":"user","content":"Find the bug in calc.py"}}"#,
            r#"{"parentUuid":"a","isSidechain":true,"type":"assistant","timestamp":"t2","message":{"model":"claude-sonnet-5-5","content":[{"type":"text","text":"Looking."},{"type":"tool_use","id":"tu1","name":"Read","input":{"file_path":"/x/calc.py"}}]}}"#,
            r#"{"parentUuid":"b","isSidechain":true,"type":"user","timestamp":"t3","message":{"role":"user","content":[{"tool_use_id":"tu1","type":"tool_result","content":"def add(a, b): return a - b"}]}}"#,
            r#"{"parentUuid":"c","isSidechain":true,"type":"assistant","timestamp":"t4","message":{"model":"claude-sonnet-5-5","content":[{"type":"tool_use","id":"tu2","name":"Bash","input":{"command":"python -m unittest","description":"Run the tests"}}]}}"#,
            r#"{"type":"api-request","sessionId":"s"}"#,
        ];
        let path = std::env::temp_dir().join(format!("cs-trace-test-{}", std::process::id()));
        std::fs::write(&path, lines.join("\n") + "\n").unwrap();
        let mut tr = Trace::default();
        tr.update(&crate::Blocking::no_window(), &path).unwrap();
        let _ = std::fs::remove_file(&path);
        let shape: Vec<(StepKind, &str, &str, Option<&str>)> = tr.steps.iter().map(|s| (s.kind, s.tool.as_str(), s.line.as_str(), s.out.as_deref())).collect();
        assert_eq!(
            shape,
            vec![
                (StepKind::Prompt, "", "Find the bug in calc.py", None),
                (StepKind::Text, "", "Looking.", None),
                (StepKind::Tool, "Read", "/x/calc.py", Some("def add(a, b): return a - b")),
                (StepKind::Tool, "Bash", "Run the tests", None),
            ]
        );
        assert_eq!(tr.model.as_deref(), Some("claude-sonnet-5-5"));
    }

    #[test]
    fn output_as_a_terminal_leaves_it() {
        assert_eq!(clean_output(b"\x1b[32mok\x1b[0m\n10%\r50%\r100%\ndone\r\n\x1b]8;;http://x\x07link\x1b]8;;\x07"), "ok\n100%\ndone\nlink");
        let path = std::env::temp_dir().join(format!("cs-output-test-{}", std::process::id()));
        std::fs::write(&path, "a\n").unwrap();
        let mut o = Output::default();
        assert!(o.update(&crate::Blocking::no_window(), &path).unwrap());
        assert!(!o.update(&crate::Blocking::no_window(), &path).unwrap());
        std::fs::write(&path, "a\nb\n").unwrap();
        assert!(o.update(&crate::Blocking::no_window(), &path).unwrap());
        assert_eq!(o.text, "a\nb\n");
        // a big file: only its end, from a whole line
        let big: String = (0..40_000).map(|i| format!("line {i}\n")).collect();
        std::fs::write(&path, &big).unwrap();
        let mut o = Output::default();
        o.update(&crate::Blocking::no_window(), &path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert!(o.cut && o.text.ends_with("line 39999\n") && o.text.starts_with("line ") && (o.text.len() as u64) <= KEEP);
    }
}

/// A real transcript's tasks and how long the first read takes:
/// `CS_TASKS_FILE=<session>.jsonl cargo test --release -p cs real_transcript -- --ignored --nocapture`
#[cfg(test)]
mod real {
    use super::*;

    #[test]
    #[ignore]
    fn real_transcript() {
        let Some(path) = std::env::var_os("CS_TASKS_FILE") else { return };
        let path = PathBuf::from(path);
        let b = crate::Blocking::no_window();
        let t0 = std::time::Instant::now();
        let mut t = Tasks::default();
        t.update(&b, &path).unwrap();
        let t1 = std::time::Instant::now();
        t.read_agents(&b, &path);
        let (took, agents) = (t0.elapsed(), t1.elapsed());
        t.read_agents(&b, &path); // a nested agent's transcript, once its meta file was read
        for (i, x) in t.list.tasks.iter().enumerate() {
            let st = t.list.now(i, Some(u64::MAX));
            println!("#{:<3} {:<8} {:<8} {:<20} {:<9} {:>7} {} | {}", x.request, x.kind.label(), x.status.label(), x.id, st.label(), x.tokens.unwrap_or(0), x.title, x.summary.as_deref().unwrap_or(""));
        }
        println!("{} tasks, {} requests, {} pending, read in {took:?}, {agents:?} of it the agents' files", t.list.tasks.len(), t.list.requests, t.pending.len());
    }
}
