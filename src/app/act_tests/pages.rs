//! What opens beside Claude: a diff, a .md file clicked in a terminal.
use crate::app::act::Act;
use crate::app::act_tests::{T, eventually, git_tab, press, shells, t};
use crate::app::keys::MAC;
use crate::app::tab::Tool;
use crate::beside::{Beside, What};
use crate::git::{Change, Data, DiffOf, Log};
use crate::git::tests::file;
use crate::gitui::DiffView;
use eframe::egui::{self, Key, Modifiers, Rect, pos2, vec2};

#[test]
fn a_diff_covers_claude_until_esc() {
    let mut t = t("diff");
    let (i, r) = git_tab(&mut t, "app-diff");
    let id = t.app.m.tabs[i].id;
    t.frame(&[]);
    assert!(!t.app.v.covered(&t.app.m, i));
    let of = DiffOf::Local { file: file("a.txt", Change::Modified) };
    t.app.v.beside.insert(id, Beside::new(What::Diff(DiffView::new(r.root(), of.clone()))));
    assert!(t.app.v.covered(&t.app.m, i), "what Claude says meanwhile counts as unseen");
    assert_eq!(t.app.git_want(i).diff, Some(of));
    t.ctx.memory_mut(|m| m.stop_text_input());
    t.frame(&[]);
    press(&mut t, Key::Escape);
    assert!(t.app.v.beside.is_empty(), "closed");
    assert!(t.app.m.tabs[i].term.focus_next, "the keyboard is Claude's");
    // its session picked again: the diff steps back, its tab stays
    t.app.v.beside.insert(id, Beside::new(What::Diff(DiffView::new(r.root(), DiffOf::Local { file: file("a.txt", Change::Modified) }))));
    t.apply(vec![Act::Select(i)]);
    assert!(!t.app.v.beside[&id].front && !t.app.v.covered(&t.app.m, i));
    assert_eq!(t.app.git_want(i).diff, None, "not read while it isn't shown");
    // Esc in the Git window, nothing being typed: the keyboard goes back to Claude
    t.frame(&[]);
    t.ctx.memory_mut(|m| m.stop_text_input());
    t.frame(&[]);
    assert!(!t.app.m.tabs[i].term.focus_next);
    press(&mut t, Key::Escape);
    assert!(t.app.m.tabs[i].term.focus_next);
    // ⌘W closes the diff shown, not the session
    t.app.v.beside.get_mut(&id).unwrap().front = true;
    t.frame(&[(if MAC { Modifiers::MAC_CMD | Modifiers::COMMAND } else { Modifiers::CTRL | Modifiers::SHIFT }, Key::W)]);
    assert_eq!((t.app.v.beside.len(), t.app.m.tabs.len(), t.app.v.close_ask), (0, 1, None));
    // a log of nothing, a repo gone: drawn all the same
    t.app.m.git.data.log = Some(std::sync::Arc::new(Log { head: None, branch: None, refs: vec![], commits: vec![], more: false }));
    t.frame(&[]);
    t.app.m.git.data = Data { tab: id, ..Default::default() };
    t.frame(&[]);
}

/// A frame drawn with these events, applied; every text on it and where it is.
fn seen(t: &mut T, events: Vec<egui::Event>) -> Vec<(String, Rect)> {
    let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1200.0, 900.0))), events, focused: true, ..Default::default() };
    let mut out = t.ctx.clone().run_ui(input, |ui| t.app.draw(ui));
    out.textures_delta.clear();
    out.shapes.iter().filter_map(|s| if let egui::Shape::Text(t) = &s.shape { Some((t.galley.text().to_string(), t.galley.rect.translate(t.pos.to_vec2()))) } else { None }).collect()
}

/// A click in the middle of `words` where they are drawn, with these keys held.
fn click_on(t: &mut T, words: &str, modifiers: Modifiers) {
    let texts = seen(t, vec![]);
    let (text, r) = texts.iter().find(|(x, _)| x.contains(words)).unwrap_or_else(|| panic!("no {words} in {texts:?}"));
    let before = text[..text.find(words).unwrap()].chars().count() + words.chars().count() / 2;
    let pos = pos2(r.left() + r.width() * (before as f32 + 0.5) / text.chars().count() as f32, r.center().y);
    seen(t, vec![egui::Event::ModifiersChanged(modifiers), egui::Event::PointerMoved(pos)]);
    for pressed in [true, false] {
        seen(t, vec![egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers }]);
    }
    seen(t, vec![egui::Event::ModifiersChanged(Modifiers::NONE)]);
    (0..30).for_each(|_| drop(seen(t, vec![]))); // half a second: the next one isn't its double click
}

/// ⌘+click (Ctrl+click elsewhere) on a .md file's name in Claude's terminal: it is drawn in the terminal's place.
#[test]
fn act_page() {
    let mut t = t("page");
    std::fs::create_dir_all(t.root.join("work/docs")).unwrap();
    std::fs::write(t.root.join("work/docs/plan.md"), "# The plan\n\nSome **bold** words\n").unwrap();
    let i = t.tab(Some("s-alpha"));
    let id = t.app.m.tabs[i].id;
    t.frame(&[]);
    // as in Claude's full-screen view, which has the mouse
    t.app.m.tabs[i].term.write(b"\x1b[?1049h\x1b[?1002h\x1b[?1006hread docs/plan.md:3 now\r".to_vec());
    assert!(eventually(|| seen(&mut t, vec![]).iter().any(|(s, _)| s.contains("docs/plan.md")) && t.app.m.tabs[i].term.alt_screen()));
    click_on(&mut t, "docs/plan.md", Modifiers::NONE);
    assert!(t.app.v.beside.is_empty(), "a plain click is Claude's");
    click_on(&mut t, "docs/plan.md", Modifiers::COMMAND);
    assert!(t.app.v.beside.get(&id).is_some_and(|b| b.front) && t.app.v.covered(&t.app.m, i));
    let mut all = String::new();
    assert!(eventually(|| {
        all = seen(&mut t, vec![]).into_iter().map(|(s, _)| s).collect::<Vec<_>>().join("|");
        all.contains("The plan")
    }), "{all}");
    assert!(all.contains("bold") && !all.contains("**") && all.contains("work/docs/plan.md") && all.contains("plan.md|"), "{all}");
    // in the program .md files open with
    click_on(&mut t, "Open", Modifiers::NONE);
    let opened = t.started().last().unwrap().clone();
    assert!(opened.ends_with("work/docs/plan.md") && !opened.contains(":3"), "{opened}");
    press(&mut t, Key::Escape);
    assert!(t.app.v.beside.is_empty() && t.app.m.tabs[i].term.focus_next, "Esc: Claude's terminal again");
}

/// Clicked in a shell: looked for in that shell's folder first; a maximized tool window makes room for it.
#[test]
fn a_page_from_a_shell() {
    let mut t = t("page-shell");
    std::fs::create_dir_all(t.root.join("else")).unwrap();
    std::fs::write(t.root.join("work/a.md"), "of the session").unwrap();
    std::fs::write(t.root.join("else/a.md"), "of the shell").unwrap();
    let (i, _) = shells(&mut t, 1);
    let id = t.app.m.tabs[i].id;
    t.apply(vec![Act::ToolMax(id, Tool::Terminal)]);
    t.frame(&[]);
    t.frame(&[]);
    assert!(t.app.v.shell_focus.is_some());
    let dir = t.root.join("else").to_string_lossy().into_owned();
    t.apply(vec![Act::Page(id, "a.md".into(), Some(dir))]);
    assert_eq!(t.app.m.tabs[i].tools.max, None);
    t.frame(&[]);
    assert!(eventually(|| seen(&mut t, vec![]).iter().any(|(s, _)| s.contains("of the shell"))));
    // another one takes its place; its session picked again: it steps back
    t.apply(vec![Act::Page(id, "gone.md".into(), None)]);
    assert!(eventually(|| seen(&mut t, vec![]).iter().any(|(s, _)| s.contains("There is no such file in"))));
    t.apply(vec![Act::Select(i)]);
    assert!(!t.app.v.beside[&id].front && !t.app.v.covered(&t.app.m, i));
    // a tab closed meanwhile
    t.apply(vec![Act::Page(9999, "a.md".into(), None)]);
    assert_eq!(t.app.v.beside.len(), 1);
    // the shell, drawn beside the page, doesn't keep the page's Esc
    t.app.m.tabs[i].shells.panes_mut()[0].term.write(b"cd ../else; echo see a.md\r".to_vec());
    assert!(eventually(|| seen(&mut t, vec![]).iter().any(|(s, _)| s.contains("see a.md"))));
    click_on(&mut t, "a.md", Modifiers::COMMAND);
    assert!(t.app.v.beside[&id].front);
    assert!(eventually(|| seen(&mut t, vec![]).iter().any(|(s, _)| s.contains("of the shell"))), "looked for where that shell is now");
    press(&mut t, Key::Escape);
    assert!(t.app.v.beside.is_empty());
}

#[test]
fn act_open_file() {
    let mut t = t("open-file");
    t.apply(vec![Act::OpenFile("/r/a b.md".into())]);
    assert_eq!(t.started(), [format!("{} /r/a b.md", if MAC { "open" } else { "xdg-open" })]);
}
