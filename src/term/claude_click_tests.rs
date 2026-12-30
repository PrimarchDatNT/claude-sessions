//! Claude Code's fullscreen UI with real clicks: `CSA_CLICK_SESSION=<id> CSA_CLICK_CWD=<dir> cargo test --release
//! claude_click -- --ignored --nocapture` (resumes that session; sends nothing to the model).
use crate::term::{Size, Terminal};
use crate::term::keys::{Button, click_bytes, drags_to_program, key_bytes, left_button_bytes, wheel_bytes};
use crate::term::look::Palette;
use alacritty_terminal::event::WindowSize;
use alacritty_terminal::event_loop::Msg;
use alacritty_terminal::term::TermMode;
use eframe::egui::{self, Pos2, Rect, pos2, vec2};
use std::collections::HashMap;
use std::time::{Duration, Instant};

fn find(t: &Terminal, what: &str) -> Option<(usize, usize)> {
    t.screen_text().lines().enumerate().find_map(|(row, l)| l.find(what).map(|b| (row, l[..b].chars().count())))
}

fn wait_for(t: &Terminal, what: &str, present: bool, secs: u64) -> bool {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < deadline {
        if find(t, what).is_some() == present {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

/// Claude's own view slides too: its rows are found moved after (nearly) every notch, never its input box.
#[test]
#[ignore]
fn claude_slides_under_the_wheel() {
    let (Ok(id), Ok(cwd)) = (std::env::var("CSA_CLICK_SESSION"), std::env::var("CSA_CLICK_CWD")) else { return };
    let ctx = egui::Context::default();
    crate::theme::install_fonts(&ctx, None);
    let mut t = Terminal::spawn(&ctx, "claude", &["--resume".into(), id, "--fork-session".into()], &cwd, HashMap::new()).unwrap();
    let (font, bold, pal) = (crate::theme::mono(13.5), crate::theme::mono_bold(13.5), Palette::default());
    let start = Instant::now();
    let frame = |t: &mut Terminal, y: f32| {
        let mut events = vec![egui::Event::PointerMoved(pos2(300.0, 300.0))];
        if y != 0.0 {
            events.push(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Line, delta: vec2(0.0, y), phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Wheel, modifiers: egui::Modifiers::NONE });
        }
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1400.0, 900.0))), time: Some(start.elapsed().as_secs_f64()), events, ..Default::default() };
        let mut out = ctx.run_ui(input, |ui| {
            egui::CentralPanel::default().frame(egui::Frame::new()).show(ui, |ui| {
                t.ui(ui, &font, &bold, &pal, false);
            });
        });
        out.textures_delta.clear();
        std::thread::sleep(Duration::from_millis(8));
    };
    while start.elapsed() < Duration::from_secs(10) {
        frame(&mut t, 0.0);
    }
    println!("{}", t.screen_text());
    let (mut slid, mut parts) = (0, vec![]);
    for k in 0..30 {
        frame(&mut t, if k < 20 { 1.0 } else { -1.0 });
        let mut part = 0..0;
        for _ in 0..30 {
            frame(&mut t, 0.0);
            if t.rows.glide.sliding() {
                part = t.rows.glide.part();
            }
        }
        slid += usize::from(!part.is_empty());
        parts.push(part);
    }
    println!("{slid} of 30 notches slid, rows {parts:?} of {}", t.size.1);
    assert!(slid >= 27);
    // turned fast
    let (mut moved, mut jumped, mut most) = (0, 0, 0.0f32);
    for k in 0..240 {
        let was = t.rows.keys.clone();
        frame(&mut t, if k % 2 == 1 { 0.0 } else if (k / 60) % 2 == 0 { 5.0 } else { -5.0 });
        if was.iter().zip(&t.rows.keys).filter(|(a, b)| a != b).count() > 10 {
            moved += 1;
            jumped += usize::from(!t.rows.glide.sliding());
        }
        most = most.max(t.rows.glide.offset(t.rows.glide.part().start).abs());
    }
    println!("turned fast: the text moved in {moved} of 240 frames, {jumped} of them at once, {most:.1} lines behind at most");
}

#[test]
#[ignore]
fn claude_jump_to_bottom_by_click_and_by_key() {
    let (Ok(id), Ok(cwd)) = (std::env::var("CSA_CLICK_SESSION"), std::env::var("CSA_CLICK_CWD")) else { return };
    let ctx = egui::Context::default();
    let mut t = Terminal::spawn(&ctx, "claude", &["--resume".into(), id], &cwd, HashMap::new()).unwrap();
    // short, so even a short conversation scrolls
    t.term.lock().resize(Size { cols: 100, lines: 16 });
    let _ = t.sender.send(Msg::Resize(WindowSize { num_lines: 16, num_cols: 100, cell_width: 8, cell_height: 16 }));
    std::thread::sleep(Duration::from_secs(8));
    println!("--- start:\n{}", t.screen_text().trim_end());
    // a folder seen the first time asks for trust: yes
    if find(&t, "trust").is_some() {
        t.write(b"\r".to_vec());
        std::thread::sleep(Duration::from_secs(6));
    }
    let mode = *t.term.lock().mode();
    println!("modes: alt {} mouse {} sgr {}", mode.contains(TermMode::ALT_SCREEN), mode.intersects(TermMode::MOUSE_MODE), mode.contains(TermMode::SGR_MOUSE));
    for (how, jump) in [("click", true), ("ctrl+end", false)] {
        for _ in 0..5 {
            t.write(wheel_bytes(mode, 10, 50, 10).unwrap());
            std::thread::sleep(Duration::from_millis(150));
        }
        let shown = wait_for(&t, "Jump to bottom", true, 5) || wait_for(&t, "new message", true, 1);
        println!("--- scrolled up ({how}):\n{}", t.screen_text().trim_end());
        assert!(shown, "no Jump to bottom pill after scrolling up");
        let (row, col) = find(&t, "Jump to bottom").or_else(|| find(&t, "new message")).unwrap();
        if jump {
            t.write(click_bytes(mode, col + 3, row + 1, false).unwrap());
        } else {
            t.write(key_bytes(egui::Key::End, egui::Modifiers::CTRL, mode).unwrap());
        }
        let gone = wait_for(&t, "Jump to bottom", false, 5) && wait_for(&t, "new message", false, 1);
        println!("--- after {how}:\n{}", t.screen_text().trim_end());
        assert!(gone, "{how} didn't jump to the bottom");
    }
}

/// A drag handed to Claude (`drags_to_program`) that reaches the top row and stays there: Claude scrolls
/// its conversation up by itself; one started after scrolling up that reaches the bottom row scrolls it back
/// down. Same variables as above, but CSA_CLICK_CWD must be a folder Claude already trusts (its trust
/// question comes before the full-screen view, and Enter there answers "No, exit"). WAYLAND_DISPLAY is
/// emptied so that Claude's copy on release doesn't reach the real clipboard.
#[test]
#[ignore]
fn claude_drag_past_the_edges_scrolls_the_conversation() {
    let (Ok(id), Ok(cwd)) = (std::env::var("CSA_CLICK_SESSION"), std::env::var("CSA_CLICK_CWD")) else { return };
    let ctx = egui::Context::default();
    let env = HashMap::from([("WAYLAND_DISPLAY".to_string(), String::new())]);
    let mut t = Terminal::spawn(&ctx, "claude", &["--resume".into(), id], &cwd, env).unwrap();
    t.term.lock().resize(Size { cols: 100, lines: 16 });
    let _ = t.sender.send(Msg::Resize(WindowSize { num_lines: 16, num_cols: 100, cell_width: 8, cell_height: 16 }));
    std::thread::sleep(Duration::from_secs(8));
    assert!(find(&t, "trust this folder").is_none(), "{cwd} isn't trusted yet: open claude there once and trust it");
    let mode = *t.term.lock().mode();
    assert!(drags_to_program(mode), "Claude's mouse mode is not \"full\": {mode:?}\n{}", t.screen_text());
    let drag = |t: &mut Terminal, rows: &[usize], hold_ms: u64| {
        t.write(left_button_bytes(mode, Button::Press, 20, rows[0], false).unwrap());
        for &r in &rows[1..] {
            std::thread::sleep(Duration::from_millis(100));
            t.write(left_button_bytes(mode, Button::Drag, 20, r, false).unwrap());
        }
        std::thread::sleep(Duration::from_millis(hold_ms));
        let held = t.screen_text();
        t.write(left_button_bytes(mode, Button::Release, 20, *rows.last().unwrap(), false).unwrap());
        std::thread::sleep(Duration::from_millis(800));
        held
    };
    // up: from the middle to the top row, held there
    let before = t.screen_text();
    println!("--- before:\n{}", before.trim_end());
    let held = drag(&mut t, &[6, 3, 1], 1500);
    println!("--- held at the top:\n{}", held.trim_end());
    assert_ne!(before, held, "dragging to the top didn't scroll");
    println!("--- released:\n{}", t.screen_text().trim_end());
    // down: a fresh drag in the scrolled-up view, to the last row, held there
    let before = t.screen_text();
    let held = drag(&mut t, &[6, 10, 16], 1500);
    println!("--- held at the bottom:\n{}", held.trim_end());
    assert_ne!(before, held, "dragging to the bottom didn't scroll");
}
