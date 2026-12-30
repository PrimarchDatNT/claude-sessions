//! What `apply` does with each Act, on an app of their own (`t`).
mod accounts;
mod git_window;
mod pages;
mod sessions;
mod tool_windows;

use crate::app::App;
use crate::app::act::Act;
use crate::app::keys::MAC;
use crate::app::model::Model;
use crate::app::outside::Outside;
use crate::app::saved::UiPrefs;
use crate::app::tab::Tool;
use crate::app::view::View;
use crate::git;
use crate::theme;
use cs::Info;
use eframe::egui::{self, Key, Modifiers, Rect, vec2};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// ⌘ on macOS, Ctrl+Shift elsewhere (hit)
const APP: Modifiers = if MAC { Modifiers::MAC_CMD } else { Modifiers { alt: false, ctrl: true, shift: true, mac_cmd: false, command: true } };

struct T {
    app: App,
    ctx: egui::Context,
    root: PathBuf,
}

impl Drop for T {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn t(name: &str) -> T {
    let root = std::env::temp_dir().join(format!("csa-acts-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let places = cs::trash::Places { claude: root.join("claude"), trash: root.join("trash") };
    let proj = places.claude.join("projects").join("-work");
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::create_dir_all(root.join("work")).unwrap();
    let ctx = egui::Context::default();
    let mut app = App { m: Model::new(&ctx, None, Outside::test(places), false, false), v: View::new(UiPrefs::default(), None, false), shot: None };
    app.m.claude = "claude".into();
    app.m.sessions = ["s-alpha", "s-beta"]
        .map(|id| {
            let path = proj.join(format!("{id}.jsonl"));
            std::fs::write(&path, "{}\n").unwrap();
            let title = id.trim_start_matches("s-").to_string();
            Info { id: id.into(), path: path.to_string_lossy().into(), cwd: Some(root.join("work").to_string_lossy().into()), name: Some(title), ..Default::default() }
        })
        .into();
    T { app, ctx, root }
}

impl T {
    /// The Acts applied as after a frame; what that frame asked of the window (Close, Focus…).
    fn apply(&mut self, acts: Vec<Act>) -> Vec<egui::ViewportCommand> {
        self.ctx.begin_pass(egui::RawInput::default());
        self.app.apply(&self.ctx, acts);
        let mut out = self.ctx.end_pass();
        out.textures_delta.clear(); // a debug build panics on unapplied deltas
        out.viewport_output.get(&egui::ViewportId::ROOT).map(|v| v.commands.clone()).unwrap_or_default()
    }

    /// One tick, as after a frame (the exited tabs removed, the reopening ones resumed).
    fn tick(&mut self) {
        self.ctx.begin_pass(egui::RawInput::default());
        self.app.tick(&self.ctx);
        self.ctx.end_pass().textures_delta.clear(); // as in apply: a first pass's font textures, unapplied
    }

    /// One frame drawn, with these keys pressed, and its Acts applied.
    fn frame(&mut self, keys: &[(Modifiers, Key)]) {
        if self.app.m.font.is_none() {
            self.app.m.font = Some("monospace".into());
            theme::install_fonts(&self.ctx, None);
        }
        let events = keys.iter().map(|&(modifiers, key)| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }).collect();
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1200.0, 900.0))), events, focused: true, ..Default::default() };
        let mut out = self.ctx.run_ui(input, |ui| self.app.draw(ui));
        out.textures_delta.clear();
    }

    /// Claude's hook with this input, run in tab `i` at `ms`, as the app reads it.
    fn hook(&mut self, i: usize, ms: u64, input: serde_json::Value) {
        let events = self.root.join("events.jsonl");
        std::fs::write(&events, "").unwrap();
        self.app.m.tail = crate::hooks::Tail::open(events.clone(), None, false);
        if let Some(ev) = crate::hooks::event(self.app.m.tabs[i].id, ms, &input) {
            std::fs::write(&events, serde_json::to_string(&ev).unwrap() + "\n").unwrap();
        }
        self.ctx.begin_pass(egui::RawInput::default());
        self.app.hook_events(&self.ctx);
        self.ctx.end_pass().textures_delta.clear();
    }

    fn work(&self) -> String {
        self.root.join("work").to_string_lossy().into()
    }

    /// A new tab (Act::Open), on that session; its index.
    fn tab(&mut self, session: Option<&str>) -> usize {
        let n = self.app.m.tabs.len();
        self.apply(vec![Act::Open(self.work(), session.map(String::from))]);
        assert_eq!(self.app.m.tabs.len(), n + 1, "no tab opened");
        n
    }

    fn started(&self) -> &[String] {
        self.app.m.out.started.as_deref().unwrap()
    }

    fn toast(&self) -> String {
        self.app.v.toast.as_ref().map(|(m, _)| m.clone()).unwrap_or_default()
    }

    /// The session's transcript is where Claude Code keeps it.
    fn kept(&self, id: &str) -> bool {
        self.app.m.out.places.claude.join(format!("projects/-work/{id}.jsonl")).exists()
    }

    fn trashed(&self) -> Vec<cs::trash::Entry> {
        cs::trash::list(&self.app.m.out.places)
    }
}

/// The user's tabs have the same ids as a test's, and their hooks fire while the tests run.
#[test]
fn a_test_reads_neither_the_users_hooks_nor_sessions() {
    let mut t = t("own-events");
    assert!(t.app.m.out.events.starts_with(&t.root) && !t.app.m.out.scans);
    let i = t.tab(Some("s-alpha"));
    for _ in 0..3 {
        t.tick();
    }
    assert!(t.app.m.scanning.get().is_none());
    assert_eq!((t.app.m.sessions.len(), t.app.m.tabs[i].session.as_deref()), (2, Some("s-alpha")));
}

fn closes(cmds: &[egui::ViewportCommand]) -> bool {
    cmds.iter().any(|c| matches!(c, egui::ViewportCommand::Close))
}

fn eventually(mut f: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

/// Tab `i`'s tool windows: Git, Terminal, and the maximized one.
fn open(t: &T, i: usize) -> (bool, bool, Option<Tool>) {
    let w = t.app.m.tabs[i].tools;
    (w.git, w.terminal, w.max)
}

use crate::git::tests::{Repo, repo};
use crate::git::Data;

/// A repo of the test's own with two commits, and a tab whose Git window shows it.
fn git_tab(t: &mut T, name: &str) -> (usize, Repo) {
    let r = repo(name);
    r.write("a.txt", "one\n");
    r.commit("first");
    r.write("a.txt", "two\n");
    r.commit("second");
    let i = t.tab(Some("s-alpha"));
    let id = t.app.m.tabs[i].id;
    t.apply(vec![Act::Tool(id, Tool::Git, true)]);
    let root = r.root();
    let log = crate::git::tests::on(move |b| git::log(b, &root).unwrap());
    t.app.m.git.data = Data { tab: id, repos: vec![r.root()], root: Some(r.root()), branch: log.branch.clone(), log: Some(std::sync::Arc::new(log)), ..Default::default() };
    (i, r)
}

/// A key pressed and released, in the app drawn.
fn press(t: &mut T, key: Key) {
    for pressed in [true, false] {
        let events = vec![egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE }];
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1200.0, 900.0))), events, focused: true, ..Default::default() };
        t.ctx.clone().run_ui(input, |ui| t.app.draw(ui)).textures_delta.clear();
    }
}

/// A tab with `n` shells side by side; their ids.
fn shells(t: &mut T, n: usize) -> (usize, Vec<u64>) {
    let i = t.tab(Some("s-alpha"));
    let id = t.app.m.tabs[i].id;
    t.apply(vec![Act::Tool(id, Tool::Terminal, true)]);
    for _ in 1..n {
        let last = t.app.m.tabs[i].shells.panes().last().unwrap().id;
        t.apply(vec![Act::ShellSplit(last, false)]);
    }
    let ids: Vec<u64> = t.app.m.tabs[i].shells.panes().iter().map(|p| p.id).collect();
    assert_eq!(ids.len(), n);
    (i, ids)
}

/// A frame with these events; the texts it drew.
fn draw(t: &mut T, events: Vec<egui::Event>) -> Vec<(String, Rect)> {
    fn texts(s: &egui::Shape, to: &mut Vec<(String, Rect)>) {
        match s {
            egui::Shape::Text(t) => to.push((t.galley.job.text.to_string(), t.visual_bounding_rect())),
            egui::Shape::Vec(v) => v.iter().for_each(|s| texts(s, to)),
            _ => {}
        }
    }
    let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1200.0, 900.0))), events, focused: true, ..Default::default() };
    let mut out = t.ctx.clone().run_ui(input, |ui| t.app.draw(ui));
    out.textures_delta.clear();
    let mut all = vec![];
    out.shapes.iter().for_each(|s| texts(&s.shape, &mut all));
    all
}

/// Where the lowest text of that name is drawn: the status bar's, if it has one.
fn lowest(t: &mut T, name: &str) -> egui::Pos2 {
    let all = draw(t, vec![]);
    all.iter().filter(|x| x.0 == name).map(|x| x.1.center()).max_by(|a, b| a.y.total_cmp(&b.y)).unwrap_or_else(|| panic!("{name} isn't drawn"))
}

fn drag(t: &mut T, from: egui::Pos2, to: egui::Pos2) {
    let button = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    for e in [vec![egui::Event::PointerMoved(from)], vec![button(from, true)], vec![egui::Event::PointerMoved(to)], vec![button(to, false)], vec![]] {
        draw(t, e);
    }
}
