//! Rules in CLAUDE.md that the compiler doesn't check, read from the sources.
use crate::app::keys::{drop_idle_preedits, whole_notches};
use eframe::egui;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Top-level fns of a source file: name → its lines (from "fn name" to the next "}"), with line numbers.
fn free_fns(src: &str) -> HashMap<String, Vec<(usize, &str)>> {
    let mut fns: HashMap<String, Vec<(usize, &str)>> = HashMap::new();
    let mut cur: Option<String> = None;
    for (n, l) in src.lines().enumerate() {
        if let Some(name) = fn_at(l, "") {
            cur = Some(name);
        }
        if let Some(name) = &cur {
            fns.entry(name.clone()).or_default().push((n + 1, l));
        }
        if l == "}" {
            cur = None;
        }
    }
    fns
}

/// The line without its indent and without who may use what it starts.
fn bare(l: &str) -> &str {
    let l = l.trim_start();
    l.strip_prefix("pub").filter(|r| r.starts_with([' ', '('])).map_or(l, |r| r.strip_prefix('(').and_then(|r| r.split_once(')')).map_or(r, |(_, r)| r).trim_start())
}

/// The name of the fn that starts on this line, indented so, whoever may call it.
fn fn_at(l: &str, indent: &str) -> Option<String> {
    let l = l.strip_prefix(indent).filter(|l| !l.starts_with(' '))?;
    Some(bare(l).strip_prefix("fn ")?.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect())
}

/// The source files under `src/`: path, text.
fn all_sources() -> Vec<(String, String)> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()) {
            if e.is_dir() {
                walk(&e, out);
            } else if e.extension().is_some_and(|x| x == "rs") {
                out.push(e);
            }
        }
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut all = vec![];
    walk(&root.join("src"), &mut all);
    all.sort();
    let named = all.into_iter().map(|p| (p.strip_prefix(root).unwrap().to_string_lossy().into_owned(), std::fs::read_to_string(&p).unwrap()));
    named.collect()
}

/// Those that aren't tests.
fn sources() -> Vec<(String, String)> {
    all_sources().into_iter().filter(|(p, _)| !p.contains("tests")).collect()
}

/// The files of the window itself.
fn window() -> Vec<(String, String)> {
    sources().into_iter().filter(|(p, _)| p.starts_with("src/app/")).collect()
}

/// The lines of each top-level block of these files that starts with `head`, up to its "}": the file, the line's number,
/// the line.
fn blocks<'a>(files: &'a [(String, String)], head: &str) -> Vec<(&'a str, usize, &'a str)> {
    let mut out = vec![];
    for (path, src) in files {
        let lines: Vec<(&str, usize, &str)> = src.lines().enumerate().map(|(n, l)| (path.as_str(), n + 1, l)).collect();
        for i in (0..lines.len()).filter(|&i| !lines[i].2.starts_with(' ') && bare(lines[i].2) == head) {
            out.extend(lines[i..].iter().take_while(|(_, _, l)| *l != "}").copied());
        }
    }
    assert!(!out.is_empty(), "no `{head}`: update this test");
    out
}

/// A file, or (`src/term/`) those of a folder.
fn file(path: &str) -> Vec<(String, String)> {
    let all: Vec<_> = sources().into_iter().filter(|(p, _)| p == path || path.ends_with('/') && p.starts_with(path)).collect();
    assert!(!all.is_empty(), "no {path}: update this test");
    all
}

/// Drawing only records what the person did, as an Act; `apply` (after the frame is drawn) and `tick` change the
/// tabs, the sessions' files, processes and pins. The compiler holds most of it: the drawing is `impl Draw`, which
/// holds the Model shared, and what changes through a shared reference takes `&mut` anyway or sits in `Owned`
/// (the_model_changes_only_through_mut). This test keeps Draw so (its model shared, the panels and dialogs in
/// it) and looks for what no reference is needed for: the trash, a kill, a launch, the keeper, the Acts' own
/// methods. It reads Draw, View and Model, App::draw with the App methods it calls (`apply` excluded), the
/// free fns they call (the log's list and popup), and the task view and the All icons tab.
#[test]
fn drawing_only_records_acts() {
    let app = window();
    assert_eq!(
        blocks(&app, "struct Draw<'a> {").iter().skip(1).map(|(_, _, l)| bare(l)).collect::<Vec<_>>(),
        ["m: &'a Model,", "v: &'a mut View,"],
        "Draw holds the model shared (m: &'a Model), so the compiler stops drawing that changes it"
    );
    let draw = blocks(&app, "impl Draw<'_> {");
    for f in ["tree", "rail", "icon_picker", "cleanup_dialog", "confirm_dialogs", "new_dialog", "status_bar", "shortcuts", "tool_header", "tool_edge", "tools_edge", "git_repo", "git_window", "processes", "branch_chip", "token_chip", "token_menu", "add_dialog", "keyboard"] {
        assert!(draw.iter().any(|(_, _, l)| fn_at(l, "    ").as_deref() == Some(f)), "{f} isn't drawn in impl Draw any more");
    }
    // App's methods: from "    fn name" to the next "    }" (impl blocks are indented 4)
    let mut methods: HashMap<String, Vec<(&str, usize, &str)>> = HashMap::new();
    let mut cur: Option<String> = None;
    for (path, n, l) in app.iter().flat_map(|(p, s)| s.lines().enumerate().map(move |(n, l)| (p.as_str(), n, l))) {
        if let Some(name) = fn_at(l, "    ") {
            cur = Some(name);
        }
        if let Some(name) = &cur {
            methods.entry(name.clone()).or_default().push((path, n + 1, l));
        }
        if l == "    }" {
            cur = None;
        }
    }
    // the names called on a line: `self.name(` (methods) and `name(` / `path::name(` (free fns)
    let calls = |l: &str, on_self: bool| -> Vec<String> {
        let b = l.as_bytes();
        let mut v = vec![];
        let mut i = 0;
        while i < b.len() {
            if b[i].is_ascii_alphabetic() || b[i] == b'_' {
                let start = i;
                while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                    i += 1;
                }
                let called = i < b.len() && b[i] == b'(';
                let after_self = start >= 5 && &b[start - 5..start] == b"self.";
                let method = start >= 1 && b[start - 1] == b'.';
                if called && (if on_self { after_self } else { !method }) {
                    v.push(l[start..i].to_string());
                }
            } else {
                i += 1;
            }
        }
        v
    };
    // App::draw and the App methods it calls
    let mut seen: HashSet<String> = HashSet::new();
    let mut todo = vec!["draw".to_string()];
    while let Some(f) = todo.pop() {
        if f == "apply" || !seen.insert(f.clone()) {
            continue;
        }
        for (_, _, l) in methods.get(&f).into_iter().flatten() {
            todo.extend(calls(l, true));
        }
    }
    assert!(["d", "term_panel", "tool_window", "shells_panel", "beside_strip"].iter().all(|f| seen.contains(*f)), "App::draw no longer lends Draw the model (fn d) or draws the terminals (term_panel, shells_panel): update this test");
    let icon_grid = file("src/icon_grid.rs");
    // what is drawn, its file, the line's number, the line
    let mut read: Vec<(String, &str, usize, &str)> = vec![];
    for (what, files, head) in [("Draw", &app, "impl Draw<'_> {"), ("View", &app, "impl View {"), ("Model", &app, "impl Model {"), ("AllTab", &icon_grid, "impl AllTab {")] {
        read.extend(blocks(files, head).into_iter().map(|(p, n, l)| (what.to_string(), p, n, l)));
    }
    for f in &seen {
        read.extend(methods[f].iter().map(|&(p, n, l)| (format!("App::{f}"), p, n, l)));
    }
    // src/app/ui is drawing, whatever calls it: nothing there takes the App, or the model to change it
    let ui: Vec<_> = app.iter().filter(|(p, _)| p.starts_with("src/app/ui/")).flat_map(|(p, s)| s.lines().enumerate().map(move |(n, l)| (p.as_str(), n + 1, l))).collect();
    assert!(!ui.is_empty(), "no src/app/ui: update this test");
    let takes: Vec<_> = ui.iter().filter(|(_, _, l)| ["impl App", "&mut App", "&mut Model"].iter().any(|t| l.contains(t))).map(|(p, n, l)| format!("{p}:{n}: {}", l.trim())).collect();
    assert!(takes.is_empty(), "src/app/ui only draws (impl Draw): what changes the model goes in src/app, set going by an Act:\n{}", takes.join("\n"));
    read.extend(ui.into_iter().map(|(p, n, l)| ("src/app/ui".to_string(), p, n, l)));
    // the free fns all that calls, in the files that draw
    let all = sources();
    let draws = |p: &str| ["src/app/", "src/gitui/"].iter().any(|d| p.starts_with(d)) || ["subtasks", "toolwin", "beside", "page", "widgets"].iter().any(|f| p == format!("src/{f}.rs"));
    let free: Vec<_> = all.iter().filter(|(p, _)| draws(p)).map(|(p, s)| (p.as_str(), free_fns(s))).collect();
    let mut todo: Vec<String> = read.iter().flat_map(|(_, _, _, l)| calls(l, false)).collect();
    let mut seen_free: HashSet<String> = HashSet::new();
    while let Some(f) = todo.pop() {
        if !seen_free.insert(f.clone()) {
            continue;
        }
        for (file, fns) in &free {
            for &(n, l) in fns.get(&f).into_iter().flatten() {
                read.push((format!("fn {f}"), file, n, l));
                todo.extend(calls(l, false));
            }
        }
    }
    for f in ["log_list", "log_detail", "pane", "popup", "window", "history", "local", "diff_pane", "strip"] {
        assert!(seen_free.contains(f), "the log, the Git window or the task view isn't drawn by {f} any more: update this test");
    }
    let effects = [
        ("self.open(", "push Act::Open"),
        ("self.close(", "push Act::Close (asks first) or Act::CloseNow"),
        ("self.trash(", "push Act::Trash or Act::DeleteNow"),
        ("self.delete_now(", "push Act::DeleteNow"),
        ("self.restore(", "push Act::Restore or Act::Undo"),
        ("self.restart(", "push Act::Restart"),
        ("self.quit_for_real(", "push Act::Quit"),
        ("allow_quit = true", "push Act::QuitNow"),
        ("close_then_delete.push(", "push Act::DeleteNow"),
        ("icons.pin(", "push Act::Pin"),
        ("sysmon::stop(", "push Act::Kill"),
        ("cs::trash::delete(", "push Act::Trash"),
        ("cs::trash::remove(", "push Act::EmptyTrash"),
        ("cs::trash::restore(", "push Act::Restore"),
        ("cs::trash::purge(", "leave it to tick"),
        ("term::launch(", "push Act::OpenDir, Act::OpenFile or Act::EditIconRules"),
        ("PageView::new(", "push Act::Page"),
        ("last_scan =", "push Act::Rescan"),
        ("git::commit(", "push Act::Commit"),
        ("git::push(", "push Act::PushAsk (asks first)"),
        ("git::patch_set(", "push Act::PatchAsk"),
        ("git::save_new(", "push Act::PatchAsk"),
        (".in_shell = ", "push Act::Typing (fn keyboard)"),
        ("shells.focus(", "push Act::Typing (fn keyboard)"),
        ("ptyd::", "the keeper is the model's (Model::keeper): push an Act"),
    ];
    let mut found = vec![];
    for (f, path, n, l) in &read {
        for (pat, fix) in effects {
            if l.contains(pat) {
                found.push(format!("{path}:{n} ({f}, drawn every frame): {pat} → {fix}"));
            }
        }
    }
    found.sort();
    found.dedup();
    assert!(found.is_empty(), "drawing changes state; record an Act instead:\n{}", found.join("\n"));
}

/// The model changes only through `&mut`, so that Draw, which holds it shared, can't change it (CLAUDE.md). A
/// part of it that would change through a shared reference (a lock, a channel, a cell, a handle to another
/// process) is either `Owned` (only `&mut` reaches it) or a cache listed here. And the types the model holds
/// that keep a thread's or a process's handle inside: their `&self` methods are reads, listed here; a method
/// that changes anything (a terminal written to, a monitor asked for more) takes `&mut self`.
#[test]
fn the_model_changes_only_through_mut() {
    let app = window();
    // a field may hold something changed through & only as a cache: what it is
    let caches = [("kinds", "what kind of project a folder is, filled as folders are drawn")];
    let shared = ["RefCell", "Cell<", "Mutex", "RwLock", "Atomic", "Receiver", "Sender", "Arc<", "Rc<", "&'static"];
    let mut found = vec![];
    for head in ["struct Model {", "struct Tab {", "struct Pane {"] {
        for (path, n, l) in blocks(&app, head) {
            let Some((field, ty)) = bare(l).split_once(": ").filter(|(f, _)| f.chars().all(|c| c.is_ascii_lowercase() || c == '_')) else { continue };
            if shared.iter().any(|s| ty.contains(s)) && !ty.starts_with("Owned<") && !caches.iter().any(|(c, _)| *c == field) {
                found.push(format!("{path}:{n}: {head} field {field}: {ty} changes through a shared reference → wrap it in Owned<…>"));
            }
        }
    }
    // the &self methods (pub: src/app calls them) of the types the model holds that hold handles
    let reads: [(&str, &str, &[&str]); 6] = [
        ("src/git.rs", "impl Git {", &[]),
        ("src/term/", "impl Terminal {", &["snapshot", "composing", "has_text", "screen_text", "has_child", "alt_screen", "display_offset", "job", "cwd"]),
        ("src/sysmon.rs", "impl Monitor {", &["latest"]),
        // uri, for_session, candidates and all_names fill caches as they're asked
        ("src/icons.rs", "impl Icons {", &["themes", "uri", "for_session", "candidates", "pinned", "all_names"]),
        ("src/icons.rs", "impl Rules {", &["topic_hit", "topic", "names"]),
        ("src/subtasks.rs", "impl Watch {", &[]),
    ];
    for (file, head, ok) in reads {
        for (file, n, l) in blocks(&self::file(file), head) {
            // what its own module alone may call isn't the app's to call
            let seen = l.starts_with("    pub") && !l.starts_with("    pub(super) ");
            let Some(rest) = bare(l).strip_prefix("fn ").filter(|_| seen) else { continue };
            let name: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
            let shared_self = rest[name.len()..].trim_start_matches(|c| c != '(').starts_with("(&self");
            if shared_self && !ok.contains(&name.as_str()) {
                found.push(format!("{file}:{n}: {head} fn {name}(&self): if it only reads, list it in the_model_changes_only_through_mut; if it changes anything, take &mut self"));
            }
        }
    }
    assert!(found.is_empty(), "the model changes through a shared reference:\n{}", found.join("\n"));
}

#[test]
fn sources_follow_the_rules() {
    let rules = [
        (["show_", "viewport_"].concat(), "the app has one window (TRE shows one window of a desk at a time, and the main one hidden stood still): draw inside it, as the log does (log_list, log_detail)"),
        (["Blocking::", "no_window"].concat(), "this program has a window: read on a thread from cs::Blocking::spawn (see read_log)"),
    ];
    for (path, src) in sources() {
        for (pat, fix) in &rules {
            if let Some(n) = src.lines().position(|l| l.contains(pat.as_str())) {
                panic!("{path}:{}: {pat}: {fix}", n + 1);
            }
        }
    }
}

/// macOS says 0.1 of a line for a mouse's notch turned slowly: a whole one, whatever scrolls. A trackpad's way,
/// and an event that moves nothing (its end), stay as they are.
#[test]
fn a_slow_notch_is_a_whole_one() {
    let wheel = |unit, x, y| egui::Event::MouseWheel { unit, delta: egui::vec2(x, y), phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Wheel, modifiers: egui::Modifiers::NONE };
    use egui::MouseWheelUnit::{Line, Point};
    for (unit, was, is) in [(Line, (0.0, 0.1), (0.0, 1.0)), (Line, (0.0, -0.4), (0.0, -1.0)), (Line, (-0.1, 0.0), (-1.0, 0.0)), (Line, (0.0, 2.5), (0.0, 2.5)), (Line, (0.0, 0.0), (0.0, 0.0)), (Point, (0.0, 0.5), (0.0, 0.5))] {
        let mut e = vec![wheel(unit, was.0, was.1)];
        whole_notches(&mut e);
        assert_eq!(e, vec![wheel(unit, is.0, is.1)]);
    }
}

/// The Wayland loop of 82c2648: an empty preedit while nothing is composed must not reach egui.
#[test]
fn empty_preedits_are_dropped_unless_composing() {
    let events = || vec![egui::Event::Ime(egui::ImeEvent::Preedit { text: String::new(), active_range_chars: None }), egui::Event::Text("a".into())];
    let mut e = events();
    drop_idle_preedits(&mut e, false);
    assert_eq!(e, vec![egui::Event::Text("a".into())]);
    let mut e = events();
    drop_idle_preedits(&mut e, true);
    assert_eq!(e.len(), 2, "one that ends a composition goes through");
}

/// Each Act has its test in act_tests, `act_` and its name in snake case.
#[test]
fn every_act_has_a_test() {
    let app = window();
    let acts = blocks(&app, "enum Act {");
    let tests: String = all_sources().into_iter().filter(|(p, _)| p.starts_with("src/app/act_tests/")).map(|(_, s)| s).collect();
    let mut missing = vec![];
    for (_, _, l) in &acts[1..] {
        let Some(name) = l.strip_prefix("    ").filter(|n| n.starts_with(|c: char| c.is_ascii_uppercase())) else { continue };
        let name: String = name.chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
        let mut snake = String::new();
        for (k, c) in name.chars().enumerate() {
            if c.is_ascii_uppercase() && k > 0 {
                snake.push('_');
            }
            snake.push(c.to_ascii_lowercase());
        }
        if !tests.contains(&format!("\n#[test]\nfn act_{snake}() {{")) {
            missing.push(format!("Act::{name} → fn act_{snake} in mod act_tests"));
        }
    }
    assert!(missing.is_empty(), "Acts with no test of what apply does:\n{}", missing.join("\n"));
    // and they run on an app of their own (fn t): never the user's sessions, trash, tabs or pins
    for real in [format!("Outside::{}(", "user"), format!("Places::{}(", "user"), format!("App::{}(", "new"), format!("Icons::new({})", "true")] {
        assert!(!tests.contains(&real), "an Act test reaches the user's own files through {real}: use fn t");
    }
}
