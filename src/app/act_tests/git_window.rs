//! The Git window: its repo, commits, pushes, patches, and the branch in the status bar.
use crate::app::act::Act;
use crate::app::act_tests::{APP, T, closes, drag, draw, eventually, git_tab, lowest, open, press, t};
use crate::app::saved::UiPrefs;
use crate::app::tab::Tool;
use crate::app::view::View;
use crate::git::{self, Change, Data};
use crate::git::tests::{Repo, file};
use crate::gitui::GitView;
use eframe::egui::{self, Key, Modifiers};
use std::path::PathBuf;

/// The commit or push under way, to its end.
fn git_ends(t: &mut T) {
    assert!(t.app.m.git_busy.is_some(), "nothing was started");
    assert!(eventually(|| {
        t.app.git_done(&t.ctx);
        t.app.m.git_busy.is_none()
    }));
}

#[test]
fn act_git_open() {
    let mut t = t("git-open");
    let (i, r) = git_tab(&mut t, "act-git-open");
    let id = t.app.m.tabs[i].id;
    t.apply(vec![Act::Tool(id, Tool::Git, false), Act::GitOpen(77, r.root())]);
    assert_eq!(open(&t, i), (false, false, None));
    t.apply(vec![Act::GitOpen(id, r.root())]);
    assert_eq!((open(&t, i), t.app.git_want(i).pick), ((true, false, None), Some(r.root())), "on the repo the branch is of");
    // behind the maximized shells: in front
    t.apply(vec![Act::Tool(id, Tool::Terminal, true), Act::ToolMax(id, Tool::Terminal), Act::GitOpen(id, r.root())]);
    assert_eq!(open(&t, i), (true, true, None));
}

/// The branch in the status bar: its list opens over it, a branch picked opens Git, and the keyboard goes back to
/// Claude; not while Esc is still held.
#[test]
fn the_branch_in_the_status_bar_lists_the_branches() {
    let mut t = t("branch-chip");
    let (i, r) = git_tab(&mut t, "app-branch-chip");
    r.git(&["branch", "other", "HEAD~1"]);
    let root = r.root();
    let log = crate::git::tests::on(move |b| git::log(b, &root).unwrap());
    t.app.m.git.data.log = Some(std::sync::Arc::new(log));
    t.apply(vec![Act::Tool(t.app.m.tabs[i].id, Tool::Git, false)]);
    t.frame(&[]);
    assert!(!t.app.git_want(i).open, "nothing but the branch is read");
    let name = format!("{} · main", r.root().rsplit('/').next().unwrap());
    let click = |t: &mut T, name: &str| {
        let at = lowest(t, name);
        drag(t, at, at);
    };
    click(&mut t, &name);
    assert!(t.app.v.branch_menu && t.app.git_want(i).open, "the branches are read");
    assert!(lowest(&mut t, "other").y < lowest(&mut t, &name).y);
    assert_eq!(open(&t, i), (false, false, None));
    // Esc: closed, and Claude's terminal has the keyboard once the key is up
    let esc = |t: &mut T, pressed, repeat| {
        draw(t, vec![egui::Event::Key { key: Key::Escape, physical_key: None, pressed, repeat, modifiers: Modifiers::NONE }]);
    };
    esc(&mut t, true, false);
    for _ in 0..3 {
        esc(&mut t, true, true);
        assert!(!t.app.v.branch_menu && !t.app.v.claude_focus, "a held Esc would interrupt Claude");
    }
    esc(&mut t, false, false);
    t.frame(&[]);
    t.frame(&[]);
    assert!(t.app.v.claude_focus);
    // picked: Git, on it
    click(&mut t, &name);
    click(&mut t, "other");
    assert_eq!((open(&t, i), t.app.v.branch_menu), ((true, false, None), false));
    assert_eq!(t.app.m.tabs[i].git_at, Some(r.root()));
    t.frame(&[]);
    t.frame(&[]);
    assert!(t.app.v.claude_focus);
    // opened before its branches are read, and after a search with few: as high as they need
    let tall = |t: &mut T| {
        draw(t, vec![]);
        draw(t, vec![]);
        let all = draw(t, vec![]);
        (0..9).all(|n| all.iter().any(|x| x.0 == format!("b{n}")))
    };
    for n in 0..9 {
        r.git(&["branch", &format!("b{n}")]);
    }
    let root = r.root();
    let log = std::sync::Arc::new(crate::git::tests::on(move |b| git::log(b, &root).unwrap()));
    t.app.m.git.data.log = None;
    click(&mut t, &name);
    draw(&mut t, vec![]);
    t.app.m.git.data.log = Some(log);
    assert!(tall(&mut t), "the list kept the height it had while reading");
    draw(&mut t, vec![egui::Event::Text("b1".into())]);
    assert!(!tall(&mut t));
    draw(&mut t, vec![egui::Event::Key { key: Key::Backspace, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }]);
    assert!(tall(&mut t));
    click(&mut t, &name);
    // a second click on it closes it
    click(&mut t, &name);
    assert!(t.app.v.branch_menu);
    click(&mut t, &name);
    assert!(!t.app.v.branch_menu);
}

#[test]
fn act_git_repo() {
    let mut t = t("git-repo");
    let (i, _r) = git_tab(&mut t, "act-repo");
    let id = t.app.m.tabs[i].id;
    let path = t.app.m.sessions[0].path.clone();
    t.app.m.watch.repos.insert(path, vec!["/r/new".into(), "/r/old".into()]);
    t.app.m.tabs[i].git_at = Some("/r/old".into());
    assert_eq!(t.app.git_want(i).pick.as_deref(), Some("/r/old"), "the one it was opened on, though Claude went elsewhere");
    t.apply(vec![Act::GitRepo(id, Some("/x".into())), Act::GitRepo(77, Some("/y".into()))]);
    assert_eq!((t.app.m.tabs[i].git_pick.as_deref(), t.app.git_want(i).pick.as_deref()), (Some("/x"), Some("/x")));
    assert_eq!((t.app.git_want(i).commit, t.app.git_want(i).diff), (None, None), "what is picked in the last repo isn't asked of this one");
    // the newest: followed again
    t.apply(vec![Act::GitRepo(id, Some("/r/new".into()))]);
    assert_eq!((&t.app.m.tabs[i].git_pick, t.app.git_want(i).pick, &t.app.git_want(i).repos[0]), (&None, None, &"/r/new".to_string()));
    // opened anew: on the newest
    t.app.m.tabs[i].git_at = Some("/r/old".into());
    t.apply(vec![Act::Tool(id, Tool::Git, false), Act::Tool(id, Tool::Git, true)]);
    assert_eq!(t.app.m.tabs[i].git_at, None);
}

#[test]
fn act_commit() {
    let mut t = t("commit");
    let (_, r) = git_tab(&mut t, "act-commit");
    r.write("a.txt", "three\n");
    r.write("b.txt", "new\n");
    let view = |t: &mut T| t.app.v.git.entry(r.root()).or_default().failed.clone();
    t.apply(vec![Act::Commit(r.root(), git::ToCommit { files: vec![file("a.txt", Change::Modified)], merging: false, message: "third".into() }, false), Act::PushAsk(r.root())]);
    assert!(t.toast().contains("Committing…"), "one thing at a time: {}", t.toast());
    git_ends(&mut t);
    assert!(t.toast().starts_with("Committed "), "{}", t.toast());
    assert_eq!((r.git(&["log", "--format=%s", "-1"]), r.git(&["status", "--porcelain"])), ("third".into(), "?? b.txt".into()));
    assert_eq!((view(&mut t), t.app.v.push_ask.is_some()), (None, false));
    // refused: said, and the message stays
    t.apply(vec![Act::Commit(r.root(), git::ToCommit { files: vec![file("gone.txt", Change::Modified)], merging: false, message: "fourth".into() }, true)]);
    git_ends(&mut t);
    assert_eq!((t.toast(), t.app.v.push_ask.is_some()), ("Nothing was committed: the Git window says why".into(), false));
    assert!(view(&mut t).unwrap().contains("gone.txt"));
    // Commit and Push: committed though there is nowhere to push it
    t.apply(vec![Act::Commit(r.root(), git::ToCommit { files: vec![file("b.txt", Change::Untracked)], merging: false, message: "fifth".into() }, true)]);
    assert_eq!(view(&mut t), None, "an old failure isn't this one's");
    git_ends(&mut t);
    assert!(t.toast().starts_with("Committed ") && t.toast().contains("Not pushed"), "{}", t.toast());
    assert_eq!(r.git(&["log", "--format=%s", "-1"]), "fifth");
}

#[test]
fn act_push_ask() {
    let mut t = t("push-ask");
    let (_, r) = git_tab(&mut t, "act-push-ask");
    r.git(&["init", "-q", "--bare", "../there.git"]);
    r.git(&["remote", "add", "origin", "../there.git"]);
    t.apply(vec![Act::PushAsk(r.root())]);
    git_ends(&mut t);
    let (root, p) = t.app.v.push_ask.clone().expect("it is shown first");
    assert_eq!((root, p.to.as_str(), p.new, p.commits.len(), t.app.v.dialog_open()), (r.root(), "main", true, 2, true));
    assert_eq!(r.git(&["ls-remote", "origin"]), "", "nothing is sent before it is confirmed");
    t.frame(&[]); // the dialog draws
}

#[test]
fn act_patch_ask() {
    let mut t = t("patch-ask");
    let (_, r) = git_tab(&mut t, "act-patch-ask");
    let of = crate::git::PatchOf::Commits(vec![r.git(&["rev-parse", "HEAD"])]);
    let ask = || Act::PatchAsk(r.root(), of.clone(), "Fix: the parser".into());
    t.apply(vec![ask()]);
    let work = PathBuf::from(t.work());
    let path = |t: &T| PathBuf::from(cs::folders::expand(&t.app.v.patch_dlg.as_ref().unwrap().path, &cs::home()));
    assert_eq!(path(&t), work.join("Fix_the_parser.patch"));
    assert!(t.app.v.dialog_open() && !path(&t).exists(), "nothing is written before it is said where");
    // a name that is taken; and the folder used last
    std::fs::write(path(&t), "mine").unwrap();
    t.apply(vec![ask()]);
    assert_eq!(path(&t), work.join("Fix_the_parser-2.patch"));
    t.app.v.ui.patch_dir = Some(t.root.to_string_lossy().into());
    t.apply(vec![ask()]);
    assert_eq!(path(&t), t.root.join("Fix_the_parser.patch"));
    // Esc: nothing
    for _ in 0..3 {
        t.frame(&[]);
    }
    press(&mut t, Key::Escape);
    assert!(t.app.v.patch_dlg.is_none() && t.app.m.git_busy.is_none());
}

#[test]
fn act_patch_make() {
    let mut t = t("patch-make");
    let (_, r) = git_tab(&mut t, "act-patch-make");
    let of = crate::git::PatchOf::Commits(vec![r.git(&["rev-parse", "HEAD"])]);
    t.apply(vec![Act::PatchAsk(r.root(), of.clone(), "second".into())]);
    let file = PathBuf::from(t.work()).join("second.patch");
    // Enter in the dialog
    for _ in 0..3 {
        t.frame(&[]);
    }
    press(&mut t, Key::Enter);
    assert_eq!(t.app.running(), 0, "it changes nothing: quitting needn't wait for it");
    git_ends(&mut t);
    assert!(std::fs::read_to_string(&file).unwrap().contains("Subject: [PATCH] second"));
    assert!(t.toast().starts_with("Saved ") && t.toast().ends_with("second.patch") && t.app.v.patch_dlg.is_none(), "{}", t.toast());
    assert_eq!(t.app.v.ui.patch_dir, Some(t.work()));
    // a file that is there is never replaced, and the dialog says so
    t.apply(vec![Act::PatchAsk(r.root(), of.clone(), "second".into())]);
    std::fs::write(&file, "mine").unwrap();
    t.apply(vec![Act::PatchMake(r.root(), of.clone(), Some(file.to_string_lossy().into()))]);
    git_ends(&mut t);
    assert!(t.app.v.patch_dlg.as_ref().unwrap().why.contains("already"));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "mine");
    t.apply(vec![Act::PatchMake(r.root(), of.clone(), Some("fix.patch".into()))]);
    assert!(t.app.m.git_busy.is_none() && t.app.v.patch_dlg.as_ref().unwrap().why.contains("whole path"));
    // the clipboard
    t.apply(vec![Act::PatchMake(r.root(), of, None)]);
    let mut copied: Vec<String> = vec![];
    assert!(eventually(|| {
        t.ctx.begin_pass(egui::RawInput::default());
        t.app.git_done(&t.ctx);
        let mut out = t.ctx.end_pass();
        out.textures_delta.clear();
        copied.extend(out.platform_output.commands.iter().filter_map(|c| if let egui::OutputCommand::CopyText(t) = c { Some(t.clone()) } else { None }));
        t.app.m.git_busy.is_none()
    }));
    assert!(copied.len() == 1 && copied[0].contains("Subject: [PATCH] second"));
    assert_eq!((t.toast().as_str(), t.app.v.patch_dlg.is_none()), ("Copied the patch of 1 commit", true));
}

#[test]
fn keys_meant_for_claude_never_confirm_a_push() {
    let mut t = t("push-keys");
    let (_, r) = git_tab(&mut t, "app-push-keys");
    r.git(&["init", "-q", "--bare", "../there.git"]);
    r.git(&["remote", "add", "origin", "../there.git"]);
    t.frame(&[]);
    // it comes up by itself, a while after it was asked for
    t.apply(vec![Act::PushAsk(r.root())]);
    git_ends(&mut t);
    for _ in 0..3 {
        t.frame(&[]);
    }
    for key in [Key::Space, Key::Enter] {
        press(&mut t, key);
    }
    assert!(t.app.v.push_ask.is_some() && t.app.m.git_busy.is_none(), "it still asks");
    // Esc, and the keyboard is Claude's again
    press(&mut t, Key::Escape);
    t.frame(&[]);
    assert!(t.app.v.push_ask.is_none() && t.app.m.git_busy.is_none() && t.app.v.claude_focus);
    // chosen with Tab it can be pressed
    t.apply(vec![Act::PushAsk(r.root())]);
    git_ends(&mut t);
    for _ in 0..3 {
        t.frame(&[]);
    }
    for key in [Key::Tab, Key::Enter] {
        press(&mut t, key);
    }
    git_ends(&mut t);
    assert_eq!((t.toast(), t.app.v.push_ask.is_none()), ("Pushed to origin/main".into(), true));
    t.frame(&[]);
    assert!(t.app.v.claude_focus);
}

#[test]
fn the_git_window_stays_on_the_repo_it_was_opened_on() {
    let mut t = t("git-at");
    let (i, _r) = git_tab(&mut t, "app-git-at");
    let id = t.app.m.tabs[i].id;
    let path = t.app.m.sessions[0].path.clone();
    t.app.v.sel = Some(i);
    t.app.m.watch = crate::subtasks::Watch::new(&t.ctx, false); // what it has read is said here
    // its transcript isn't read yet (the app just started): what the reader has is the session's folder's
    t.app.m.git.data.root = Some("/r/folder".into());
    t.tick();
    assert_eq!(t.app.m.tabs[i].git_at, None);
    t.app.m.watch.repos.insert(path.clone(), vec!["/r/new".into(), "/r/old".into()]);
    t.tick();
    assert_eq!(t.app.m.tabs[i].git_at.as_deref(), Some("/r/new"));
    // Claude goes elsewhere: it stays; picked, it goes there, though the reader's data is the old one's still
    t.app.m.watch.repos.insert(path.clone(), vec!["/r/old".into(), "/r/new".into()]);
    t.tick();
    assert_eq!(t.app.git_want(i).pick.as_deref(), Some("/r/new"));
    t.apply(vec![Act::GitRepo(id, Some("/r/old".into()))]);
    t.tick();
    assert_eq!((&t.app.m.tabs[i].git_pick, t.app.git_want(i).pick.as_deref()), (&None, Some("/r/old")));
    // hidden: the status bar's branch is of the repo Claude works in, wherever that is now
    t.app.m.watch.repos.insert(path.clone(), vec!["/r/new".into()]);
    t.apply(vec![Act::Tool(id, Tool::Git, false)]);
    assert_eq!(t.app.git_want(i).pick, None);
    // opened anew: where Claude works now
    t.apply(vec![Act::Tool(id, Tool::Git, true)]);
    t.tick();
    assert_eq!(t.app.git_want(i).pick.as_deref(), Some("/r/new"));
    // a session that worked in no repo: its folder's, once the reader says which
    t.app.m.watch.repos.insert(path, vec![]);
    t.app.m.tabs[i].git_at = None;
    t.app.m.git.data = Data { tab: id, repos: vec!["/r/folder".into()], root: Some("/r/folder".into()), ..Default::default() };
    t.tick();
    assert_eq!(t.app.m.tabs[i].git_at.as_deref(), Some("/r/folder"));
}

#[test]
fn a_push_planned_before_a_new_commit_is_shown_again() {
    let mut t = t("push-moved");
    let (_, r) = git_tab(&mut t, "app-push-moved");
    r.git(&["init", "-q", "--bare", "../there.git"]);
    r.git(&["remote", "add", "origin", "../there.git"]);
    t.apply(vec![Act::PushAsk(r.root())]);
    git_ends(&mut t);
    let (root, p) = t.app.v.push_ask.take().unwrap();
    r.write("a.txt", "Claude's\n");
    r.commit("third");
    t.apply(vec![Act::PushNow(root, p)]);
    git_ends(&mut t);
    let (_, p) = t.app.v.push_ask.as_ref().expect("asked again");
    assert_eq!((p.commits.len(), r.git(&["ls-remote", "origin"])), (3, String::new()));
    assert!(t.toast().contains("main has changed"), "{}", t.toast());
}

#[test]
fn quitting_and_restarting_wait_for_a_commit() {
    let mut t = t("busy-git");
    let (_, r) = git_tab(&mut t, "app-busy");
    // reading isn't worth waiting for
    t.app.m.git_busy = Some("Reading…".into());
    assert_eq!(t.app.running(), 0);
    t.app.m.git_busy = Some("Committing…".into());
    assert_eq!(t.app.running(), 1);
    let cmds = t.apply(vec![Act::Quit]);
    assert!(t.app.v.quit_ask && !closes(&cmds));
    t.frame(&[]); // it draws
    t.app.v.quit_ask = false;
    let cmds = t.apply(vec![Act::Restart]);
    assert!(!t.app.m.allow_quit && !closes(&cmds));
    assert!(!crate::ptyd::RESTART.load(std::sync::atomic::Ordering::Relaxed) && t.toast().contains("Committing…"), "{}", t.toast());
    t.app.m.git_busy = None;
    // a message being written comes back with the app
    let file = t.root.join("ui.json");
    t.app.v.ui_file = Some(file.clone());
    t.app.v.git.insert(r.root(), GitView::with("half a message".into()));
    t.app.v.git.insert("/r/none".into(), GitView::default());
    t.apply(vec![Act::QuitNow]);
    let ui: UiPrefs = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(ui.drafts.len(), 1);
    let v = View::new(ui, None, false);
    assert_eq!(v.git[&r.root()].draft(), Some("half a message"));
}

#[test]
fn close_in_the_git_window_hides_it() {
    let mut t = t("git-close");
    let (i, _r) = git_tab(&mut t, "app-git-close");
    t.app.v.sel = Some(i);
    t.frame(&[]);
    // the keyboard is the window's: a click in its fields took it from Claude
    t.ctx.memory_mut(|m| m.stop_text_input());
    t.frame(&[]);
    t.frame(&[(APP, Key::W)]);
    assert_eq!((t.app.m.tabs.len(), open(&t, i), t.app.v.close_ask), (1, (false, false, None), None));
    // Claude's: the session, as ever
    t.apply(vec![Act::Tool(t.app.m.tabs[i].id, Tool::Git, true)]);
    t.frame(&[]);
    t.frame(&[]);
    t.frame(&[(APP, Key::W)]);
    assert!(t.app.m.tabs.is_empty() || t.app.v.close_ask.is_some());
}

#[test]
fn act_push_now() {
    let mut t = t("push-now");
    let (_, r) = git_tab(&mut t, "act-push-now");
    r.git(&["init", "-q", "--bare", "../there.git"]);
    r.git(&["remote", "add", "origin", "../there.git"]);
    let plan = |r: &Repo| {
        let root = r.root();
        crate::git::tests::on(move |b| git::push_plan(b, &root).unwrap())
    };
    t.apply(vec![Act::PushNow(r.root(), plan(&r))]);
    git_ends(&mut t);
    assert_eq!(t.toast(), "Pushed to origin/main");
    assert!(r.git(&["ls-remote", "origin"]).starts_with(&r.git(&["rev-parse", "HEAD"])));
    // all there: said, no question
    t.apply(vec![Act::PushAsk(r.root())]);
    git_ends(&mut t);
    assert_eq!((t.toast(), t.app.v.push_ask.is_some()), ("Nothing to push: origin/main has it all".into(), false));
    // refused: why, in the window
    r.write("a.txt", "three\n");
    r.commit("third");
    let p = plan(&r);
    r.git(&["remote", "set-url", "origin", "../nowhere.git"]);
    t.apply(vec![Act::PushNow(r.root(), p)]);
    git_ends(&mut t);
    assert_eq!(t.toast(), "The push didn't go through: the Git window says why");
    let v = &t.app.v.git[&r.root()];
    assert!(v.failed.as_ref().unwrap().contains("nowhere.git"));
    assert!(v.local, "the tab that says why, though it was asked for from the log");
}
