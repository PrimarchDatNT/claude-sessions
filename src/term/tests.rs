//! A terminal's life: what it has drawn, its end, and a restart of the window with a keeper.
use crate::ptyd::tests::{connect, start_keeper};
use crate::term::Terminal;
use alacritty_terminal::event_loop::Msg;
use alacritty_terminal::grid::Dimensions as _;
use alacritty_terminal::index::{Column, Line};
use eframe::egui;
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Every row, scrollback too, without its trailing blanks.
fn all_text(t: &Terminal) -> Vec<String> {
    let term = t.term.lock();
    let g = term.grid();
    (-(g.history_size() as i32)..g.screen_lines() as i32)
        .map(|l| (0..g.columns()).map(|c| g[Line(l)][Column(c)].c).collect::<String>().trim_end().to_string())
        .collect()
}

fn wait(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The path of "Restart" with a program writing all along: the app stops reading, saves the screen and
/// leaves; the next one takes the session back with that screen and reads on. Nothing is lost or doubled.
#[test]
fn a_restart_keeps_the_screen_and_every_byte() {
    let (d, mut keeper) = start_keeper("restart");
    let ctx = egui::Context::default();
    let first = connect(&d);
    let script = "i=0; while [ $i -lt 300 ]; do i=$((i+1)); echo n$i; sleep 0.002; done; echo finished; exec sleep 600";
    let (mut t, sid) = Terminal::spawn_kept(&first, 7, &ctx, "/bin/sh", &["-c".into(), script.into()], "/", HashMap::new()).unwrap();
    wait("the first lines", || all_text(&t).iter().any(|l| l == "n40"));
    t.stop_reading();
    let (cols, lines, screen) = t.snapshot();
    let shown = all_text(&t);
    drop(t);
    drop(first); // as the process ends (finish() says Bye{keep} first; a crash doesn't)

    let second = connect(&d);
    let mut kept = Vec::new();
    wait("the session to be orphaned", || {
        kept = second.adopt().unwrap();
        !kept.is_empty()
    });
    let a = kept.remove(0);
    assert_eq!((a.sid, a.tab), (sid, 7));
    let snap = crate::ptyd::Snapshot { cols, lines, ..Default::default() };
    let t = Terminal::adopt(&ctx, a.pty, Some((&snap, &screen))).unwrap();
    assert_eq!(all_text(&t), shown, "the screen comes back as it was");
    wait("the rest of the output", || all_text(&t).iter().any(|l| l == "finished"));
    let numbers: Vec<String> = all_text(&t).into_iter().filter(|l| l.starts_with('n')).collect();
    let expected: Vec<String> = (1..=300).map(|i| format!("n{i}")).collect();
    assert_eq!(numbers, expected);

    second.close(sid);
    drop(t);
    let _ = keeper.kill();
    let _ = keeper.wait();
    let _ = std::fs::remove_dir_all(&d);
}

/// A shell that ignores the hang-up is waited for by the PTY's drop, never by whoever closes the terminal.
#[test]
fn closing_a_terminal_never_waits_for_its_shell() {
    let ctx = eframe::egui::Context::default();
    let script = "trap '' HUP; echo ready; sleep 3".to_string();
    let term = Terminal::spawn(&ctx, "/bin/sh", &["-c".into(), script], "/", Default::default()).unwrap();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !term.screen_text().contains("ready") {
        assert!(std::time::Instant::now() < end, "sh didn't start");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    // its reader has ended already: then nobody but the terminal holds the PTY
    let _ = term.sender.send(Msg::Shutdown);
    std::thread::sleep(std::time::Duration::from_millis(200));
    let start = std::time::Instant::now();
    drop(term);
    assert!(start.elapsed() < std::time::Duration::from_millis(500), "the app stood still for {:?}", start.elapsed());
}

#[test]
fn text_on_screen() {
    use crate::term::{Listener, Size, grid_has_text};
    use alacritty_terminal::term::{Config, Term};
    use alacritty_terminal::vte::ansi::Processor;
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, mpsc::channel};
    let (tx, _rx) = channel();
    let (wake, _wrx) = channel();
    let listener = Listener { tx, wake, shown: Arc::new(AtomicBool::new(false)) };
    let mut term = Term::new(Config::default(), &Size { cols: 20, lines: 6 }, listener);
    let mut vt: Processor = Processor::new();
    assert!(!grid_has_text(&term));
    // what a program sends before its first frame: title, hidden cursor, clear, blank lines, colored spaces
    vt.advance(&mut term, b"\x1b]0;claude\x07\x1b[?25l\x1b[2J\x1b[H\r\n\r\n\x1b[41m   \x1b[0m");
    assert!(!grid_has_text(&term));
    vt.advance(&mut term, b"\x1b[1m\xe2\x95\xad\xe2\x94\x80 Welcome");
    assert!(grid_has_text(&term));
}
