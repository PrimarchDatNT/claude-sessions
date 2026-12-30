//! The tool windows and their shells.
use crate::app::act::Act;
use crate::app::act_tests::{APP, T, drag, draw, eventually, lowest, open, shells, t};
use crate::app::keys::MAC;
use crate::app::saved::Saved;
use crate::app::tab::{Tool, Tools};
use crate::tokens::Account;
use crate::toolwin;
use eframe::egui::{Key, Modifiers, pos2};

#[test]
fn tabs_json_from_before_tokens_loads() {
    let old = r#"[{"cwd":"/x","session":"s","tab":3,"sid":9,"seen":true},{"cwd":"/y","session":null}]"#;
    let saved: Vec<Saved> = serde_json::from_str(old).unwrap();
    assert_eq!((saved[0].account.clone(), saved[0].started_with.clone()), (Account::Machine, None));
    let now = Saved { cwd: "/x".into(), session: None, tab: 1, sid: None, seen: false, account: Account::Token("b".into()), started_with: Some("b".into()), started_key: Some("123456".into()), window: Default::default() };
    let back: Saved = serde_json::from_str(&serde_json::to_string(&now).unwrap()).unwrap();
    assert_eq!((back.account, back.started_with.as_deref(), back.started_key.as_deref()), (Account::Token("b".into()), Some("b"), Some("123456")));
    assert_eq!(saved[0].started_key, None, "an old file: unknown");
}

#[test]
fn act_tool() {
    let mut t = t("tool");
    let i = t.tab(Some("s-alpha"));
    let id = t.app.m.tabs[i].id;
    // the first Terminal starts a shell in the session's folder, and gets the keyboard
    t.apply(vec![Act::Tool(id, Tool::Terminal, true)]);
    assert_eq!(t.started().last().unwrap(), &format!("shell: {}", t.work()));
    assert_eq!((open(&t, i), t.app.m.tabs[i].shells.panes().len()), ((false, true, None), 1));
    t.app.m.tabs[i].shells.panes_mut()[0].term.focus_next = false;
    t.app.m.tabs[i].term.focus_next = false;
    t.app.pass_refocus(&t.ctx);
    assert!(t.app.m.tabs[i].shells.panes()[0].term.focus_next && !t.app.m.tabs[i].term.focus_next);
    // hidden and shown again: the same shell
    let n = t.started().len();
    t.apply(vec![Act::ToolMax(id, Tool::Terminal), Act::Tool(id, Tool::Terminal, false)]);
    assert_eq!((open(&t, i), t.app.m.tabs[i].shells.panes().len()), ((false, false, None), 1));
    t.app.pass_refocus(&t.ctx);
    assert!(t.app.m.tabs[i].term.focus_next, "hidden: the keyboard is Claude's again");
    t.apply(vec![Act::Tool(id, Tool::Git, true), Act::Tool(id, Tool::Terminal, true)]);
    assert_eq!((t.started().len(), t.app.m.tabs[i].shells.panes().len()), (n, 1));
    // both at once; each is hidden on its own
    assert_eq!(open(&t, i), (true, true, None));
    t.apply(vec![Act::Tool(id, Tool::Git, false)]);
    assert_eq!(open(&t, i), (false, true, None));
    assert!(t.app.m.tabs[i].in_shell, "the keyboard stays in the shell");
    // another session has its own
    let b = t.tab(None);
    assert_eq!((open(&t, b), t.app.m.tabs[b].shells.is_empty()), ((false, false, None), true));
    // a shell that can't start: said, and no empty window
    t.app.m.out.broken_shell = true;
    t.apply(vec![Act::Tool(t.app.m.tabs[b].id, Tool::Terminal, true), Act::Tool(77, Tool::Git, true)]);
    assert_eq!(open(&t, b), (false, false, None));
    assert!(t.toast().starts_with("couldn't start a shell"), "{}", t.toast());
}

#[test]
fn a_shell_starts_in_the_repo_claude_works_in() {
    let mut t = t("shell-dir");
    let i = t.tab(Some("s-alpha"));
    let id = t.app.m.tabs[i].id;
    let repo = t.root.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let repo = repo.to_string_lossy().into_owned();
    let path = t.app.m.sessions[0].path.clone();
    t.app.m.watch.repos.insert(path.clone(), vec![repo.clone(), t.work()]);
    t.apply(vec![Act::ShellNew(id)]);
    assert_eq!(t.started().last().unwrap(), &format!("shell: {repo}"));
    // that repo deleted since: the session's folder
    t.app.m.watch.repos.insert(path, vec!["/no/such/repo".into()]);
    t.apply(vec![Act::ShellNew(id)]);
    assert_eq!(t.started().last().unwrap(), &format!("shell: {}", t.work()));
}

#[test]
fn act_tool_max() {
    let mut t = t("tool-max");
    let i = t.tab(None);
    let id = t.app.m.tabs[i].id;
    t.apply(vec![Act::ToolMax(id, Tool::Git)]);
    assert_eq!(open(&t, i), (false, false, None), "nothing to maximize");
    t.apply(vec![Act::Tool(id, Tool::Git, true), Act::ToolMax(id, Tool::Git)]);
    assert_eq!(open(&t, i), (true, false, Some(Tool::Git)));
    assert!(t.app.v.covered(&t.app.m, i), "Claude's terminal is hidden: what it says still counts as unseen");
    t.apply(vec![Act::ToolMax(id, Tool::Git)]);
    assert!(t.app.m.tabs[i].tools.max.is_none() && !t.app.v.covered(&t.app.m, i));
    // the other one asked for: both, and Claude; it maximized, then hidden: the first one is there again
    t.apply(vec![Act::ToolMax(id, Tool::Git), Act::Tool(id, Tool::Terminal, true)]);
    assert_eq!(open(&t, i), (true, true, None));
    t.apply(vec![Act::ToolMax(id, Tool::Terminal)]);
    let tools = t.app.m.tabs[i].tools;
    assert!(tools.shown(Tool::Terminal) && !tools.shown(Tool::Git));
    t.apply(vec![Act::Tool(id, Tool::Terminal, false)]);
    assert_eq!(open(&t, i), (true, false, None));
}

#[test]
fn act_typing() {
    let mut t = t("typing");
    let (i, ids) = shells(&mut t, 2);
    let id = t.app.m.tabs[i].id;
    t.apply(vec![Act::Typing(id, Some(ids[0]))]);
    assert_eq!((t.app.m.tabs[i].in_shell, t.app.m.tabs[i].shells.focused().unwrap().id), (true, ids[0]));
    t.apply(vec![Act::Typing(id, None)]);
    assert_eq!((t.app.m.tabs[i].in_shell, t.app.m.tabs[i].shells.focused().unwrap().id), (false, ids[0]), "the shell to come back to");
    // a shell that closed meanwhile
    t.apply(vec![Act::Typing(id, Some(9999))]);
    assert_eq!(t.app.m.tabs[i].shells.focused().unwrap().id, ids[0]);
}

#[test]
fn act_shell_new() {
    let mut t = t("shell-new");
    let (i, ids) = shells(&mut t, 1);
    let id = t.app.m.tabs[i].id;
    t.apply(vec![Act::ShellNew(id)]);
    let s = &t.app.m.tabs[i].shells;
    assert_eq!((s.groups.len(), s.sel), (2, 1));
    assert!(s.focused().unwrap().id != ids[0]);
}

#[test]
fn act_shell_split() {
    let mut t = t("shell-split");
    let (i, ids) = shells(&mut t, 1);
    // the new one starts where the shell it was split from is now
    let other = std::fs::canonicalize(&t.root).unwrap().join("other dir");
    std::fs::create_dir(&other).unwrap();
    t.app.m.tabs[i].shells.get_mut(ids[0]).unwrap().term.write(format!("cd '{}'\r", other.display()));
    assert!(eventually(|| t.app.m.tabs[i].shells.get(ids[0]).unwrap().term.cwd().is_some_and(|c| c.ends_with("other dir"))));
    t.apply(vec![Act::ShellSplit(ids[0], true), Act::ShellSplit(99, true)]);
    assert_eq!(t.started().last().unwrap(), &format!("shell: {}", other.display()));
    let s = &t.app.m.tabs[i].shells;
    assert_eq!((s.groups.len(), s.panes().len()), (1, 2));
    assert_eq!(s.focused().unwrap().id, s.panes()[1].id);
    assert!(matches!(&s.groups[0].root, crate::shells::Node::Split(x) if x.down));
}

#[test]
fn act_shell_close() {
    let mut t = t("shell-close");
    let (i, ids) = shells(&mut t, 2);
    // at its prompt: closed at once, the other one stays
    assert!(eventually(|| t.app.m.tabs[i].shells.get(ids[1]).unwrap().term.has_text()));
    t.apply(vec![Act::ShellClose(vec![ids[1]])]);
    assert_eq!((t.app.m.tabs[i].shells.panes().len(), t.app.v.shell_ask.clone()), (1, None));
    // a program runs in it: asked first, and it counts when the session or the app is closed
    t.app.m.tabs[i].shells.get_mut(ids[0]).unwrap().term.write("sleep 60\r");
    assert!(eventually(|| t.app.m.tabs[i].shells.get(ids[0]).unwrap().term.job().as_deref() == Some("sleep")));
    t.apply(vec![Act::ShellClose(vec![ids[0]])]);
    assert_eq!((t.app.v.shell_ask.clone(), t.app.v.dialog_open()), (Some(vec![ids[0]]), true));
    assert_eq!(t.app.m.tabs[i].shells.panes().len(), 1);
    assert_eq!(t.app.m.tabs[i].would_end().as_deref(), Some("in its terminal: sleep"));
    assert_eq!(t.app.m.tabs[i].at_stake(), None, "reopening Claude on another account leaves the shells be");
    assert_eq!(t.app.running(), 1);
    t.apply(vec![Act::Close(i)]);
    assert_eq!(t.app.v.close_ask, Some(t.app.m.tabs[i].id));
}

#[test]
fn act_shell_close_now() {
    let mut t = t("shell-close-now");
    let (i, ids) = shells(&mut t, 2);
    t.app.v.shell_focus = Some(ids[1]);
    t.app.m.tabs[i].shells.get_mut(ids[0]).unwrap().term.focus_next = false;
    t.apply(vec![Act::ShellCloseNow(vec![ids[1]])]);
    t.app.pass_refocus(&t.ctx);
    assert!(t.app.m.tabs[i].shells.get(ids[0]).unwrap().term.focus_next, "the keyboard goes to the other one");
    assert_eq!(open(&t, i), (false, true, None));
    t.apply(vec![Act::ShellCloseNow(vec![ids[0], ids[0]])]);
    assert_eq!((open(&t, i), t.app.m.tabs.len()), ((false, false, None), 1), "no shell left: no window, and the session stays");
}

#[test]
fn act_shell_sel() {
    let mut t = t("shell-sel");
    let (i, ids) = shells(&mut t, 1);
    let id = t.app.m.tabs[i].id;
    t.apply(vec![Act::ShellNew(id), Act::ShellSel(id, 0)]);
    assert_eq!((t.app.m.tabs[i].shells.sel, t.app.m.tabs[i].shells.focused().unwrap().id), (0, ids[0]));
    t.apply(vec![Act::ShellSel(id, 5)]);
    assert_eq!(t.app.m.tabs[i].shells.sel, 0);
}

#[test]
fn act_shell_bar() {
    let mut t = t("shell-bar");
    let (i, _) = shells(&mut t, 2);
    t.apply(vec![Act::ShellBar(t.app.m.tabs[i].id, vec![], 0.3)]);
    assert!(matches!(&t.app.m.tabs[i].shells.groups[0].root, crate::shells::Node::Split(s) if s.at == 0.3));
}

#[test]
fn a_shell_that_exits_leaves_the_window_and_the_keyboard_alone() {
    let mut t = t("shell-exit");
    let (i, ids) = shells(&mut t, 2);
    t.app.v.shell_focus = Some(ids[0]);
    t.app.v.refocus = false;
    t.app.m.tabs[i].shells.get_mut(ids[1]).unwrap().term.write("exit\r");
    assert!(eventually(|| {
        t.tick();
        t.app.m.tabs[i].shells.panes().len() == 1
    }));
    assert!(!t.app.v.refocus, "a shell that ends beside the one typed in takes the keyboard");
    assert_eq!(t.app.m.tabs[i].shells.panes()[0].id, ids[0]);
    // Claude's own shell ends: the session closes, its shells with it
    t.app.m.tabs[i].term.exited = true;
    t.tick();
    assert!(t.app.m.tabs.is_empty());
}

/// A claude started by hand in a shell isn't the session's: its hooks must not report to the tab.
#[test]
fn a_shell_does_not_report_to_the_tab() {
    let mut t = t("shell-env");
    let (i, ids) = shells(&mut t, 1);
    t.app.m.tabs[i].shells.get_mut(ids[0]).unwrap().term.write(format!("echo \"[${{{}}}]\"\r", crate::hooks::ENV_TAB));
    // what the test itself runs with (nothing; in one of the app's own tabs, that tab's), never this tab's
    let own = format!("[{}]", std::env::var(crate::hooks::ENV_TAB).unwrap_or_default());
    assert_ne!(own, format!("[{}]", t.app.m.tabs[i].id));
    assert!(eventually(|| t.app.m.tabs[i].shells.get(ids[0]).unwrap().term.screen_text().lines().any(|l| l.trim() == own)), "{}", t.app.m.tabs[i].shells.get(ids[0]).unwrap().term.screen_text());
}

/// "New build · Restart": the keeper goes on with the shells, and the next app puts them back in their places.
#[test]
fn shells_outlive_a_restart() {
    let (dir, mut daemon) = crate::ptyd::tests::start_keeper("shells");
    let mut t = t("shells-restart");
    let first = Box::into_raw(Box::new(crate::ptyd::tests::connect(&dir)));
    *t.app.m.keeper.get() = Some(unsafe { &*first });
    let (i, ids) = shells(&mut t, 2);
    let id = t.app.m.tabs[i].id;
    t.apply(vec![Act::ShellNew(id), Act::Tool(id, Tool::Git, true), Act::ToolMax(id, Tool::Terminal)]);
    let term = |t: &mut T, id: u64| -> String { t.app.m.tabs[0].shells.get(id).unwrap().term.screen_text() };
    t.app.m.tabs[i].shells.get_mut(ids[1]).unwrap().term.write("X=kept; echo $X-1\r");
    assert!(eventually(|| term(&mut t, ids[1]).contains("kept-1")));
    let file = t.root.join("tabs.json");
    t.app.m.out.tabs_file = Some(file.clone());
    t.app.m.tabs[i].git_pick = Some("/r/picked".into());
    t.app.save_tabs();
    let saved: Vec<Saved> = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    // the app goes; another one comes
    for p in t.app.m.tabs[i].shells.panes_mut() {
        p.term.stop_reading();
    }
    t.app.m.tabs[i].term.stop_reading();
    t.app.m.tabs.clear();
    *t.app.m.keeper.get() = None;
    // its connection ends with it: the sessions are orphans the next app adopts
    drop(unsafe { Box::from_raw(first) });
    let next: &'static crate::ptyd::Client = Box::leak(Box::new(crate::ptyd::tests::connect(&dir)));
    *t.app.m.keeper.get() = Some(next);
    let mut kept = vec![];
    assert!(eventually(|| {
        kept.extend(next.adopt().unwrap());
        kept.len() == 4
    }), "Claude's terminal and three shells: {}", kept.len());
    let s = saved.into_iter().next().unwrap();
    let a = kept.remove(kept.iter().position(|a| Some(a.sid) == s.sid).unwrap());
    let ctx = t.ctx.clone();
    t.app.take_back(&ctx, a, Some(s), &mut kept);
    assert!(kept.is_empty());
    let tab = &t.app.m.tabs[0];
    assert_eq!((tab.shells.groups.len(), tab.shells.panes().len(), tab.tools), (2, 3, Tools { git: true, terminal: true, max: Some(Tool::Terminal) }));
    assert_eq!(tab.git_pick.as_deref(), Some("/r/picked"));
    assert_eq!(tab.shells.groups[0].root.panes().iter().map(|p| p.id).collect::<Vec<_>>(), ids);
    t.app.m.tabs[0].shells.get_mut(ids[1]).unwrap().term.write("echo $X-2\r");
    assert!(eventually(|| term(&mut t, ids[1]).contains("kept-2")), "the same shell, its variables too: {}", term(&mut t, ids[1]));
    // the session closed: the keeper ends its shells
    t.apply(vec![Act::CloseNow(id)]);
    assert!(eventually(|| next.adopt().unwrap().is_empty()));
    let _ = daemon.kill();
    let _ = daemon.wait();
}

#[test]
fn the_keys_of_the_tool_window() {
    let mut t = t("tool-keys");
    let i = t.tab(Some("s-alpha"));
    t.frame(&[]);
    let size = |t: &T| {
        let (cols, rows, _) = t.app.m.tabs[i].term.snapshot();
        (cols, rows)
    };
    let whole = size(&t);
    // Ctrl+`: shown at its right, and typed in; Claude's terminal gives the room, and keeps its height
    t.frame(&[(Modifiers::CTRL, Key::Backtick)]);
    assert_eq!(open(&t, i), (false, true, None));
    t.frame(&[]);
    let first = t.app.m.tabs[i].shells.panes()[0].id;
    assert_eq!(t.app.v.shell_focus, Some(first));
    assert!(size(&t).0 < whole.0 && size(&t).1 == whole.1, "{:?} of {whole:?}", size(&t));
    // split, and the new one is typed in
    t.frame(&[(APP, Key::D)]);
    t.frame(&[]);
    assert_eq!(t.app.m.tabs[i].shells.panes().len(), 2);
    let second = t.app.v.shell_focus.unwrap();
    assert_ne!(second, first);
    // down: ⌘⇧D, not ⌘D's right
    let down = if MAC { (Modifiers::MAC_CMD | Modifiers::SHIFT, Key::D) } else { (Modifiers::CTRL | Modifiers::SHIFT, Key::E) };
    t.frame(&[down]);
    assert_eq!(t.app.m.tabs[i].shells.panes().len(), 3, "one split, not two");
    t.frame(&[]);
    // ⌘W closes the shell typed in, not the session
    let last = t.app.v.shell_focus.unwrap();
    assert!(eventually(|| t.app.m.tabs[i].shells.get(last).unwrap().term.job().is_none()));
    t.frame(&[(APP, Key::W)]);
    t.frame(&[]);
    assert_eq!((t.app.m.tabs.len(), t.app.m.tabs[i].shells.panes().len(), t.app.v.shell_focus), (1, 2, Some(second)));
    // Claude's terminal typed in: Ctrl+` goes to the shell first, then hides it
    t.app.m.tabs[i].term.focus_next = true;
    t.frame(&[]);
    assert_eq!((t.app.v.shell_focus, t.app.m.tabs[i].in_shell), (None, false));
    t.frame(&[(Modifiers::CTRL, Key::Backtick)]);
    t.frame(&[]);
    assert_eq!((t.app.v.shell_focus, open(&t, i)), (Some(second), (false, true, None)));
    t.frame(&[(Modifiers::CTRL, Key::Backtick)]);
    t.frame(&[]);
    assert_eq!((t.app.v.shell_focus, open(&t, i)), (None, (false, false, None)));
    assert_eq!(size(&t), whole);
    // Git, on and off
    t.frame(&[(APP, Key::G)]);
    assert_eq!(open(&t, i), (true, false, None));
    t.frame(&[(APP, Key::D)]);
    assert_eq!(t.app.m.tabs[i].shells.panes().len(), 2, "no split while the shells aren't shown");
    t.frame(&[(APP, Key::G)]);
    assert_eq!(open(&t, i), (false, false, None));
}

/// The buttons at the right of the status bar open Git and the shells beside Claude, the one over the other, and hide
/// them; the lines around them drag.
#[test]
fn the_status_bar_opens_both_tools() {
    let mut t = t("tools");
    let i = t.tab(Some("s-alpha"));
    t.frame(&[]);
    let (terminal, git) = (lowest(&mut t, "Terminal"), lowest(&mut t, "Git"));
    assert!(terminal.y > 870.0 && terminal.x > 600.0 && git.x > terminal.x, "at the right of the status bar: {terminal} {git}");
    drag(&mut t, terminal, terminal);
    assert_eq!(open(&t, i), (false, true, None));
    let rows = |t: &T| t.app.m.tabs[i].shells.panes()[0].term.snapshot().1;
    draw(&mut t, vec![]);
    let alone = rows(&t);
    drag(&mut t, git, git);
    assert_eq!(open(&t, i), (true, true, None), "one more, not the other instead");
    draw(&mut t, vec![]);
    let under = rows(&t);
    assert!(under < alone, "Git took the upper part: {under} of {alone} rows");
    // the line between them: dragged up, the shells under it get the room
    let (x, area) = (1000.0, 900.0 - 26.0);
    let y = toolwin::upper(0.0, area);
    drag(&mut t, pos2(x, y), pos2(x, 300.0));
    let share = t.app.v.ui.git_share;
    assert!((share - 300.0 / area).abs() < 0.01, "{share}");
    draw(&mut t, vec![]);
    assert!(rows(&t) > under);
    // and the one at their left
    let w = toolwin::width(0.0, 1200.0 - 340.0); // the tree is 340 px wide
    drag(&mut t, pos2(1200.0 - w, 500.0), pos2(1200.0 - 330.0, 500.0));
    assert_eq!(t.app.v.ui.tool_w, 330.0);
    // each is hidden by its own button; maximized, they are still there
    drag(&mut t, terminal, terminal);
    t.apply(vec![Act::ToolMax(t.app.m.tabs[i].id, Tool::Git)]);
    assert_eq!(open(&t, i), (true, false, Some(Tool::Git)));
    drag(&mut t, git, git);
    assert_eq!(open(&t, i), (false, false, None));
}

/// What the first build with a tool window saved: one tool, and whether it was maximized.
#[test]
fn the_window_an_older_build_saved_comes_back() {
    let mut t = t("tools-old");
    let i = t.tab(None);
    let ctx = t.ctx.clone();
    let mut back = |json: &str| {
        t.app.window_back(&ctx, i, serde_json::from_str(json).unwrap(), &mut vec![]);
        open(&t, i)
    };
    assert_eq!(back(r#"{"tool":"Git","tool_max":true,"git_pick":"/r"}"#), (true, false, Some(Tool::Git)));
    assert_eq!(back(r#"{"tool":"Terminal","tool_max":true}"#), (false, false, None), "its shells are gone");
    assert_eq!(back(r#"{"tools":{"git":true,"terminal":true,"max":"Terminal"}}"#), (true, false, None));
    assert_eq!(back("{}"), (false, false, None));
}

/// The keyboard goes back where it was typed in last, once a dialog or the log is gone.
#[test]
fn the_keyboard_goes_back_to_claude_when_it_was_there() {
    let mut t = t("tool-focus");
    let (i, ids) = shells(&mut t, 1);
    t.frame(&[]);
    assert_eq!(t.app.v.shell_focus, Some(ids[0]));
    t.app.m.tabs[i].term.focus_next = true;
    t.frame(&[]);
    t.app.v.refocus_terminal();
    t.frame(&[]);
    assert_eq!(t.app.v.shell_focus, None);
    // maximized: only the shell is there
    t.apply(vec![Act::ToolMax(t.app.m.tabs[i].id, Tool::Terminal)]);
    t.frame(&[]);
    t.frame(&[]);
    assert_eq!(t.app.v.shell_focus, Some(ids[0]));
    // the log asked for: shown above it
    t.apply(vec![Act::Log(i)]);
    assert!(t.app.m.tabs[i].tools.max.is_none());
}
