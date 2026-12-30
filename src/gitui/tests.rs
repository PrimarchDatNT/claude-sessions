use crate::git::{Change, Commit, Data, DiffOf, File, Local, Log, Patch, PatchOf, RefKind, ToCommit};
use crate::gitui::{Ask, Cols, Filter, GitView, Look, Only, window};
use crate::gitui::branches::{branch_menu, branch_menu_closed};
use crate::gitui::diff::{DiffView, diff_pane};
use crate::gitui::history::{labels, reflow, when};
use crate::graph;
use crate::theme::{self, Palette};
use eframe::egui::{self, Key, Pos2, Rect, pos2, vec2};
use std::sync::Arc;
use crate::git::Ref;
use crate::git::tests::file;
use egui::{Event, Modifiers as M, PointerButton};

fn commit(hash: &str, parents: &[&str], author: &str, time: i64, subject: &str) -> Commit {
    let parents = parents.iter().map(|p| p.to_string()).collect();
    Commit { hash: hash.into(), parents, author: author.into(), email: "a@b".into(), time, subject: subject.into(), body: String::new() }
}

fn at(kind: RefKind, name: &str, hash: &str, upstream: Option<&str>) -> Ref {
    Ref { kind, name: name.into(), hash: hash.into(), upstream: upstream.map(String::from), ahead: 0, behind: 0 }
}

/// main: a merge of `side` (cccc) on dddd
fn data() -> Data {
    let now = jiff::Timestamp::now().as_second();
    let commits = vec![
        commit("aaaa1111", &["bbbb1111", "cccc1111"], "Ann", now - 60, "Merge side"),
        commit("cccc1111", &["dddd1111"], "Bob", now - 120, "Fix the parser"),
        commit("bbbb1111", &["dddd1111"], "Ann", now - 3 * 86400, "Add a test"),
        commit("dddd1111", &[], "Ann", now - 40 * 86400, "First"),
    ];
    let refs = vec![at(RefKind::Local, "main", "aaaa1111", Some("origin/main")), at(RefKind::Local, "side/x", "cccc1111", None), at(RefKind::Remote, "origin/main", "aaaa1111", None), at(RefKind::Tag, "v1", "dddd1111", None)];
    let log = Log { head: Some("aaaa1111".into()), branch: Some("main".into()), refs, commits, more: false };
    let files = vec![file("src/app.rs", Change::Modified), file("src/new.rs", Change::Added), file("README.md", Change::Modified)];
    Data { tab: 1, repos: vec!["/r/app".into()], root: Some("/r/app".into()), branch: Some("main".into()), log: Some(Arc::new(log)), files: Some(("aaaa1111".into(), Arc::new(files))), ..Default::default() }
}

fn changes(files: Vec<File>, merging: bool, message: &str) -> Option<Arc<Local>> {
    Some(Arc::new(Local { files, merging, message: message.into() }))
}

/// The window on a context of its own.
struct Screen {
    ctx: egui::Context,
    d: Data,
    v: GitView,
    cols: Cols,
    texts: Vec<(String, Rect)>,
    time: f64,
    size: egui::Vec2,
}

impl Screen {
    fn new(d: Data) -> Screen {
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx, None);
        let mut s = Screen { ctx, d, v: GitView::default(), cols: Cols::default(), texts: vec![], time: 0.0, size: vec2(1400.0, 600.0) };
        s.frame(vec![]);
        s.frame(vec![]);
        s
    }

    fn draw(&mut self, events: Vec<Event>, f: &mut dyn FnMut(&mut egui::Ui, &Data, &mut GitView, &mut Cols)) {
        let screen = Rect::from_min_size(Pos2::ZERO, self.size);
        self.time += 1.0 / 60.0;
        let input = egui::RawInput { screen_rect: Some(screen), time: Some(self.time), events, focused: true, ..Default::default() };
        let mut out = self.ctx.clone().run_ui(input, |ui| f(ui, &self.d, &mut self.v, &mut self.cols));
        out.textures_delta.clear();
        self.texts.clear();
        fn texts(s: &egui::Shape, clip: Rect, to: &mut Vec<(String, Rect)>) {
            match s {
                egui::Shape::Text(t) if clip.intersects(t.visual_bounding_rect()) => to.push((t.galley.job.text.to_string(), t.visual_bounding_rect())),
                egui::Shape::Vec(v) => v.iter().for_each(|s| texts(s, clip, to)),
                _ => {}
            }
        }
        for s in &out.shapes {
            texts(&s.shape, s.clip_rect, &mut self.texts);
        }
    }

    fn frame(&mut self, events: Vec<Event>) -> Option<Ask> {
        let mut ask = None;
        let pal = Palette::default();
        self.draw(events, &mut |ui, d, v, cols| {
            let keys = ui.memory(|m| m.focused().is_none());
            ask = window(ui, ui.max_rect(), &Look { d, open: None, busy: None, pal: &pal, keys }, v, cols).0;
        });
        ask
    }

    fn has(&self, text: &str) -> bool {
        self.texts.iter().any(|t| t.0 == text)
    }

    fn at(&self, text: &str) -> Pos2 {
        self.texts.iter().find(|t| t.0 == text).unwrap_or_else(|| panic!("{text:?} isn't drawn: {:?}", self.texts.iter().map(|t| &t.0).collect::<Vec<_>>())).1.center()
    }

    fn click(&mut self, pos: Pos2) -> Option<Ask> {
        let button = |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: M::NONE };
        let a = self.frame(vec![Event::PointerMoved(pos), button(true)]);
        let b = self.frame(vec![button(false)]);
        let c = self.frame(vec![]);
        a.or(b).or(c)
    }

    fn key(&mut self, modifiers: M, key: Key) -> Option<Ask> {
        self.frame(vec![Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }])
    }
}

#[test]
fn a_click_on_a_file_opens_its_diff() {
    let mut s = Screen::new(data());
    assert_eq!(s.v.wants_commit().as_deref(), Some("aaaa1111"), "the newest one is picked");
    let at = s.at("new.rs");
    assert_eq!(s.click(at), Some(Ask::Open(DiffOf::Commit { hash: "aaaa1111".into(), file: file("src/new.rs", Change::Added) })));
    // another commit: its files are asked for, and those of the first one aren't shown as its
    let at = s.at("Fix the parser");
    assert_eq!(s.click(at), None);
    assert_eq!(s.v.wants_commit().as_deref(), Some("cccc1111"));
    assert!(!s.has("new.rs"));
    // ↓ goes on from it, Enter opens its first file once they are in
    s.key(M::NONE, Key::ArrowDown);
    assert_eq!(s.v.wants_commit().as_deref(), Some("bbbb1111"));
    assert_eq!(s.key(M::NONE, Key::Enter), None);
    s.d.files = Some(("bbbb1111".into(), Arc::new(vec![file("t.rs", Change::Added)])));
    assert_eq!(s.frame(vec![]), Some(Ask::Open(DiffOf::Commit { hash: "bbbb1111".into(), file: file("t.rs", Change::Added) })));
    assert_eq!(s.frame(vec![]), None, "once");
    // a folder folds
    s.d.files = Some(("bbbb1111".into(), Arc::new(vec![file("a/b/t.rs", Change::Added), file("a/b/u.rs", Change::Added)])));
    s.frame(vec![]);
    let at = s.at("a/b");
    s.click(at);
    assert!(s.has("a/b") && !s.has("t.rs"));
    // a local change
    s.d.local = changes(vec![file("x.rs", Change::Modified)], false, "");
    s.v.local = true;
    s.frame(vec![]);
    let at = s.at("x.rs");
    assert_eq!(s.click(at), Some(Ask::Open(DiffOf::Local { file: file("x.rs", Change::Modified) })));
}

#[test]
fn commits_what_is_ticked() {
    let mut d = data();
    d.local = changes(vec![file("a.rs", Change::Modified), file("b.rs", Change::Deleted), file("new.rs", Change::Untracked)], false, "");
    let mut s = Screen::new(d);
    s.v.local = true;
    s.frame(vec![]);
    s.frame(vec![]);
    let button = s.at("Commit");
    assert_eq!(s.click(button), None, "no message yet");
    // b.rs left out, the new one taken: a click on the box, left of the icon
    for f in ["b.rs", "new.rs"] {
        let r = s.texts.iter().find(|t| t.0 == f).unwrap().1;
        assert_eq!(s.click(pos2(r.left() - 32.0, r.center().y)), None);
    }
    s.v.message = "Two files".into();
    s.frame(vec![]);
    let ask = |push| Ask::Commit(ToCommit { files: vec![file("a.rs", Change::Modified), file("new.rs", Change::Untracked)], merging: false, message: "Two files".into() }, push);
    assert_eq!(s.click(button), Some(ask(false)));
    let push = s.at("Commit and Push…");
    assert_eq!(s.click(push), Some(ask(true)));
    // from the message with the keyboard; Enter alone is a line of it
    let field = s.at("Two files");
    s.click(field);
    assert_eq!(s.key(M::COMMAND, Key::Enter), Some(ask(false)));
    assert_eq!(s.v.message, "Two files");
    assert_eq!(s.key(M::NONE, Key::Enter), None);
    assert!(s.v.message.contains('\n'));
    // the message stays until its commit is made, the next one typed meanwhile too
    s.v.committed(&ToCommit { message: "Two files".into(), ..Default::default() });
    assert!(!s.v.message.is_empty());
    let what = ToCommit { files: vec![file("a.rs", Change::Modified)], merging: false, message: s.v.message.clone() };
    s.v.committed(&what);
    assert_eq!(s.v.message, "");
    // b.rs is still left out, after the list was empty for a while too (a stash, and back)
    for files in [vec![], vec![file("a.rs", Change::Modified), file("b.rs", Change::Deleted)]] {
        s.d.local = changes(files, false, "");
        s.frame(vec![]);
    }
    assert!(!s.v.ticked(&file("b.rs", Change::Deleted)));
    // what was committed starts over
    s.v.ticks.insert("a.rs".into(), true);
    s.v.committed(&what);
    assert!(!s.v.ticks.contains_key("a.rs") && s.v.ticks.contains_key("b.rs"), "{:?}", s.v.ticks);
}

#[test]
fn a_merge_ended_elsewhere_takes_its_message_along() {
    let mut s = Screen::new(data());
    s.v.local = true;
    s.d.local = changes(vec![file("a.rs", Change::Modified)], true, "Merge branch 'x'");
    s.frame(vec![]);
    assert_eq!((s.v.message.as_str(), s.v.draft()), ("Merge branch 'x'", None));
    s.d.local = changes(vec![], false, "");
    s.frame(vec![]);
    assert_eq!(s.v.message, "", "it isn't the next commit's");
    // one written by hand stays
    s.d.local = changes(vec![], true, "Merge branch 'x'");
    s.frame(vec![]);
    s.v.message.push_str(" by hand");
    s.d.local = changes(vec![], false, "");
    s.frame(vec![]);
    assert_eq!((s.v.message.as_str(), s.v.draft()), ("Merge branch 'x' by hand", Some("Merge branch 'x' by hand")));
}

#[test]
fn local_changes_that_cannot_be_read_say_why() {
    let mut s = Screen::new(data());
    s.v.local = true;
    s.d.err = Some("fatal: index file corrupt".into());
    s.frame(vec![]);
    assert!(s.has("fatal: index file corrupt"), "{:?}", s.texts);
}

#[test]
fn the_message_is_undone_in_its_own_repo_only() {
    let undo = Event::Key { key: Key::Z, physical_key: None, pressed: true, repeat: false, modifiers: M::COMMAND };
    let mut s = Screen::new(data());
    s.v.local = true;
    s.d.local = changes(vec![file("a.rs", Change::Modified)], false, "");
    s.frame(vec![]);
    let at = s.at("Commit Message");
    s.click(at);
    for t in ["fix", " the", " parser"] {
        s.frame(vec![Event::Text(t.into())]);
        s.time += 3.0;
        s.frame(vec![]);
    }
    assert_eq!(s.v.message, "fix the parser");
    // another repo's window, and an undo in it
    s.v = GitView { local: true, ..Default::default() };
    s.d.root = Some("/r/other".into());
    s.frame(vec![]);
    let at = s.at("Commit Message");
    s.click(at);
    s.frame(vec![undo]);
    assert_eq!(s.v.message, "", "the other repo's text came back");
}

#[test]
fn enter_opens_the_file_listed_first() {
    let mut s = Screen::new(data());
    // as git lists them, and as the tree shows them: folders first
    assert_eq!(s.d.files.as_ref().unwrap().1[0].path, "src/app.rs");
    let files = vec![file("README.md", Change::Modified), file("src/app.rs", Change::Modified)];
    s.d.files = Some(("aaaa1111".into(), Arc::new(files.clone())));
    s.v.commit = Some("aaaa1111".into());
    assert_eq!(s.v.first(&s.d).unwrap().file().path, "src/app.rs");
    s.v.local = true;
    s.d.local = changes(vec![file("a new one", Change::Untracked), files[0].clone(), files[1].clone()], false, "");
    assert_eq!(s.v.first(&s.d).unwrap().file().path, "src/app.rs", "the unversioned ones are listed last");
}

#[test]
fn a_merge_is_committed_whole_and_only_without_conflicts() {
    let mut d = data();
    d.local = changes(vec![file("a.rs", Change::Conflict), file("b.rs", Change::Modified)], true, "Merge branch 'x'");
    let mut s = Screen::new(d);
    s.v.local = true;
    s.frame(vec![]);
    s.frame(vec![]);
    assert_eq!(s.v.message, "Merge branch 'x'", "git's own message to start from");
    let button = s.at("Commit");
    assert_eq!(s.click(button), None, "a conflict is left");
    s.d.local = changes(vec![], true, "Merge branch 'x'");
    s.frame(vec![]);
    assert_eq!(s.click(button), Some(Ask::Commit(ToCommit { files: vec![], merging: true, message: "Merge branch 'x'".into() }, false)));
    // cleared by hand it stays so
    s.v.message.clear();
    s.d.local = changes(vec![file("b.rs", Change::Modified)], true, "Merge branch 'x'");
    s.frame(vec![]);
    assert_eq!(s.v.message, "");
}

/// The status bar's list: the branches alone, searched, and one picked by a click or Enter.
#[test]
fn the_branch_menu_picks_a_branch() {
    let mut s = Screen::new(data());
    let draw = |s: &mut Screen, events: Vec<Event>, fresh: bool| {
        let mut picked = false;
        s.draw(events, &mut |ui, d, v, _| picked = branch_menu(ui, d, v, fresh, &Palette::default()));
        picked
    };
    let click = |s: &mut Screen, text: &str| {
        let pos = s.at(text);
        let button = |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: M::NONE };
        draw(s, vec![Event::PointerMoved(pos), button(true)], false) | draw(s, vec![button(false)], false)
    };
    let enter = || vec![Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: M::NONE }];
    draw(&mut s, vec![], true);
    draw(&mut s, vec![], false);
    assert!(s.has("main") && s.has("side") && s.has("x") && s.has("Remote") && !s.has("v1") && !s.has("HEAD (Current Branch)"));
    assert!(s.at("main").y < s.at("x").y, "the one checked out first");
    // a folder folds; what is searched for is shown all the same
    assert!(!click(&mut s, "side"));
    draw(&mut s, vec![], false);
    assert!(!s.has("x"));
    draw(&mut s, vec![Event::Text("SIDE".into())], false);
    draw(&mut s, vec![], false);
    assert!(s.has("x") && !s.has("main"), "typed without a click in the field");
    // picked: the log, by it alone
    s.v.local = true;
    s.v.filter = Filter { text: "zzz".into(), path: "src".into(), ..Filter::default() };
    assert!(click(&mut s, "x"));
    assert_eq!((s.v.local, &s.v.filter), (false, &Filter { branch: Some(Only::Ref(RefKind::Local, "side/x".into())), ..Filter::default() }));
    branch_menu_closed(&mut s.v);
    s.frame(vec![]);
    s.frame(vec![]);
    assert!(s.has("Fix the parser") && !s.has("Merge side"));
    // Enter: the first one that matches; none, nothing
    draw(&mut s, vec![], true);
    draw(&mut s, vec![Event::Text("origin".into())], false);
    assert!(draw(&mut s, enter(), false));
    assert_eq!(s.v.filter.branch, Some(Only::Ref(RefKind::Remote, "origin/main".into())));
    draw(&mut s, vec![], true);
    draw(&mut s, vec![Event::Text("nope".into())], false);
    assert!(!draw(&mut s, enter(), false) && s.has("No branch matches"));
    // before git has answered
    s.d.log = None;
    draw(&mut s, vec![], false);
    assert!(s.has("Reading…"));
}

/// The column at the right of Claude: one part above the other, everything still there to click.
#[test]
fn a_narrow_window_has_its_parts_one_above_the_other() {
    let mut s = Screen::new(data());
    let resize = |s: &mut Screen, w: f32| {
        s.size = vec2(w, 800.0);
        for _ in 0..3 {
            s.frame(vec![]);
        }
    };
    let (commit, file_) = (s.at("First"), s.at("new.rs"));
    assert!(s.has("Remote") && file_.x > commit.x && file_.y < 300.0, "wide: side by side");
    resize(&mut s, 440.0);
    let (commit, file_) = (s.at("First"), s.at("new.rs"));
    assert!(!s.has("Remote") && commit.x < 220.0 && file_.x < 220.0 && file_.y > 400.0, "{commit} {file_}");
    assert_eq!(s.click(file_), Some(Ask::Open(DiffOf::Commit { hash: "aaaa1111".into(), file: file("src/new.rs", Change::Added) })));
    resize(&mut s, 700.0);
    assert!(s.has("Remote") && s.at("new.rs").y > 400.0, "room for the branches too");
    // the line between them drags, and is kept
    let y = 800.0 - 800.0 * 0.42;
    let button = |y: f32, pressed| Event::PointerButton { pos: pos2(300.0, y), button: PointerButton::Primary, pressed, modifiers: M::NONE };
    s.frame(vec![Event::PointerMoved(pos2(300.0, y))]);
    s.frame(vec![button(y, true)]);
    s.frame(vec![Event::PointerMoved(pos2(300.0, 600.0))]);
    s.frame(vec![button(600.0, false)]);
    assert_eq!((s.cols.files_h, s.cols.files), (200.0, 0.0));
    // local changes: the message is under the files
    s.v.local = true;
    s.d.local = changes(vec![file("a.rs", Change::Modified)], false, "");
    resize(&mut s, 440.0);
    let (file_, button) = (s.at("a.rs"), s.at("Commit"));
    assert!(file_.y < 200.0 && button.y > 760.0 && button.x < 100.0, "{file_} {button}");
    assert!(s.has("Commit and Push…"));
}

#[test]
fn picks_commits_for_a_patch() {
    let mut s = Screen::new(data());
    let of = |s: &Screen| match s.v.patch_of(&s.d) {
        Some((PatchOf::Commits(c), name)) => (c.iter().map(|h| h[..4].to_string()).collect::<Vec<_>>().join(" "), name),
        other => panic!("{other:?}"),
    };
    assert_eq!(s.v.patch_of(&s.d), None, "a merge has no patch of its own");
    let click = |s: &mut Screen, text: &str, modifiers: M| {
        let pos = s.at(text);
        let button = |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers };
        for e in [vec![Event::PointerMoved(pos)], vec![Event::ModifiersChanged(modifiers), button(true)], vec![button(false)], vec![Event::ModifiersChanged(M::NONE)]] {
            s.frame(e);
        }
    };
    click(&mut s, "Fix the parser", M::NONE);
    assert_eq!(of(&s), ("cccc".into(), "Fix the parser".into()));
    click(&mut s, "First", M::COMMAND);
    assert_eq!(of(&s), ("cccc dddd".into(), "2 commits Fix the parser".into()), "newest first");
    assert_eq!(s.v.wants_commit().as_deref(), Some("dddd1111"), "the last one clicked is shown");
    click(&mut s, "First", M::COMMAND);
    assert_eq!(of(&s).0, "cccc", "let go");
    // ⇧: all of them from the last one clicked; the merge is left out
    click(&mut s, "Merge side", M::NONE);
    click(&mut s, "Add a test", M::SHIFT);
    assert_eq!(of(&s).0, "cccc bbbb");
    click(&mut s, "First", M::SHIFT);
    assert_eq!(of(&s).0, "cccc bbbb dddd", "from the same one");
    click(&mut s, "First", M::NONE);
    assert_eq!(of(&s).0, "dddd", "it alone");
    // local changes: what is ticked
    s.v.local = true;
    s.d.local = changes(vec![file("a.rs", Change::Modified), file("new.rs", Change::Untracked), file("clash", Change::Conflict)], false, "");
    assert_eq!(s.v.patch_of(&s.d), Some((PatchOf::Local(vec![file("a.rs", Change::Modified)]), "app changes".into())));
    s.v.ticks.insert("a.rs".into(), false);
    assert_eq!(s.v.patch_of(&s.d), None);
}

#[test]
fn filters() {
    let d = data();
    let log = d.log.clone().unwrap();
    let mut v = GitView::default();
    let list = |v: &mut GitView, d: &Data| {
        v.show(&log, d);
        let s = v.shown.as_ref().unwrap();
        (s.list.clone(), s.rows.is_some())
    };
    assert_eq!(list(&mut v, &d), (vec![0, 1, 2, 3], true));
    v.filter.text = "PARSER".into();
    assert_eq!(list(&mut v, &d), (vec![1], false), "the graph's lines would lead nowhere");
    v.filter.text = "dddd".into();
    assert_eq!(list(&mut v, &d).0, [3], "a hash");
    v.filter = Filter { user: Some("Ann".into()), days: Some(7), ..Default::default() };
    assert_eq!(list(&mut v, &d).0, [0, 2]);
    v.filter = Filter { branch: Some(Only::Ref(RefKind::Local, "side/x".into())), ..Default::default() };
    assert_eq!(list(&mut v, &d), (vec![1, 3], true), "a branch keeps its graph");
    v.filter.branch = Some(Only::Ref(RefKind::Local, "gone".into()));
    assert!(list(&mut v, &d).0.is_empty(), "deleted meanwhile");
    // a path: once git said which commits touch it, and for that path only
    v.filter = Filter { path: "src/".into(), ..Default::default() };
    assert!(list(&mut v, &d).0.is_empty());
    let mut d = d.clone();
    d.paths = Some(("docs".into(), Arc::new(["aaaa1111".to_string()].into())));
    assert!(list(&mut v, &d).0.is_empty());
    d.paths = Some(("src/".into(), Arc::new(["bbbb1111".to_string()].into())));
    assert_eq!(list(&mut v, &d).0, [2]);
}

#[test]
fn the_list_draws_only_its_visible_rows() {
    let mut d = data();
    let commits = (0..5000).map(|n| commit(&format!("{n:08}"), &[&format!("{:08}", n + 1)], "Ann", 1_700_000_000 - n, &format!("commit {n}"))).collect();
    d.log = Some(Arc::new(Log { head: Some("00000000".into()), branch: None, refs: vec![], commits, more: true }));
    let mut s = Screen::new(d);
    let drawn = |s: &Screen| s.texts.iter().filter(|t| t.0.starts_with("commit ")).count();
    assert!((10..40).contains(&drawn(&s)), "{}", drawn(&s));
    let at = s.at("commit 2");
    s.click(at);
    s.key(M::NONE, Key::End);
    s.frame(vec![]);
    assert_eq!(s.v.wants_commit().as_deref(), Some("00004999"));
    assert!(s.has("commit 4999") && drawn(&s) < 40, "scrolled to it");
    s.key(M::NONE, Key::ArrowUp);
    s.frame(vec![]);
    assert_eq!(s.v.wants_commit().as_deref(), Some("00004998"));
}

#[test]
fn says_why_there_is_nothing() {
    let mut s = Screen::new(Data::default());
    assert!(s.texts.iter().any(|t| t.0.starts_with("No git repo here")));
    s.d = Data { root: Some("/r".into()), ..Default::default() };
    s.frame(vec![]);
    assert!(s.has("Reading…"));
    s.d.err = Some("fatal: bad object".into());
    s.frame(vec![]);
    assert!(s.has("fatal: bad object"));
    // a repo with no commit yet
    s.d = Data { root: Some("/r".into()), log: Some(Arc::new(Log { head: None, branch: Some("main".into()), refs: vec![], commits: vec![], more: false })), ..Default::default() };
    s.frame(vec![]);
    assert!(s.has("No commit yet"));
}

#[test]
fn labels_name_a_branch_and_the_one_it_follows_once() {
    let d = data();
    let log = d.log.unwrap();
    let l = labels(&log, &graph::index(&log.commits));
    let names = |i: usize| l.get(&i).map(|v| v.iter().map(|x| x.0.as_str()).collect::<Vec<_>>()).unwrap_or_default();
    assert_eq!(names(0), ["HEAD", "origin & main"]);
    assert_eq!((names(1), names(2), names(3)), (vec!["side/x"], vec![], vec!["v1"]));
}

#[test]
fn a_wrapped_message_is_whole_again() {
    let long = "Every line of this paragraph was wrapped by hand at some column so";
    assert_eq!(reflow(&format!("{long}\nit reads badly in a narrow one.\n\nShort\nlines\n- {long}\n  goes on\n- item\n    code {long}\n    more\n{long}\n10 m")), format!("{long} it reads badly in a narrow one.\n\nShort\nlines\n- {long} goes on\n- item\n    code {long}\n    more\n{long} 10 m"));
}

#[test]
fn dates_say_today_and_yesterday() {
    let now: jiff::ZonedDateTime = "2026-12-30T10:00:00+07:00[Asia/Ho_Chi_Minh]".parse().unwrap();
    let t = |s: &str| when(s.parse::<jiff::Timestamp>().unwrap().as_second(), &now);
    assert_eq!((t("2026-12-30T00:05:00+07:00"), t("2026-12-29T23:59:00+07:00"), t("2026-12-28T09:01:00+07:00")), ("Today 00:05".into(), "Yesterday 23:59".into(), "28/12/26, 09:01".into()));
}

const PATCH: &str = "diff --git a/x.rs b/x.rs\n--- a/x.rs\n+++ b/x.rs\n@@ -1,3 +1,3 @@\n fn a() {}\n-let old = 1;\n+let new = 1;\n fn b() {}\n@@ -90,2 +90,3 @@\n fn y() {}\n+added\n fn z() {}\n";

#[test]
fn esc_closes_the_diff() {
    use crate::beside::{self, Beside, What};
    let mut d = data();
    let of = DiffOf::Commit { hash: "aaaa1111".into(), file: file("src/app.rs", Change::Modified) };
    d.patch = Some((of.clone(), Arc::new(Ok(Patch::Text(PATCH.into())))));
    let mut s = Screen::new(d);
    let mut v = Beside::new(What::Diff(DiffView::new("/r/app".into(), of)));
    let draw = |s: &mut Screen, v: &mut Beside, events: Vec<Event>| {
        let (mut closed, pal) = (false, Palette::default());
        s.draw(events, &mut |ui, d, _, _| closed = beside::pane(ui, v, d, &pal, true) == Some(beside::Ask::Close));
        closed
    };
    let esc = |pressed| Event::Key { key: Key::Escape, physical_key: None, pressed, repeat: false, modifiers: M::NONE };
    draw(&mut s, &mut v, vec![]);
    draw(&mut s, &mut v, vec![]);
    for t in ["let old = 1;", "let new = 1;", "added", "2 differences", "1/3", "src/app.rs", "bbbb1111", "aaaa1111 Merge side"] {
        assert!(s.has(t), "{t}: {:?}", s.texts.iter().map(|t| &t.0).collect::<Vec<_>>());
    }
    assert!(!draw(&mut s, &mut v, vec![esc(true)]), "not before it is released");
    assert!(draw(&mut s, &mut v, vec![esc(false)]));
    // the next file: shown once it is read, never the last one's text under its name
    let next = s.at("1/3") + vec2(30.0, 0.0);
    let button = |pressed| Event::PointerButton { pos: next, button: PointerButton::Primary, pressed, modifiers: M::NONE };
    draw(&mut s, &mut v, vec![Event::PointerMoved(next), button(true)]);
    draw(&mut s, &mut v, vec![button(false)]);
    draw(&mut s, &mut v, vec![]);
    assert_eq!(v.diff().unwrap().of.file().path, "src/new.rs");
    assert!(!s.has("added") && s.has("2/3"));
    // git's answer when there is no text to show
    for (p, says) in [(Ok(Patch::Binary), "A binary file"), (Ok(Patch::Large), "Too large"), (Ok(Patch::Text(String::new())), "An empty file"), (Err("fatal: x".to_string()), "fatal: x")] {
        s.d.patch = Some((v.diff().unwrap().of.clone(), Arc::new(p)));
        draw(&mut s, &mut v, vec![]);
        assert!(s.texts.iter().any(|t| t.0.starts_with(says)), "{says}");
    }
}

#[test]
fn a_markdown_file_is_shown_as_it_reads() {
    let mut d = data();
    let of = |f| DiffOf::Commit { hash: "aaaa1111".into(), file: f };
    let (readme, code) = (of(file("README.md", Change::Modified)), of(file("src/app.rs", Change::Modified)));
    d.patch = Some((readme.clone(), Arc::new(Ok(Patch::Text(PATCH.into())))));
    let mut s = Screen::new(d);
    let mut v = DiffView::new("/r/app".into(), readme.clone());
    let draw = |s: &mut Screen, v: &mut DiffView, events: Vec<Event>| {
        let pal = Palette::default();
        s.draw(events, &mut |ui, d, _, _| {
            diff_pane(ui, v, d, &pal);
        });
    };
    for _ in 0..2 {
        draw(&mut s, &mut v, vec![]);
    }
    assert!(s.has("let new = 1;") && !v.wants_page(), "its differences first");
    let pos = s.at("Preview");
    for pressed in [true, false] {
        draw(&mut s, &mut v, vec![Event::PointerMoved(pos), Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: M::NONE }]);
    }
    draw(&mut s, &mut v, vec![]);
    assert!(v.wants_page() && s.has("Reading…"));
    s.d.page = Some((readme, Arc::new(Ok(Patch::Text("# The title\n\nSome **bold** words\n".into())))));
    for _ in 0..3 {
        draw(&mut s, &mut v, vec![]);
    }
    let all = s.texts.iter().map(|t| t.0.as_str()).collect::<Vec<_>>().join("|");
    assert!(all.contains("The title") && all.contains("bold") && !all.contains("**") && !all.contains("# The"), "{all}");
    // the next file isn't one: its diff; back on it, the page again
    v.step(file("src/app.rs", Change::Modified));
    s.d.patch = Some((code, Arc::new(Ok(Patch::Text(PATCH.into())))));
    for _ in 0..2 {
        draw(&mut s, &mut v, vec![]);
    }
    assert!(!v.wants_page() && !s.has("Preview") && s.has("let new = 1;"));
    v.step(file("README.md", Change::Modified));
    assert!(v.wants_page());
}

#[test]
fn a_local_diff_follows_its_file() {
    let mut d = data();
    let mut f = file("x.rs", Change::Modified);
    f.lines = Some((1, 1));
    d.local = changes(vec![f.clone()], false, "");
    d.patch = Some((DiffOf::Local { file: f.clone() }, Arc::new(Ok(Patch::Text(PATCH.into())))));
    let mut v = DiffView::new("/r/app".into(), DiffOf::Local { file: f.clone() });
    v.take(&d);
    assert_eq!(v.read.as_ref().unwrap().diff.blocks.len(), 2);
    // changed again: asked for as it is now, the old text shown until it is in
    f.lines = Some((5, 1));
    d.local = changes(vec![f.clone()], false, "");
    v.take(&d);
    assert_eq!((v.of.file(), v.read.is_some()), (&f, true));
    // committed meanwhile: what is shown stays
    d.local = changes(vec![], false, "");
    v.take(&d);
    assert!(v.read.is_some());
    // another repo's data isn't its
    d.root = Some("/other".into());
    d.patch = Some((DiffOf::Local { file: f }, Arc::new(Ok(Patch::Binary))));
    d.local = changes(vec![file("y.rs", Change::Modified)], false, "");
    v.take(&d);
    assert_eq!((v.read.as_ref().unwrap().diff.blocks.len(), v.files(&d).len()), (2, 0));
}
