//! Sub tasks: the work a tab's Claude started beside its turn (subagents, background shells, monitors, workflows),
//! listed under the tab in the tree (App::sub_rows) and shown one at a time in place of the terminal (TaskView), as the
//! log is. Everything comes from files Claude Code writes (cs::tasks): no hook, no model call.
//!
//! - `Watch`: one thread reads every open tab's transcript for its tasks, what was appended once a second (the first
//!   read of a 1.5 GB transcript takes ~0.3 s warm), and leaves a copy of each tab's list for the UI, with the repos
//!   the session worked in (cs::worked: where its shells start, what Git shows).
//! - `TaskView`: one task in place of the terminal, following it: an agent's steps from its own transcript, a shell's or
//!   a monitor's output from its file. Close, Esc (as the log closes) or a click on any tab brings the terminal back.
use crate::reader::Reader;
use crate::theme::{Palette, alpha};
use cs::tasks::{Kind, List, Output, Status, StepKind, Task, Trace};
use eframe::egui::{self, Color32, Pos2, Rect, Sense, Stroke, vec2};
use std::collections::HashMap;
use std::sync::mpsc::{RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

// ---------------------------------------------------------------- the watcher

/// transcript → its session's tasks, and the repos it worked in
type Read = HashMap<String, (List, Vec<String>)>;

struct Shared {
    /// the transcripts to read, and whether the window shows (else the thread waits)
    want: Mutex<(Vec<String>, bool)>,
    /// the newest copy of every list, taken by the UI (an empty slot gets the next one)
    slot: Mutex<Option<Read>>,
}

/// Every open tab's tasks, read on a thread of its own (cs::Blocking).
pub struct Watch {
    shared: Option<Arc<Shared>>,
    wake: Option<Sender<()>>,
    /// session transcript → its tasks, the newest copy the thread left
    pub lists: HashMap<String, List>,
    /// session transcript → the repos the session worked in, newest first (cs::worked)
    pub repos: HashMap<String, Vec<String>>,
    want: Vec<String>,
    active: bool,
}

impl Watch {
    /// `run`: false for demo and test runs, whose lists are filled by hand
    pub fn new(ctx: &egui::Context, run: bool) -> Watch {
        let mut w = Watch { shared: None, wake: None, lists: HashMap::new(), repos: HashMap::new(), want: vec![], active: false };
        if !run {
            return w;
        }
        let shared = Arc::new(Shared { want: Mutex::new((vec![], false)), slot: Mutex::new(None) });
        let (wake, woken) = std::sync::mpsc::channel::<()>();
        let (sh, ctx) = (shared.clone(), ctx.clone());
        cs::Blocking::spawn(move |b| {
            let mut state: HashMap<String, cs::tasks::Tasks> = HashMap::new();
            let mut unsent = false;
            let mut nested_at: Option<std::time::Instant> = None;
            loop {
                // copied out: never locked through a read
                let (want, active) = sh.want.lock().unwrap_or_else(|e| e.into_inner()).clone();
                if active {
                    let before = state.len();
                    state.retain(|p, _| want.contains(p));
                    unsent |= state.len() != before;
                    // the agents' own files (their tokens, nested agents) every 3 s
                    let nested = nested_at.is_none_or(|t| t.elapsed() >= Duration::from_secs(3));
                    for p in &want {
                        let t = state.entry(p.clone()).or_insert_with(|| {
                            unsent = true;
                            cs::tasks::Tasks::default()
                        });
                        unsent |= t.update(b, std::path::Path::new(p)).unwrap_or(false);
                        if nested {
                            unsent |= t.read_agents(b, std::path::Path::new(p));
                        }
                    }
                    if nested {
                        nested_at = Some(std::time::Instant::now());
                    }
                    if unsent {
                        let mut s = sh.slot.lock().unwrap_or_else(|e| e.into_inner());
                        if s.is_none() {
                            *s = Some(state.iter().map(|(p, t)| (p.clone(), (t.list.clone(), t.worked.repos()))).collect());
                            unsent = false;
                            ctx.request_repaint();
                        }
                    }
                }
                match woken.recv_timeout(Duration::from_secs(1)) {
                    Ok(()) | Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            }
        });
        w.shared = Some(shared);
        w.wake = Some(wake);
        w
    }

    /// What to read: these transcripts; `active`: the window shows (else the thread waits).
    pub fn want(&mut self, paths: Vec<String>, active: bool) {
        if paths == self.want && active == self.active {
            return;
        }
        let Some(sh) = &self.shared else { return };
        *sh.want.lock().unwrap_or_else(|e| e.into_inner()) = (paths.clone(), active);
        (self.want, self.active) = (paths, active);
        if let Some(w) = &self.wake {
            let _ = w.send(());
        }
    }

    /// Takes the newest copy the thread left.
    pub fn poll(&mut self) {
        let Some(sh) = &self.shared else { return };
        if let Some(m) = sh.slot.lock().unwrap_or_else(|e| e.into_inner()).take() {
            (self.lists, self.repos) = m.into_iter().map(|(p, (l, r))| ((p.clone(), l), (p, r))).unzip();
        }
    }
}

// ---------------------------------------------------------------- drawing helpers

pub fn kind_name(k: Kind) -> &'static str {
    match k {
        Kind::Agent => "Agent",
        Kind::Shell => "Shell",
        Kind::Monitor => "Monitor",
        Kind::Workflow => "Workflow",
    }
}

pub fn status_color(s: Status, pal: &Palette) -> Color32 {
    match s {
        Status::Running => pal.bg_work,
        Status::Done => pal.fg_muted,
        Status::Failed => pal.danger,
        Status::Stopped | Status::Lost => pal.fg_dim,
    }
}

/// A task's status as a small mark centred on `c`: a dot while it runs, a check when done, a cross when it failed, a
/// square when stopped, a ring when it ended with its claude.
pub fn paint_status(p: &egui::Painter, c: Pos2, s: Status, pal: &Palette) {
    let col = status_color(s, pal);
    match s {
        Status::Running => {
            p.circle_filled(c, 3.8, col);
            p.circle_stroke(c, 6.0, Stroke::new(1.0, alpha(col, 0.35)));
        }
        Status::Done => {
            let st = Stroke::new(1.6, col);
            p.line_segment([c + vec2(-3.5, 0.2), c + vec2(-1.0, 2.8)], st);
            p.line_segment([c + vec2(-1.0, 2.8), c + vec2(3.8, -2.8)], st);
        }
        Status::Failed => {
            let st = Stroke::new(1.6, col);
            p.line_segment([c + vec2(-3.0, -3.0), c + vec2(3.0, 3.0)], st);
            p.line_segment([c + vec2(-3.0, 3.0), c + vec2(3.0, -3.0)], st);
        }
        Status::Stopped => {
            p.rect_filled(Rect::from_center_size(c, vec2(6.0, 6.0)), 1.0, col);
        }
        Status::Lost => {
            p.circle_stroke(c, 3.5, Stroke::new(1.2, col));
        }
    }
}

/// "45s", "3m 12s", "1h 4m"
pub fn span(ms: u64) -> String {
    let s = ms / 1000;
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m {}s", s / 60, s % 60),
        _ => format!("{}h {}m", s / 3600, s % 3600 / 60),
    }
}

/// How long a task ran (to now while it runs)
pub fn duration(t: &Task, status: Status) -> Option<String> {
    let start = cs::tasks::ms(&t.started);
    if start == 0 {
        return None;
    }
    let end = match (status, &t.ended) {
        (Status::Running, _) => jiff::Timestamp::now().as_millisecond().max(0) as u64,
        (_, Some(e)) => cs::tasks::ms(e),
        _ => return None,
    };
    (end >= start).then(|| span(end - start))
}

/// A time as the log shows it: alone today, with its date (dd/mm) on earlier days
fn clock(ts: &str, secs: bool) -> String {
    let today = jiff::ZonedDateTime::now().date();
    ts.parse::<jiff::Timestamp>()
        .map(|t| t.to_zoned_datetime(jiff::tz::TimeZone::system()))
        .map(|t| {
            let f = match (t.date() == today, secs) {
                (true, true) => "%H:%M:%S",
                (true, false) => "%H:%M",
                (false, _) => "%d/%m %H:%M",
            };
            t.strftime(f).to_string()
        })
        .unwrap_or_default()
}

/// What a task row's tooltip says
pub fn tip(t: &Task, s: Status) -> String {
    let mut lines = vec![format!("{} · {}", kind_name(t.kind), s.label()), t.title.clone()];
    if !t.detail.is_empty() && t.detail != t.title {
        lines.push(t.detail.chars().take(300).collect());
    }
    if let Some(m) = &t.model {
        lines.push(m.clone());
    }
    if let Some(n) = t.tokens {
        lines.push(format!("{} tokens: the context of its last call, with its answer", cs::tokens_short(n)));
    }
    if let Some(sm) = &t.summary {
        lines.push(sm.chars().take(300).collect());
    }
    if let Some(r) = &t.result {
        let r: Vec<&str> = r.lines().filter(|l| !l.trim().is_empty()).take(3).collect();
        if !r.is_empty() {
            lines.push(format!("→ {}", r.join("\n  ")));
        }
    }
    lines.push("Click to inspect it in place of the terminal".into());
    lines.join("\n")
}

// ---------------------------------------------------------------- the task view

enum Body {
    /// nothing to read (yet): an agent whose id isn't known, a task without an output file
    None,
    Steps(Reader<Trace>, Trace),
    Output(Reader<Output>, Output),
}

/// One task, in place of its tab's terminal (App::draw): an agent's steps, a shell's or a monitor's output.
pub struct TaskView {
    /// the tab it was opened from, and the task: its session's transcript and the call that started it
    pub tab: u64,
    pub session: String,
    pub tool_use: String,
    body: Body,
    /// what is being read, and what it was chosen from (the task's id and output file)
    file: Option<String>,
    chosen_for: Option<(String, Option<String>)>,
    loaded: bool,
    err: Option<String>,
    to_end: bool,
    /// the step shown whole in the popup ("View more"), and the popup to scroll back to its top
    detail: Option<usize>,
    detail_top: bool,
    /// what the agent said or was asked in it, as markdown
    md: crate::md::Md,
    /// an Esc press was the view's: it closes on that Esc's release (widgets::esc_release)
    esc_armed: bool,
    /// screenshots (CSA_TASK_OPEN): the last step in the popup once read
    demo_detail: bool,
}

impl TaskView {
    pub fn new(tab: u64, session: String, tool_use: String, demo_detail: bool) -> TaskView {
        TaskView {
            tab,
            session,
            tool_use,
            body: Body::None,
            file: None,
            chosen_for: None,
            loaded: false,
            err: None,
            to_end: true,
            detail: None,
            detail_top: false,
            md: Default::default(),
            esc_armed: false,
            demo_detail,
        }
    }

    /// Stops its reader.
    pub fn stop(&mut self) {
        match &self.body {
            Body::Steps(r, _) => {
                let _ = r.stop.send(());
            }
            Body::Output(r, _) => {
                let _ = r.stop.send(());
            }
            Body::None => {}
        }
        self.body = Body::None;
    }

    /// Reads the file the task's state now points to: an agent's transcript once its id is known, an output file once
    /// Claude Code names it. Checks the disk only when those change.
    pub fn follow(&mut self, t: &Task, ctx: &egui::Context) {
        let key = (t.id.clone(), t.output.clone());
        if self.chosen_for.as_ref() == Some(&key) {
            return;
        }
        self.chosen_for = Some(key);
        let session = std::path::Path::new(&self.session);
        let (file, steps) = match t.kind {
            Kind::Agent if !t.id.is_empty() => {
                let own = cs::tasks::agent_file(session, &t.id);
                if own.exists() {
                    (Some(own.to_string_lossy().to_string()), true)
                } else {
                    // older Claude Code: the output file was a link to the agent's transcript
                    let out = t.output.clone().filter(|o| std::path::Path::new(o).exists());
                    let jsonl = out.as_ref().and_then(|o| std::fs::canonicalize(o).ok()).is_some_and(|p| p.extension().is_some_and(|x| x == "jsonl"));
                    (out, jsonl)
                }
            }
            Kind::Agent => (None, true),
            _ => (t.output.clone(), false),
        };
        if file == self.file && !matches!(self.body, Body::None) {
            return;
        }
        self.stop();
        self.file = file.clone();
        (self.loaded, self.err, self.detail, self.to_end) = (false, None, None, true);
        if let Some(f) = file {
            self.body = if steps {
                Body::Steps(crate::reader::read(f, ctx.clone(), Trace::update), Trace::default())
            } else {
                Body::Output(crate::reader::read(f, ctx.clone(), Output::update), Output::default())
            };
        }
    }

    fn poll(&mut self) {
        let first = !self.loaded;
        match &mut self.body {
            Body::Steps(r, trace) => {
                if let Some((t, err)) = r.take() {
                    (*trace, self.err, self.loaded) = (t, err, true);
                } else if r.thread.is_finished() && self.err.is_none() {
                    self.err = Some("reading it failed".into());
                }
                if first && self.loaded && self.demo_detail {
                    self.detail = trace.steps.len().checked_sub(1);
                    self.detail_top = true;
                }
            }
            Body::Output(r, out) => {
                if let Some((o, err)) = r.take() {
                    (*out, self.err, self.loaded) = (o, err, true);
                } else if r.thread.is_finished() && self.err.is_none() {
                    self.err = Some("reading it failed".into());
                }
            }
            Body::None => {}
        }
    }
}

/// The task view's height of a step row: two lines, as the log's rows
const STEP_H: f32 = crate::widgets::LOG_ROW_H;

/// One step: its mark (the tool, "asked", "said") and time, a status dot, what it was given, under it the first line
/// of what came back. Returns true when its View more was clicked.
fn step_row(ui: &mut egui::Ui, s: &cs::tasks::Step, running: bool, pal: &Palette) -> bool {
    let mut more_clicked = false;
    let (mark, mark_col) = match s.kind {
        StepKind::Prompt => ("asked".to_string(), pal.accent),
        StepKind::Text => ("said".to_string(), pal.fg_strong),
        StepKind::Tool => (s.tool.trim_start_matches("mcp__").to_string(), pal.fg_strong),
    };
    ui.allocate_ui_with_layout(vec2(ui.available_width(), STEP_H), egui::Layout::left_to_right(egui::Align::Min), |ui| {
        ui.set_min_height(STEP_H);
        ui.spacing_mut().item_spacing = vec2(8.0, 2.0);
        ui.allocate_ui_with_layout(vec2(96.0, STEP_H), egui::Layout::top_down(egui::Align::Max), |ui| {
            ui.set_width(96.0);
            ui.add(egui::Label::new(egui::RichText::new(mark).size(12.5).color(mark_col)).truncate());
            ui.label(egui::RichText::new(clock(&s.ts, true)).size(11.0).color(pal.fg_dim));
        });
        let (dot, dot_resp) = ui.allocate_exact_size(vec2(10.0, 16.0), Sense::hover());
        let status = match s.kind {
            StepKind::Prompt => Some((pal.accent, "What the agent was asked", true)),
            StepKind::Text => None,
            StepKind::Tool if s.error => Some((pal.danger, "Failed", true)),
            StepKind::Tool if s.out.is_some() => Some((pal.fg_muted, "Done", true)),
            StepKind::Tool if running => Some((pal.bg_work, "Running", false)),
            StepKind::Tool => Some((pal.fg_dim, "No result", false)),
        };
        if let Some((c, what, filled)) = status {
            crate::widgets::log_dot(ui, dot, c, filled);
            dot_resp.on_hover_text(what);
        }
        let out_first = s.out.as_deref().map(cs::log::first_line).filter(|l| !l.is_empty());
        let multi = |t: &str| t.lines().filter(|l| !l.trim().is_empty()).nth(1).is_some() || t.chars().count() > 100;
        let more = multi(&s.full) || s.out.as_deref().is_some_and(|o| !o.trim().is_empty());
        let w = ui.available_width() - if more { 76.0 } else { 0.0 };
        ui.allocate_ui_with_layout(vec2(w, STEP_H), egui::Layout::top_down(egui::Align::Min), |ui| {
            ui.set_width(w);
            let col = if s.kind == StepKind::Text { pal.fg_strong } else { pal.fg };
            let text = egui::RichText::new(&s.line).size(12.5).color(col);
            ui.add(egui::Label::new(if s.tool == "Bash" && !s.line.contains(' ') { text.monospace() } else { text }).truncate());
            if let Some(line) = out_first {
                let c = if s.error { pal.danger } else { pal.fg_muted };
                ui.add(egui::Label::new(egui::RichText::new(format!("→ {line}")).size(12.0).color(c)).truncate());
            }
        });
        if more {
            let link = egui::Label::new(egui::RichText::new("View more").size(12.0).color(pal.accent)).sense(Sense::click());
            more_clicked = ui.add(link).on_hover_cursor(egui::CursorIcon::PointingHand).clicked();
        }
    });
    more_clicked
}

/// The task view, in place of its tab's terminal: what the task is (kind, title, status, model, times), then an
/// agent's steps (following its transcript; View more shows one whole) or a shell's or a monitor's output (its file's
/// end, following it). `task`: its newest state (None: gone from the list, as after a /clear). Returns true when it
/// closes: Close, or Esc as the log closes (widgets::esc_release).
pub fn pane(ui: &mut egui::Ui, v: &mut TaskView, task: Option<&Task>, status: Status, tab_title: &str, pal: &Palette, esc_free: bool) -> bool {
    if let Some(t) = task {
        v.follow(t, ui.ctx());
    }
    v.poll();
    let free = esc_free && v.detail.is_none();
    let mut close = crate::widgets::esc_release(ui, &mut v.esc_armed, free);
    let Some(t) = task else {
        ui.label(egui::RichText::new("This task is no longer in the session's list").color(pal.fg_muted));
        close |= ui.add(crate::widgets::plain(pal, "Close")).clicked();
        return close;
    };
    // what it is
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(kind_name(t.kind)).size(15.0).color(pal.fg_muted));
        ui.add(egui::Label::new(egui::RichText::new(&t.title).size(15.0).color(pal.fg_strong)).truncate());
    });
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let col = status_color(status, pal);
        egui::Frame::new().fill(alpha(col, 0.14)).stroke(Stroke::new(1.0, alpha(col, 0.6))).corner_radius(9).inner_margin(egui::Margin::symmetric(8, 1)).show(ui, |ui| {
            ui.label(egui::RichText::new(status.label()).size(11.5).color(col));
        });
        let mut parts = vec![];
        if t.kind == Kind::Agent && !t.detail.is_empty() {
            parts.push(t.detail.clone());
        }
        let model = match (&v.body, &t.model) {
            (Body::Steps(_, tr), _) if tr.model.is_some() => tr.model.clone(),
            (_, m) => m.clone(),
        };
        if let Some(m) = model {
            parts.push(m);
        }
        if let Some(n) = t.tokens {
            parts.push(format!("{} tokens", cs::tokens_short(n)));
        }
        if !t.started.is_empty() {
            parts.push(format!("started {}", clock(&t.started, false)));
        }
        if let Some(d) = duration(t, status) {
            parts.push(if status == Status::Running { format!("running for {d}") } else { format!("ran {d}") });
        }
        parts.push(format!("request #{} of “{tab_title}”", t.request));
        ui.label(egui::RichText::new(parts.join(" · ")).size(12.0).color(pal.fg_muted));
    });
    if matches!(t.kind, Kind::Shell | Kind::Monitor) && !t.detail.is_empty() {
        ui.add_space(4.0);
        egui::Frame::new().fill(pal.bg_side).corner_radius(6).inner_margin(8).show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::ScrollArea::vertical().id_salt("task-cmd").max_height(66.0).show(ui, |ui| {
                ui.add(egui::Label::new(egui::RichText::new(&t.detail).monospace().size(12.0).color(pal.fg)).wrap().selectable(true));
            });
        });
    }
    if let Some(sm) = t.summary.as_deref().filter(|_| status != Status::Running) {
        ui.add(egui::Label::new(egui::RichText::new(sm).size(12.0).color(status_color(status, pal))).truncate());
    }
    if let Some(err) = &v.err {
        ui.label(egui::RichText::new(err).size(12.0).color(pal.danger));
    }
    ui.add_space(6.0);
    let gap = 8.0;
    let room = ui.available_height() - 34.0;
    let mut clicked = None;
    match &v.body {
        Body::None => {
            let say = match (t.kind, status) {
                (Kind::Agent, Status::Running) => "Starting…".to_string(),
                _ => "Claude Code named no file to read for it".to_string(),
            };
            ui.allocate_ui(vec2(ui.available_width(), room), |ui| {
                ui.set_min_height(room);
                ui.label(egui::RichText::new(say).size(12.5).color(pal.fg_dim));
                if let Some(r) = &t.result {
                    egui::ScrollArea::vertical().id_salt("task-result").auto_shrink([false, false]).show(ui, |ui| {
                        ui.add(egui::Label::new(egui::RichText::new(r).size(12.5).color(pal.fg)).wrap().selectable(true));
                    });
                }
            });
        }
        Body::Steps(_, trace) => {
            let n = trace.steps.len();
            let mut area = egui::ScrollArea::vertical().id_salt("task-steps").max_height(room).stick_to_bottom(true).auto_shrink([false, false]);
            if v.to_end && v.loaded && n > 0 {
                area = area.vertical_scroll_offset(n as f32 * (STEP_H + gap));
                v.to_end = false;
            }
            ui.spacing_mut().item_spacing.y = gap;
            if v.loaded && n == 0 {
                ui.allocate_ui(vec2(ui.available_width(), room), |ui| {
                    ui.set_min_height(room);
                    ui.label(egui::RichText::new("Nothing in its transcript yet").size(12.5).color(pal.fg_dim));
                });
            } else {
                // the last tool call without a result runs while the agent does
                let running = status == Status::Running;
                area.show_rows(ui, STEP_H, n, |ui, range| {
                    for i in range {
                        if step_row(ui, &trace.steps[i], running, pal) {
                            clicked = Some(i);
                        }
                    }
                });
            }
        }
        Body::Output(_, out) => {
            ui.allocate_ui(vec2(ui.available_width(), room), |ui| {
                ui.set_min_height(room);
                if out.cut {
                    ui.label(egui::RichText::new(format!("… its start is left out: the file is {:.1} MB, this is its end", out.size as f64 / 1e6)).size(11.5).color(pal.fg_dim));
                }
                if v.loaded && out.text.trim().is_empty() {
                    ui.label(egui::RichText::new("No output yet").size(12.5).color(pal.fg_dim));
                }
                egui::Frame::new().fill(pal.term_bg).corner_radius(6).inner_margin(8).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    egui::ScrollArea::vertical().id_salt("task-output").stick_to_bottom(true).auto_shrink([false, false]).show(ui, |ui| {
                        ui.add(egui::Label::new(egui::RichText::new(out.text.trim_end()).monospace().size(12.0).color(pal.fg)).wrap().selectable(true));
                    });
                });
            });
        }
    }
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        if let Some(f) = &v.file {
            if ui.button("Copy path").on_hover_text(cs::tilde(f)).clicked() {
                ui.ctx().copy_text(f.clone());
            }
            ui.add(egui::Label::new(egui::RichText::new(cs::tilde(f)).size(11.5).color(pal.fg_dim)).truncate());
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            close |= ui.add(crate::widgets::plain(pal, "Close")).on_hover_text("Back to the terminal (Esc)").clicked();
        });
    });
    if let Some(i) = clicked {
        (v.detail, v.detail_top) = (Some(i), true);
    }
    close
}

/// "View more" on a step: what it was given and what came back, whole and selectable, in a popup over the task view.
/// Esc, Close or a click beside it closes it.
pub fn popup(ctx: &egui::Context, v: &mut TaskView, pal: &Palette) {
    let top = std::mem::take(&mut v.detail_top);
    let Body::Steps(_, trace) = &v.body else { return };
    let Some(s) = v.detail.and_then(|i| trace.steps.get(i)) else { return };
    let screen = ctx.content_rect();
    let (w, h) = ((screen.width() - 120.0).clamp(320.0, 860.0), (screen.height() - 140.0).clamp(220.0, 720.0));
    let mut close = false;
    let resp = egui::Modal::new(egui::Id::unique("task-step")).show(ctx, |ui| {
        ui.set_width(w);
        ui.horizontal(|ui| {
            let mark = match s.kind {
                StepKind::Prompt => "asked",
                StepKind::Text => "said",
                StepKind::Tool => s.tool.as_str(),
            };
            ui.label(egui::RichText::new(mark).size(14.0).color(pal.fg_strong));
            ui.label(egui::RichText::new(clock(&s.ts, true)).size(12.0).color(pal.fg_muted));
        });
        ui.add_space(6.0);
        let mut area = egui::ScrollArea::vertical().max_height(h - 80.0).auto_shrink([false, true]);
        if top {
            area = area.vertical_scroll_offset(0.0);
            v.md = Default::default();
        }
        area.show(ui, |ui| {
            if s.kind == StepKind::Tool {
                ui.add(egui::Label::new(egui::RichText::new(&s.full).size(12.5).color(pal.fg_strong).monospace()).wrap().selectable(true));
            } else {
                v.md.reply(ui, "step", &s.full, 13.0, pal);
            }
            if let Some(out) = &s.out {
                ui.add_space(10.0);
                egui::Frame::new().fill(pal.bg_side).corner_radius(6).inner_margin(10).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let c = if s.error { pal.danger } else { pal.fg };
                    ui.add(egui::Label::new(egui::RichText::new(out).monospace().size(12.0).color(c)).wrap().selectable(true));
                });
            }
        });
        ui.add_space(8.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            close = ui.add(crate::widgets::plain(pal, "Close")).clicked();
            if ui.add(crate::widgets::plain(pal, "Copy")).on_hover_text(if s.out.is_some() { "What it was given, then what came back" } else { "The text as it was written" }).clicked() {
                ui.ctx().copy_text(s.out.as_ref().map_or(s.full.clone(), |o| format!("{}\n\n{o}", s.full)));
            }
        });
    });
    if close || resp.should_close() {
        v.detail = None;
    }
}

// ---------------------------------------------------------------- demo (screenshots)

/// Demo tasks for a demo tab (`k`: which of the four looks), with files of their own under the temp dir for the view.
pub fn demo_list(k: usize) -> List {
    let dir = std::env::temp_dir().join(format!("csa-demo-tasks-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let now = jiff::Timestamp::now();
    let at = |mins: i64| (now - jiff::SignedDuration::from_secs(mins * 60 + 7)).to_string();
    let task = |kind, id: &str, title: &str, detail: &str, started: String, ended: Option<String>, status, request| Task {
        kind,
        id: id.into(),
        tool_use: format!("toolu_{id}"),
        title: title.into(),
        detail: detail.into(),
        model: (kind == Kind::Agent).then(|| "claude-sonnet-5-5".into()),
        tokens: (kind == Kind::Agent).then(|| 21_400 * (2 + title.len() as u64 % 5)),
        request,
        started,
        ended,
        status,
        summary: None,
        result: None,
        output: None,
        parent: None,
    };
    let agent_file = dir.join("agent-review.jsonl");
    let steps = [
        format!(r#"{{"type":"user","timestamp":"{}","message":{{"role":"user","content":"Review the diff on this branch for correctness bugs: src/app.rs and cs/src/tasks.rs. Report each with a failing input."}}}}"#, at(6)),
        format!(r#"{{"type":"assistant","timestamp":"{}","message":{{"model":"claude-sonnet-5-5","content":[{{"type":"text","text":"Reading the diff first."}},{{"type":"tool_use","id":"t1","name":"Bash","input":{{"command":"git diff master --stat","description":"List the changed files"}}}}]}}}}"#, at(6)),
        format!(r#"{{"type":"user","timestamp":"{}","message":{{"role":"user","content":[{{"tool_use_id":"t1","type":"tool_result","content":" src/app.rs        | 212 +++++---\n cs/src/tasks.rs   | 640 ++++++++++\n 2 files changed"}}]}}}}"#, at(5)),
        format!(r#"{{"type":"assistant","timestamp":"{}","message":{{"model":"claude-sonnet-5-5","content":[{{"type":"tool_use","id":"t2","name":"Read","input":{{"file_path":"{}/Desktop/claude-sessions/cs/src/tasks.rs"}}}}]}}}}"#, at(5), cs::home().display()),
        format!(r#"{{"type":"user","timestamp":"{}","message":{{"role":"user","content":[{{"tool_use_id":"t2","type":"tool_result","content":"//! A session's sub tasks…"}}]}}}}"#, at(4)),
        format!(r#"{{"type":"assistant","timestamp":"{}","message":{{"model":"claude-sonnet-5-5","content":[{{"type":"tool_use","id":"t3","name":"Grep","input":{{"pattern":"fn notification","path":"cs/src"}}}}]}}}}"#, at(3)),
        format!(r#"{{"type":"user","timestamp":"{}","message":{{"role":"user","content":[{{"tool_use_id":"t3","type":"tool_result","content":"cs/src/tasks.rs:388:    fn notification(&mut self, text: &str, ts: &str, delivered: bool) -> bool {{"}}]}}}}"#, at(3)),
        format!(r#"{{"type":"assistant","timestamp":"{}","message":{{"model":"claude-sonnet-5-5","content":[{{"type":"text","text":"One finding so far: a notification for a task started in another file makes a task only once delivered.\n\nChecking the tests next."}},{{"type":"tool_use","id":"t4","name":"Bash","input":{{"command":"cargo test --release -p cs tasks","description":"Run the task parser tests"}}}}]}}}}"#, at(1)),
    ];
    let _ = std::fs::write(&agent_file, steps.join("\n") + "\n");
    let shell_out = dir.join("train.output");
    let log: String = (1..=18).map(|e| format!("epoch {e:>2}/40  loss {:.4}  val {:.4}  lr 3e-4\n", 1.9 / (e as f64).sqrt(), 2.0 / (e as f64).sqrt() + 0.05)).collect();
    let _ = std::fs::write(&shell_out, format!("Loading 48,210 images from data/train…\n\x1b[32mok\x1b[0m\n{log}epoch 19/40  42%|████▏     | 211/502"));
    let mut tasks = match k {
        0 => vec![
            task(Kind::Agent, "review", "Review the diff for correctness bugs", "Explore", at(6), None, Status::Running, 3),
            task(Kind::Agent, "docs", "Check the README against the code", "general-purpose", at(6), None, Status::Running, 3),
            task(Kind::Shell, "bench", "Benchmark the parser on the big transcript", "cargo test --release -p cs real_transcript -- --ignored --nocapture", at(9), Some(at(8)), Status::Done, 3),
            task(Kind::Agent, "old", "Survey Claude Code's task files", "Explore", at(80), Some(at(71)), Status::Done, 2),
        ],
        1 => vec![task(Kind::Shell, "train", "Train the model, 40 epochs", "python train.py --epochs 40 --data data/train", at(14), None, Status::Running, 5)],
        2 => vec![
            task(Kind::Agent, "a1", "Review the diff", "Explore", at(3), None, Status::Running, 7),
            task(Kind::Agent, "a2", "Check the docs", "general-purpose", at(3), None, Status::Running, 7),
            task(Kind::Workflow, "w1", "Review changed files, verify each finding", "review-changes", at(2), None, Status::Running, 7),
            task(Kind::Monitor, "m1", "wait for the dev server's ready line", "tail -f /tmp/dev.log | grep --line-buffered ready", at(12), Some(at(10)), Status::Failed, 7),
        ],
        _ => vec![],
    };
    for t in tasks.iter_mut() {
        match t.id.as_str() {
            "review" => t.output = Some(agent_file.to_string_lossy().into()),
            "train" => t.output = Some(shell_out.to_string_lossy().into()),
            "bench" => t.summary = Some("Background command \"Benchmark the parser on the big transcript\" completed (exit code 0)".into()),
            "m1" => t.summary = Some("Monitor \"wait for the dev server's ready line\" failed: timed out after 2m".into()),
            _ => {}
        }
    }
    if k == 0 {
        let mut nested = task(Kind::Agent, "fork", "Survey the transcript format", "fork", at(4), None, Status::Running, 3);
        nested.parent = Some("review".into());
        tasks.insert(1, nested);
    }
    let requests = match k {
        0 => 3,
        1 => 5,
        2 => 7,
        _ => 1,
    };
    List { tasks, requests }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_has_the_date_on_earlier_days_only() {
        let shape = |s: String| s.replace(|c: char| c.is_ascii_digit(), "9");
        let now = jiff::Timestamp::now().to_string();
        assert_eq!((shape(clock(&now, true)), shape(clock(&now, false))), ("99:99:99".into(), "99:99".into()));
        assert_eq!(shape(clock("2026-01-02T03:04:05.678Z", true)), "99/99 99:99");
        assert_eq!(clock("not a time", true), "");
    }

    /// As the log: Esc goes to the View more popup first, and closes the view on its release, never on a press (its
    /// repeats would reach the terminal back in its place).
    #[test]
    fn esc_closes_the_popup_then_the_task() {
        let list = demo_list(0);
        let task = list.tasks.iter().find(|t| t.id == "review").unwrap().clone();
        let mut v = TaskView::new(1, "/nonexistent/session.jsonl".into(), task.tool_use.clone(), false);
        let (ctx, pal) = (egui::Context::default(), Palette::default());
        let esc = |pressed| egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed, repeat: false, modifiers: Default::default() };
        let frame = |v: &mut TaskView, events: Vec<egui::Event>| {
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1200.0, 800.0))), events, ..Default::default() };
            let mut closed = false;
            ctx.run_ui(input, |ui| {
                closed = pane(ui, v, Some(&task), Status::Running, "t", &pal, true);
                popup(ui.ctx(), v, &pal);
            })
            .textures_delta
            .clear();
            closed
        };
        let t = std::time::Instant::now();
        while !v.loaded {
            assert!(t.elapsed() < Duration::from_secs(5), "the agent's steps never came");
            frame(&mut v, vec![]);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(matches!(&v.body, Body::Steps(_, tr) if tr.steps.len() == 7), "the demo agent's steps: asked, said, Bash, Read, Grep, said, Bash");
        (v.detail, v.detail_top) = (Some(0), true);
        frame(&mut v, vec![]);
        assert!(!frame(&mut v, vec![esc(true)]), "Esc for the popup closed the view under it");
        assert!(v.detail.is_none(), "Esc left the popup open");
        assert!(!frame(&mut v, vec![esc(false)]), "the popup's Esc, released, closed the view");
        assert!(!frame(&mut v, vec![esc(true)]), "the view closed with Esc still down");
        assert!(frame(&mut v, vec![esc(false)]), "Esc with nothing open, released, left the view open");
        v.stop();
    }

    #[test]
    fn spans() {
        assert_eq!((span(45_000), span(192_000), span(3_840_000)), ("45s".into(), "3m 12s".into(), "1h 4m".into()));
    }
}
