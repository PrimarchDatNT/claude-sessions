//! Sessions and tabs: opened, picked, closed, deleted; what their hooks say; the dialogs.
use crate::app::act::Act;
use crate::app::act_tests::{T, closes, eventually, t};
use crate::app::tab::State;
use crate::app::tick::Scan;
use std::collections::HashMap;

/// Claude Code runs no Stop hook for a turn ended with Esc (or by an API error): the tab stayed Running.
#[test]
fn a_turn_that_ends_without_a_stop_leaves_running() {
    let mut t = t("esc");
    let i = t.tab(Some("s-alpha"));
    t.app.m.tabs[i].started = true;
    t.hook(i, 1000, serde_json::json!({"hook_event_name": "UserPromptSubmit", "session_id": "s-alpha"}));
    assert!(t.app.m.tabs[i].state == State::Running);
    // Claude's own status, as the scan every 3 s reads it: (busy, when it was set)
    let mut status = |busy: bool, at: u64| {
        let sessions = t.app.m.sessions.clone();
        let busy = HashMap::from([(sessions[0].path.clone(), (busy, at))]);
        t.app.apply_scan(Scan { sessions, running: HashMap::new(), busy, started: HashMap::new() });
        t.app.m.tabs[i].state
    };
    assert!(status(false, 900) == State::Running, "idle from before the prompt: read just before Claude took it");
    assert!(status(true, 990) == State::Running);
    assert!(status(false, 2000) == State::Waiting, "Esc: idle, and no Stop");
    assert!(status(false, 2000) == State::Waiting);
    // a background task wakes it, and that turn too ends without a Stop
    assert!(status(true, 3000) == State::Running);
    assert!(status(false, 4000) == State::Waiting);
}

/// A turn that dies on an API error runs StopFailure, not Stop.
#[test]
fn an_api_error_notifies() {
    use serde_json::json;
    let mut t = t("api-error");
    let i = t.tab(Some("s-alpha"));
    t.app.m.tabs[i].started = true;
    let prompt = || json!({"hook_event_name": "UserPromptSubmit", "session_id": "s-alpha"});
    let error = || json!({"hook_event_name": "StopFailure", "session_id": "s-alpha", "error": "rate_limit", "last_assistant_message": "API Error: 429"});
    let state = |t: &T| (t.app.m.tabs[i].state == State::Waiting, t.app.m.tabs[i].attention);
    let notified = |t: &T| t.started().iter().filter(|s| s.starts_with("notify")).cloned().collect::<Vec<_>>();
    // the tab on screen: you see the error
    t.hook(i, 1000, prompt());
    t.hook(i, 2000, error());
    assert_eq!((state(&t), notified(&t)), ((true, false), vec![]));
    // behind another tab, a subagent's error: the turn goes on
    t.tab(None);
    t.hook(i, 3000, prompt());
    let mut agent = error();
    agent["agent_id"] = "a40d0b0a".into();
    t.hook(i, 4000, agent);
    assert_eq!((state(&t), notified(&t)), ((false, false), vec![]));
    // its own error, after the permission prompt that was the turn's one notification
    t.hook(i, 5000, json!({"hook_event_name": "Notification", "session_id": "s-alpha", "message": "Claude needs your permission"}));
    t.hook(i, 6000, error());
    assert_eq!(state(&t), (true, true));
    assert_eq!(notified(&t), ["notify: Claude needs your permission", "notify: Claude stopped · API Error: 429"]);
    // Claude's own reminder a minute later: nothing new
    t.hook(i, 66000, json!({"hook_event_name": "Notification", "session_id": "s-alpha", "message": "Claude is waiting for your input"}));
    assert_eq!(notified(&t).len(), 2);
    // a subagent of the dead turn finishes and wakes Claude, with no prompt: that turn's end is news again
    t.hook(i, 70000, json!({"hook_event_name": "Stop", "session_id": "s-alpha"}));
    assert_eq!(notified(&t)[2..], ["notify: Claude is done and waiting for you"]);
    // a prompt queued before the error: Claude was busy with it (80010) before the error's hook ran (80020)
    t.hook(i, 79000, prompt());
    t.hook(i, 80020, error());
    assert!(t.app.m.tabs[i].waits());
    let sessions = t.app.m.sessions.clone();
    let busy = HashMap::from([(sessions[0].path.clone(), (true, 80010))]);
    t.app.apply_scan(Scan { sessions, running: HashMap::new(), busy, started: HashMap::new() });
    assert!(t.app.m.tabs[i].state == State::Running && !t.app.m.tabs[i].waits());
}

#[test]
fn act_open() {
    let mut t = t("open");
    t.apply(vec![Act::Open(t.work(), None)]);
    assert_eq!((t.app.m.tabs.len(), t.app.v.sel), (1, Some(0)));
    assert_eq!(t.app.m.tabs[0].cwd, t.work());
    t.apply(vec![Act::Open(t.work(), Some("s-alpha".into()))]);
    assert_eq!((t.app.m.tabs.len(), t.app.v.sel), (2, Some(1)));
    assert_eq!(t.started(), ["tab: claude", "tab: claude --resume s-alpha"]);
    // a session open already: its tab is selected, none opened
    t.apply(vec![Act::Select(0), Act::Open(t.work(), Some("s-alpha".into()))]);
    assert_eq!((t.app.m.tabs.len(), t.app.v.sel), (2, Some(1)));
    assert_eq!(t.started().len(), 2);
}

#[test]
fn act_select() {
    let mut t = t("select");
    let (a, b) = (t.tab(Some("s-alpha")), t.tab(None));
    t.apply(vec![Act::Log(a)]);
    t.app.m.tabs[b].term.focus_next = false;
    t.apply(vec![Act::Select(b)]);
    assert_eq!(t.app.v.sel, Some(b));
    assert!(t.app.m.tabs[b].term.focus_next);
    assert!(t.app.v.log_view.is_none(), "the log stays open over another tab");
    t.apply(vec![Act::Select(9)]);
    assert_eq!(t.app.v.sel, Some(b));
}

#[test]
fn act_close() {
    let mut t = t("close");
    let (a, b) = (t.tab(None), t.tab(None));
    // Claude mid-turn: asked first
    t.app.m.tabs[b].state = State::Running;
    t.apply(vec![Act::Close(b)]);
    assert_eq!(t.app.v.close_ask, Some(t.app.m.tabs[b].id));
    assert_eq!(t.app.m.tabs.len(), 2);
    // idle: closed
    t.apply(vec![Act::Close(a)]);
    assert_eq!((t.app.m.tabs.len(), t.app.v.sel), (1, Some(0)));
    assert!(t.app.m.tabs[0].state == State::Running, "the idle tab wasn't the one closed");
}

#[test]
fn act_compact() {
    let mut t = t("compact");
    let i = t.tab(None);
    t.app.m.tabs[i].term.focus_next = false;
    t.apply(vec![Act::Compact(i)]);
    assert!(t.app.m.tabs[i].term.focus_next);
    // cat echoes what it is given back
    assert!(eventually(|| t.app.m.tabs[i].term.screen_text().matches("/compact").count() == 2), "{}", t.app.m.tabs[i].term.screen_text());
}

#[test]
fn act_log() {
    let mut t = t("log");
    let (a, b) = (t.tab(Some("s-alpha")), t.tab(None));
    t.apply(vec![Act::Log(b)]);
    assert!(t.app.v.log_view.is_none(), "a tab with no session has no log");
    t.apply(vec![Act::Log(a)]);
    assert_eq!(t.app.v.log_view.as_ref().map(|v| (v.sid.as_str(), v.tab)), Some(("s-alpha", t.app.m.tabs[a].id)));
    t.app.v.drop_panes();
}

#[test]
fn act_open_dir() {
    let mut t = t("open-dir");
    t.apply(vec![Act::OpenDir("/some/folder".into())]);
    let opened = t.started().last().cloned().unwrap_or_default();
    assert!(opened.ends_with(" /some/folder"), "{opened}");
}

#[test]
fn act_new_dlg() {
    let mut t = t("new-dlg");
    t.apply(vec![Act::NewDlg(Some(t.work()))]);
    let dlg = t.app.v.new_dlg.as_ref().expect("no New session dialog");
    assert_eq!(dlg.path, cs::tilde(&t.work()));
    // the sessions' folders, each once
    assert_eq!(dlg.dirs, [cs::tilde(&t.work())]);
}

#[test]
fn act_toggle_tree() {
    let mut t = t("toggle-tree");
    t.apply(vec![Act::ToggleTree]);
    assert!(t.app.v.ui.tree_hidden);
    t.apply(vec![Act::ToggleTree]);
    assert!(!t.app.v.ui.tree_hidden);
}

#[test]
fn act_pick_icon() {
    let mut t = t("pick-icon");
    t.apply(vec![Act::PickIcon("s-alpha".into(), "alpha".into(), t.work())]);
    let p = t.app.v.icon_pick.as_ref().expect("no icon picker");
    assert_eq!((p.key.as_str(), p.title.as_str(), p.query.as_str()), ("s-alpha", "alpha", ""));
}

#[test]
fn act_pin() {
    let mut t = t("pin");
    t.apply(vec![Act::Pin("s-alpha".into(), t.work(), Some("folder-music".into()))]);
    assert_eq!(t.app.m.icons.pinned("s-alpha"), Some("folder-music"));
    t.apply(vec![Act::Pin("s-alpha".into(), t.work(), None)]);
    assert_eq!(t.app.m.icons.pinned("s-alpha"), None);
}

#[test]
fn act_unpin() {
    let mut t = t("unpin");
    t.apply(vec![Act::Pin("s-alpha".into(), t.work(), Some("folder-music".into())), Act::Unpin("s-alpha".into())]);
    assert_eq!(t.app.m.icons.pinned("s-alpha"), None);
}

#[test]
fn act_edit_icon_rules() {
    let mut t = t("edit-icon-rules");
    t.apply(vec![Act::EditIconRules]);
    let opened = t.started().last().cloned().unwrap_or_default();
    assert!(opened.ends_with(&crate::icons::Icons::config_path().to_string_lossy().to_string()), "{opened}");
}

#[test]
fn act_delete() {
    let mut t = t("delete");
    t.apply(vec![Act::Delete("s-alpha".into())]);
    assert!(t.app.v.delete_ask.as_ref().is_some_and(|d| d.id == "s-alpha" && d.tab.is_none()));
    // a background job of Claude Code's runs it: said, not asked
    t.app.v.delete_ask = None;
    let job = t.app.m.out.places.claude.join("jobs/j1");
    std::fs::create_dir_all(&job).unwrap();
    std::fs::write(job.join("state.json"), r#"{"state":"running","sessionId":"s-beta"}"#).unwrap();
    t.apply(vec![Act::Delete("s-beta".into())]);
    assert!(t.app.v.delete_ask.is_none());
    assert!(t.toast().contains("can't be deleted now"), "{}", t.toast());
    t.apply(vec![Act::Delete("s-nope".into())]);
    assert!(t.app.v.delete_ask.is_none());
}

#[test]
fn act_close_delete() {
    let mut t = t("close-delete");
    let (a, b, c) = (t.tab(Some("s-alpha")), t.tab(None), t.tab(Some("s-beta")));
    t.apply(vec![Act::CloseDelete(a)]);
    let tab = t.app.m.tabs[a].id;
    assert!(t.app.v.delete_ask.as_ref().is_some_and(|d| d.id == "s-alpha" && d.tab == Some(tab)));
    assert_eq!(t.app.m.tabs.len(), 3, "closed before the answer");
    // a tab with no session: nothing to delete
    t.app.v.delete_ask = None;
    t.apply(vec![Act::CloseDelete(b)]);
    assert!(t.app.v.delete_ask.is_none());
    // another tab has it open: said, not asked
    t.app.m.tabs[b].session = Some("s-beta".into());
    t.apply(vec![Act::CloseDelete(c)]);
    assert!(t.app.v.delete_ask.is_none());
    assert!(t.toast().contains("another tab has it open"), "{}", t.toast());
}

#[test]
fn act_cleanup() {
    let mut t = t("cleanup");
    t.apply(vec![Act::Trash(vec!["s-beta".into()]), Act::Cleanup]);
    let c = t.app.v.cleanup.as_ref().expect("no Clean up dialog");
    assert_eq!(c.trash.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), ["s-beta"]);
    assert!(!c.trash_tab && c.picked.is_empty());
}

#[test]
fn act_trash() {
    let mut t = t("trash");
    t.apply(vec![Act::Trash(vec!["s-alpha".into()])]);
    assert!(!t.kept("s-alpha") && t.kept("s-beta"));
    assert_eq!(t.trashed().iter().map(|e| e.title.as_str()).collect::<Vec<_>>(), ["alpha"]);
    assert!(t.app.m.sessions.iter().all(|s| s.id != "s-alpha"), "still listed");
    assert_eq!(t.app.v.undo.as_ref().map(|(e, _)| e.len()), Some(1), "no Undo offered");
    assert_eq!(t.app.m.last_scan, -100.0, "no rescan asked");
    // open in a tab: kept
    t.tab(Some("s-beta"));
    t.apply(vec![Act::Trash(vec!["s-beta".into()])]);
    assert!(t.kept("s-beta"));
    assert!(t.toast().contains("it is open here"), "{}", t.toast());
}

#[test]
fn act_undo() {
    let mut t = t("undo");
    t.apply(vec![Act::Trash(vec!["s-alpha".into(), "s-beta".into()])]);
    assert!(!t.kept("s-alpha") && !t.kept("s-beta"));
    t.apply(vec![Act::Undo]);
    assert!(t.kept("s-alpha") && t.kept("s-beta"));
    assert!(t.app.v.undo.is_none() && t.trashed().is_empty());
    assert_eq!(t.toast(), "Restored 2 sessions");
    // nothing to undo: nothing happens
    t.apply(vec![Act::Undo]);
    assert!(t.kept("s-alpha"));
}

#[test]
fn act_restore() {
    let mut t = t("restore");
    t.apply(vec![Act::Trash(vec!["s-alpha".into()]), Act::Cleanup]);
    let entries = t.trashed();
    t.apply(vec![Act::Restore(entries)]);
    assert!(t.kept("s-alpha") && t.trashed().is_empty());
    assert_eq!(t.toast(), "Restored “alpha”");
    assert!(t.app.v.cleanup.as_ref().is_some_and(|c| c.trash.is_empty()), "the dialog still lists it");
}

#[test]
fn act_empty_trash() {
    let mut t = t("empty-trash");
    t.apply(vec![Act::Trash(vec!["s-alpha".into()]), Act::Cleanup]);
    let entries = t.trashed();
    t.apply(vec![Act::EmptyTrash(entries)]);
    assert!(t.trashed().is_empty() && !t.kept("s-alpha"));
    assert!(t.app.v.cleanup.as_ref().is_some_and(|c| c.trash.is_empty()), "the dialog still lists it");
    assert_eq!(t.toast(), "");
}

#[test]
fn act_close_now() {
    let mut t = t("close-now");
    let i = t.tab(None);
    t.app.m.tabs[i].state = State::Running;
    t.apply(vec![Act::CloseNow(t.app.m.tabs[i].id)]);
    assert!(t.app.m.tabs.is_empty() && t.app.v.sel.is_none());
    t.apply(vec![Act::CloseNow(12345)]);
}

#[test]
fn act_delete_now() {
    let mut t = t("delete-now");
    t.apply(vec![Act::DeleteNow("s-alpha".into(), None)]);
    assert!(!t.kept("s-alpha"));
    assert!(t.app.v.undo.is_some());
    // open in a tab: the tab closes now, the session goes once its claude has (tick)
    let i = t.tab(Some("s-beta"));
    let tab = t.app.m.tabs[i].id;
    t.apply(vec![Act::DeleteNow("s-beta".into(), Some(tab))]);
    assert!(t.app.m.tabs.is_empty());
    assert!(t.kept("s-beta"));
    assert_eq!(t.app.m.close_then_delete.iter().map(|(id, ..)| id.as_str()).collect::<Vec<_>>(), ["s-beta"]);
    // its tab closed meanwhile: nothing deleted
    t.app.m.close_then_delete.clear();
    t.apply(vec![Act::DeleteNow("s-beta".into(), Some(tab))]);
    assert!(t.kept("s-beta") && t.app.m.close_then_delete.is_empty());
}

#[test]
fn act_kill() {
    use std::os::unix::process::ExitStatusExt;
    let mut t = t("kill");
    let sleep = || {
        let child = std::process::Command::new("sleep").arg("30").spawn().unwrap();
        let pid = child.id();
        let start = eventually(|| crate::sysmon::start_of(pid).is_some()).then(|| crate::sysmon::start_of(pid)).flatten().unwrap();
        (child, crate::sysmon::Proc { pid, start, name: "sleep".into(), ..Default::default() })
    };
    // asked to stop (SIGTERM), watched by tick
    let (mut child, p) = sleep();
    t.apply(vec![Act::Kill(p.clone(), false)]);
    assert_eq!(child.wait().unwrap().signal(), Some(libc::SIGTERM));
    assert!(t.app.m.stopping.iter().any(|(s, _)| s.pid == p.pid));
    // forced (SIGKILL)
    let (mut child, p) = sleep();
    t.apply(vec![Act::Kill(p, true)]);
    assert_eq!(child.wait().unwrap().signal(), Some(libc::SIGKILL));
    assert_eq!(t.toast(), "Killed “sleep”");
    // another process with that pid since (it started at another time): left alone
    let (mut child, mut p) = sleep();
    p.start += 1;
    t.apply(vec![Act::Kill(p, true)]);
    assert!(child.try_wait().unwrap().is_none(), "killed a process that only had the pid");
    assert!(t.toast().starts_with("Couldn't kill “sleep”"), "{}", t.toast());
    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn act_quit() {
    let mut t = t("quit");
    let i = t.tab(None);
    // Claude mid-turn: asked first
    t.app.m.tabs[i].state = State::Running;
    let cmds = t.apply(vec![Act::Quit]);
    assert!(t.app.v.quit_ask && !t.app.m.allow_quit && !closes(&cmds));
    t.app.v.quit_ask = false;
    t.app.m.tabs[i].state = State::Idle;
    let cmds = t.apply(vec![Act::Quit]);
    assert!(t.app.m.allow_quit && closes(&cmds) && !t.app.v.quit_ask);
}

#[test]
fn act_quit_now() {
    let mut t = t("quit-now");
    let i = t.tab(None);
    t.app.m.tabs[i].state = State::Running;
    let cmds = t.apply(vec![Act::QuitNow]);
    assert!(t.app.m.allow_quit && closes(&cmds));
}

#[test]
fn act_restart() {
    let mut t = t("restart");
    t.tab(None);
    let cmds = t.apply(vec![Act::Restart]);
    assert!(t.app.m.allow_quit && closes(&cmds));
    assert!(crate::ptyd::RESTART.swap(false, std::sync::atomic::Ordering::Relaxed), "the keeper isn't told to keep the tabs");
}

#[test]
fn act_rescan() {
    let mut t = t("rescan");
    t.app.m.last_scan = 5.0;
    t.apply(vec![Act::Rescan]);
    assert_eq!(t.app.m.last_scan, -100.0);
}

#[test]
fn act_scroll() {
    let mut t = t("scroll");
    let i = t.tab(None);
    for n in 0..60 {
        t.app.m.tabs[i].term.write(format!("line {n}\r"));
    }
    assert!(eventually(|| t.app.m.tabs[i].term.screen_text().contains("line 59")), "{}", t.app.m.tabs[i].term.screen_text());
    t.apply(vec![Act::Scroll(i, alacritty_terminal::grid::Scroll::PageUp)]);
    let up = t.app.m.tabs[i].term.display_offset();
    assert!(up > 0, "no scrollback shown");
    t.apply(vec![Act::Scroll(i, alacritty_terminal::grid::Scroll::PageDown), Act::Scroll(9, alacritty_terminal::grid::Scroll::PageUp)]);
    assert_eq!(t.app.m.tabs[i].term.display_offset(), 0);
}

#[test]
fn act_task() {
    let mut t = t("task");
    let (a, b) = (t.tab(Some("s-alpha")), t.tab(None));
    t.apply(vec![Act::Task(a, "toolu_1".into())]);
    assert_eq!(t.app.v.sel, Some(a));
    let v = t.app.v.task_view.as_ref().expect("no task view");
    assert_eq!((v.tab, v.tool_use.as_str()), (t.app.m.tabs[a].id, "toolu_1"));
    // a tab with no session has no tasks
    t.app.v.drop_panes();
    t.apply(vec![Act::Task(b, "toolu_1".into())]);
    assert!(t.app.v.task_view.is_none());
}

#[test]
fn act_sub_fold() {
    let mut t = t("sub-fold");
    t.apply(vec![Act::SubMore(7, 20), Act::SubFold(7, false)]);
    assert_eq!(t.app.v.sub_open.get(&7), Some(&false));
    assert!(!t.app.v.sub_more.contains_key(&7), "folded, it still lists the earlier ones");
    t.apply(vec![Act::SubFold(7, true)]);
    assert_eq!(t.app.v.sub_open.get(&7), Some(&true));
}

#[test]
fn act_sub_more() {
    let mut t = t("sub-more");
    t.apply(vec![Act::SubFold(7, false), Act::SubMore(7, 20)]);
    assert_eq!((t.app.v.sub_more.get(&7), t.app.v.sub_open.get(&7)), (Some(&20), Some(&true)));
    t.apply(vec![Act::SubMore(7, 0)]);
    assert!(!t.app.v.sub_more.contains_key(&7));
}
