//! Drawing the terminal, without a window. The cost per frame: `cargo test --release paint_bench --
//! --ignored --nocapture`. A Claude-like screen (colors, Vietnamese, ⏺ ⎿, box-drawing rules, a highlighted
//! prompt row) in the user's terminal look; then frames with nothing changed, a spinner line, a stream.
use crate::term::Terminal;
use crate::term::keys::notch_lines;
use crate::term::look::{KonsoleLook, Palette};
use crate::term::paint::{CellLook, RowCache, SPINNER, Spin, is_claude_spinner};
use alacritty_terminal::grid::Scroll;
use alacritty_terminal::vte::ansi::Processor;
use eframe::egui::{self, Color32, Pos2, Rect, pos2, vec2};
use std::collections::HashMap;
use std::time::{Duration, Instant};

fn screen(cols: usize) -> String {
    let rule = "─".repeat(cols);
    let mut s = String::from("\x1b[2J\x1b[H");
    s += " \x1b[38;2;215;119;87m▐▛███▜▌\x1b[0m   \x1b[1mClaude Code\x1b[0m v2.1.337\r\n";
    s += "\x1b[38;2;215;119;87m▝▜█████▛▘\x1b[0m  Opus 5.5 · Claude Max\r\n\r\n";
    for i in 0..6 {
        s += &format!("\x1b[32m⏺\x1b[0m \x1b[1mRead\x1b[0m(src/term.rs)\r\n  ⎿  \x1b[2mRead {} lines (ctrl+o to expand)\x1b[0m\r\n", 1300 + i);
        s += "\x1b[37m⏺\x1b[0m Đây là đoạn code vẽ chữ, kiểm tra tiếng Việt có dấu: ả ẳ ẩ ặ ơ ư đ Ậ Ũ\r\n";
        s += "  \x1b[35mfn\x1b[0m \x1b[34mpaint\x1b[0m(&\x1b[35mself\x1b[0m, ui: &egui::Ui) -> \x1b[33mResult\x1b[0m<(), Error> { \x1b[32m\"Tiếng Việt\"\x1b[0m }\r\n";
    }
    s += &format!("\x1b[38;5;244m{rule}\x1b[0m\r\n");
    s += &format!("\x1b[48;2;55;55;55m > sửa lỗi render chữ tiếng Việt{}\x1b[0m\r\n", " ".repeat(cols.saturating_sub(32)));
    s += &format!("\x1b[38;5;244m{rule}\x1b[0m\r\n");
    s += "  \x1b[38;2;255;107;128m⏵⏵ bypass permissions on\x1b[0m \x1b[2m· ctx 279k / 400k\x1b[0m\r\n";
    s
}

fn frames(name: &str, term: &mut Terminal, ctx: &egui::Context, n: usize, mut step: impl FnMut(usize) -> String) {
    let look = KonsoleLook::load_ghostty().or_else(KonsoleLook::load);
    let pal = look.as_ref().map(|k| k.palette.clone()).unwrap_or_default();
    let px = look.as_ref().and_then(|k| k.font_px).unwrap_or(13.5);
    let thicken = look.as_ref().is_some_and(|k| k.thicken);
    let (font, bold) = (crate::theme::mono(px), crate::theme::mono_bold(px));
    let mut parser: Processor = Processor::new();
    // BENCH_SIZE=WxH, e.g. 1900x1300 for a terminal filling a 2560x1440 screen
    let size = std::env::var("BENCH_SIZE").ok().and_then(|v| {
        let (w, h) = v.split_once('x')?;
        Some(vec2(w.parse().ok()?, h.parse().ok()?))
    });
    let input = || egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size.unwrap_or(vec2(1056.0, 662.0)))),
        ..Default::default()
    };
    let (mut ui_t, mut tess_t, mut verts) = (Duration::ZERO, Duration::ZERO, 0);
    for i in 0..n + 30 {
        let bytes = step(i);
        parser.advance(&mut *term.term.lock(), bytes.as_bytes());
        let t0 = Instant::now();
        let mut out = ctx.run_ui(input(), |ui| {
            egui::CentralPanel::default().frame(egui::Frame::new()).show(ui, |ui| {
                term.ui(ui, &font, &bold, &pal, thicken);
            });
        });
        out.textures_delta.clear();
        let t1 = Instant::now();
        let prims = ctx.tessellate(out.shapes, out.pixels_per_point);
        let t2 = Instant::now();
        if i >= 30 {
            ui_t += t1 - t0;
            tess_t += t2 - t1;
            verts += prims.iter().map(|p| match &p.primitive {
                egui::epaint::Primitive::Mesh(m) => m.vertices.len(),
                _ => 0,
            }).sum::<usize>();
        }
    }
    let us = |d: Duration| d.as_secs_f64() * 1e6 / n as f64;
    println!(
        "{name:8} ui+paint {:7.0} µs  tessellate {:6.0} µs  total {:7.0} µs/frame  {:6} vertices  grid {}x{} thicken {thicken}",
        us(ui_t), us(tess_t), us(ui_t + tess_t), verts / n, term.size.0, term.size.1
    );
}

/// What a frame drew, comparable: kind, place, color and text of every shape.
fn drawn(out: &egui::FullOutput) -> Vec<String> {
    out.shapes.iter().map(|c| match &c.shape {
        egui::Shape::Text(t) => format!("text {:?} {:?} {:?}", t.pos, t.fallback_color, t.galley.job.text),
        egui::Shape::Rect(r) => format!("rect {:?} {:?}", r.rect, r.fill),
        other => format!("{other:?}"),
    }).collect()
}

/// Rows drawn from the cache (unchanged, moved up by scrolling, one rewritten) are the shapes a fresh
/// layout of the same screen draws.
#[test]
fn cached_rows_draw_what_a_fresh_layout_draws() {
    let ctx = egui::Context::default();
    crate::theme::install_fonts(&ctx, None);
    let mut term = Terminal::spawn(&ctx, "/bin/sleep", &["60".into()], "/", HashMap::new()).unwrap();
    let (font, bold) = (crate::theme::mono(13.5), crate::theme::mono_bold(13.5));
    let pal = Palette::default();
    let input = || egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(900.0, 500.0))), ..Default::default() };
    // FullOutput's textures must be taken: a debug build panics on unapplied deltas
    let frame = |term: &mut Terminal| {
        let mut out = ctx.run_ui(input(), |ui| {
            egui::CentralPanel::default().frame(egui::Frame::new()).show(ui, |ui| {
                term.ui(ui, &font, &bold, &pal, true);
            });
        });
        out.textures_delta.clear();
        out
    };
    let mut parser: Processor = Processor::new();
    frame(&mut term);
    let cols = term.size.0;
    parser.advance(&mut *term.term.lock(), screen(cols).as_bytes());
    frame(&mut term);
    for i in 0..3 {
        let more = format!("\x1b[3{}m⏺\x1b[0m dòng {i} \x1b[1mđậm\x1b[0m ✻ 中文 e\u{301}\r\n", i + 1);
        parser.advance(&mut *term.term.lock(), more.as_bytes());
    }
    let cached = drawn(&frame(&mut term));
    term.rows = RowCache::default();
    let fresh = drawn(&frame(&mut term));
    assert!(cached.len() > 50, "{}", cached.len());
    assert_eq!(cached, fresh);
}

fn row(text: &str) -> Vec<CellLook> {
    let look = |(col, c)| CellLook { col, c, zw: None, fg: Color32::WHITE, bg: Color32::BLACK, bold: false, underline: false, wide: false };
    (0u16..).zip(text.chars()).filter(|&(_, c)| c != ' ').map(look).collect()
}

/// The shape of Claude's spinner line, also with a todo's words (digits, punctuation) or wrapped before the
/// ellipsis; nothing that doesn't start that way.
#[test]
fn claude_spinner_shape() {
    let yes = ["✻ Calculating… (1m 34s · ↓ 749 tokens)", "✶ Adding tests for term.rs… (1m 3s)", "* Running `cargo test`…", "· Updating a very long"];
    for t in yes {
        assert!(is_claude_spinner(&row(t)), "{t}");
    }
    for t in ["  ✻ Calculating…", "✻Calculating…", "✻ (12s…", "✻ 3 files…", "● off  $67.48", "✻", ""] {
        assert!(!is_claude_spinner(&row(t)), "{t}");
    }
}

/// Only a star Claude is animating turns: not a line that stopped changing (a claude stopped or gone
/// mid-turn), not the line that closes the turn in its place, not a line seen once.
#[test]
fn only_a_live_spinner_turns() {
    let mut spin = Spin::default();
    assert_eq!(spin.frame(&row("✻ Calculating… (1s)"), 10.0), None, "seen once");
    assert_eq!(spin.frame(&row("✶ Calculating… (1s)"), 10.1), None, "changed once");
    assert!(spin.frame(&row("✳ Calculating… (2s)"), 10.2).is_some());
    assert!(spin.frame(&row("✳ Calculating… (2s)"), 11.1).is_some(), "the star repeats at the animation's ends");
    assert_eq!(spin.frame(&row("✳ Calculating… (2s)"), 11.3), None, "stopped mid-turn");
    let mut spin = Spin::default();
    spin.frame(&row("✻ Calculating…"), 10.0);
    spin.frame(&row("✶ Calculating…"), 10.1);
    spin.frame(&row("✳ Calculating…"), 10.2);
    assert_eq!(spin.frame(&row("✻ Baked for 3s"), 10.3), None, "the closing line in its place");
}

/// On screen, a live spinner's star is a braille frame, and the closing line above it keeps its star.
#[test]
fn claude_spinner_is_drawn_as_braille() {
    let ctx = egui::Context::default();
    crate::theme::install_fonts(&ctx, None);
    let mut term = Terminal::spawn(&ctx, "/bin/sleep", &["60".into()], "/", HashMap::new()).unwrap();
    let (font, bold) = (crate::theme::mono(13.5), crate::theme::mono_bold(13.5));
    let pal = Palette::default();
    let input = || egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(900.0, 500.0))), ..Default::default() };
    let mut parser: Processor = Processor::new();
    let mut frame = |term: &mut Terminal, bytes: &str| {
        parser.advance(&mut *term.term.lock(), bytes.as_bytes());
        let mut out = ctx.run_ui(input(), |ui| {
            egui::CentralPanel::default().frame(egui::Frame::new()).show(ui, |ui| {
                term.ui(ui, &font, &bold, &pal, true);
            });
        });
        out.textures_delta.clear();
        drawn(&out)
    };
    let texts = frame(&mut term, "✻ Baked for 3s\r\n\r\n\x1b[32m✻ Calculating… \x1b[0m(3s · ↓ 10 tokens)");
    let braille = |texts: &[String]| texts.iter().any(|t| t.chars().any(|c| SPINNER.contains(&c)));
    assert!(!braille(&texts), "not yet seen animating: {texts:?}");
    frame(&mut term, "\r\x1b[32m✶");
    let texts = frame(&mut term, "\r\x1b[32m✳");
    // its line starts with one: in one piece with the words, or alone where the font has no braille (macOS)
    let y = |t: &str| t.split([' ', ']']).nth(2).map(String::from);
    let line = texts.iter().find(|t| t.contains("Calculating…")).and_then(|t| y(t));
    assert!(line.is_some() && texts.iter().any(|t| y(t) == line && t.split('"').nth(1).is_some_and(|s| s.starts_with(SPINNER))), "{texts:?}");
    // ✻ ✶ ✳ come from a fallback font, each drawn alone
    assert!(!texts.iter().any(|t| t.ends_with("\"✳\"")), "{texts:?}");
    assert!(texts.iter().any(|t| t.ends_with("\"✻\"")), "the closing line's star stays: {texts:?}");
}

/// The view follows a trackpad's finger at any speed, and a mouse's notch is three lines.
#[test]
fn the_wheel_scrolls_at_one_speed() {
    let ctx = egui::Context::default();
    crate::theme::install_fonts(&ctx, None);
    let mut term = Terminal::spawn(&ctx, "/bin/sleep", &["60".into()], "/", HashMap::new()).unwrap();
    let (font, bold, pal) = (crate::theme::mono(13.5), crate::theme::mono_bold(13.5), Palette::default());
    let scrolled = |term: &mut Terminal, unit: egui::MouseWheelUnit, deltas: &[f32]| {
        term.term.lock().scroll_display(Scroll::Bottom);
        for d in deltas {
            let wheel = egui::Event::MouseWheel { unit, delta: vec2(0.0, *d), phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Unknown, modifiers: egui::Modifiers::NONE };
            let events = vec![egui::Event::PointerMoved(pos2(100.0, 100.0)), wheel];
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 400.0))), events, ..Default::default() };
            ctx.run_ui(input, |ui| {
                egui::CentralPanel::default().frame(egui::Frame::new()).show(ui, |ui| {
                    term.ui(ui, &font, &bold, &pal, false);
                });
            })
            .textures_delta
            .clear();
        }
        term.term.lock().grid().display_offset()
    };
    scrolled(&mut term, egui::MouseWheelUnit::Point, &[0.0, 0.0]);
    let lines: String = (0..300).map(|i| format!("line {i}\r\n")).collect();
    let mut parser: Processor = Processor::new();
    parser.advance(&mut *term.term.lock(), lines.as_bytes());
    let cell = term.cell.y;
    // 24 lines of the finger's way, slowly, then fast
    for (step, n) in [(0.25, 96), (0.75, 32), (1.0, 24), (1.5, 16), (4.0, 6)] {
        assert_eq!(scrolled(&mut term, egui::MouseWheelUnit::Point, &vec![cell * step; n]), 24, "{step} lines a step");
    }
    assert_eq!(scrolled(&mut term, egui::MouseWheelUnit::Line, &[1.0, 1.0]), 6);
    assert_eq!(scrolled(&mut term, egui::MouseWheelUnit::Line, &[4.0]), if cfg!(target_os = "macos") { 6 } else { 12 }, "turned fast");
}

/// A notch's three lines slide: each line goes from where it was to its place, a frame asked for after each until
/// it is there. Output moves at once.
#[test]
fn a_notch_slides() {
    let ctx = egui::Context::default();
    crate::theme::install_fonts(&ctx, None);
    let mut term = Terminal::spawn(&ctx, "/bin/sleep", &["60".into()], "/", HashMap::new()).unwrap();
    let (font, bold, pal) = (crate::theme::mono(13.5), crate::theme::mono_bold(13.5), Palette::default());
    let mut time = 0.0;
    // where "line N" is drawn, and whether the next frame is asked for at once
    let mut frame = |term: &mut Terminal, events: Vec<egui::Event>, line: &str| {
        time += 1.0 / 120.0;
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 400.0))), time: Some(time), events, ..Default::default() };
        let mut out = ctx.run_ui(input, |ui| {
            egui::CentralPanel::default().frame(egui::Frame::new()).show(ui, |ui| {
                term.ui(ui, &font, &bold, &pal, false);
            });
        });
        out.textures_delta.clear();
        let y = out.shapes.iter().find_map(|c| match &c.shape {
            egui::Shape::Text(t) if t.galley.job.text == line => Some(t.pos.y),
            _ => None,
        });
        (y, out.viewport_output.values().any(|v| v.repaint_delay.is_zero()))
    };
    let mut parser: Processor = Processor::new();
    frame(&mut term, vec![], "");
    let lines: String = (0..300).map(|i| format!("line-{i}\r\n")).collect();
    parser.advance(&mut *term.term.lock(), lines.as_bytes());
    for _ in 0..5 {
        frame(&mut term, vec![egui::Event::PointerMoved(pos2(100.0, 100.0))], "");
    }
    let was = frame(&mut term, vec![], "line-290").0.unwrap();
    let cell = term.cell.y;
    let notch = egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Line, delta: vec2(0.0, 1.0), phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Wheel, modifiers: egui::Modifiers::NONE };
    let mut ys = vec![was];
    ys.push(frame(&mut term, vec![notch], "line-290").0.unwrap());
    for k in 0..40 {
        let (y, more) = frame(&mut term, vec![], "line-290");
        ys.push(y.unwrap());
        // (egui itself asks for a few after an event)
        assert!(more || k < 4 || y.unwrap() > was + cell * 3.0 - 0.01, "nothing asks for the frame after {k}: {ys:?}");
    }
    assert!(ys[1] > was && ys[1] < was + cell * 1.5, "it starts at once, from where it was: {ys:?}");
    assert!(ys.windows(2).all(|w| w[1] >= w[0] && w[1] - w[0] < cell * 1.5), "{ys:?}");
    assert!((ys[41] - was - cell * 3.0).abs() < 0.01, "{ys:?}");
    assert!(ys.iter().filter(|y| **y < was + cell * 2.9).count() > 6, "over in no time: {ys:?}");
    assert!(!frame(&mut term, vec![], "").1, "frames asked for with nothing moving");
    // back down, then a line of output: there at once
    term.scroll(Scroll::Bottom);
    term.wheeled = f64::NEG_INFINITY;
    frame(&mut term, vec![], "");
    let was = frame(&mut term, vec![], "line-290").0.unwrap();
    parser.advance(&mut *term.term.lock(), b"more\r\n");
    assert!((frame(&mut term, vec![], "line-290").0.unwrap() - (was - cell)).abs() < 0.01);
}

/// A mouse's wheel turned faster and faster, as macOS told it (30/12, a USB mouse; its first 0.1 made a 1 by
/// `whole_notches`): from the first notch on, a little more with each. It was 0, 1, 10, 14, 17, 23 lines.
#[test]
fn a_notch_is_three_lines_and_a_little_more_when_fast() {
    let lines: Vec<f32> = [1.0, 1.0, 3.2, 4.5, 5.7, 7.5].map(|d| notch_lines(d, true, false)).to_vec();
    assert_eq!(lines, [3.0, 3.0, 5.2, 6.5, 7.7, 9.5]);
    assert_eq!((notch_lines(-3.2, true, false), notch_lines(0.0, true, false)), (-5.2, 0.0));
    // Claude goes faster by itself the faster they come (with these it moved up to 112 lines a notch)
    assert_eq!([1.0, 3.2, -7.5].map(|d| notch_lines(d, true, true)), [3.0, 3.0, -3.0]);
    assert_eq!(notch_lines(2.0, false, true), 6.0);
    // Linux counts the notches: two in one event, an eighth of one (a wheel without steps)
    assert_eq!((notch_lines(2.0, false, false), notch_lines(0.125, false, false)), (6.0, 0.375));
}

/// A selection dragged above the top scrolls back through the scrollback and takes the lines it passes,
/// also while the pointer stays there; dragged back below the bottom, the view returns.
#[test]
fn dragging_a_selection_past_the_edges_scrolls() {
    let ctx = egui::Context::default();
    crate::theme::install_fonts(&ctx, None);
    let mut term = Terminal::spawn(&ctx, "/bin/sleep", &["60".into()], "/", HashMap::new()).unwrap();
    let (font, bold) = (crate::theme::mono(13.5), crate::theme::mono_bold(13.5));
    let pal = Palette::default();
    let screen = Rect::from_min_size(Pos2::ZERO, vec2(800.0, 400.0));
    let mut time = 0.0;
    let mut frame = |term: &mut Terminal, events: Vec<egui::Event>| {
        time += 0.05;
        let input = egui::RawInput { screen_rect: Some(screen), time: Some(time), events, ..Default::default() };
        ctx.run_ui(input, |ui| {
            egui::CentralPanel::default().frame(egui::Frame::new()).show(ui, |ui| {
                term.ui(ui, &font, &bold, &pal, false);
            });
        })
        .textures_delta
        .clear();
    };
    frame(&mut term, vec![]);
    let mut parser: Processor = Processor::new();
    let lines: String = (0..300).map(|i| format!("line {i}\r\n")).collect();
    parser.advance(&mut *term.term.lock(), lines.as_bytes());
    frame(&mut term, vec![]);
    let button = |pos: Pos2, pressed: bool| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
    let start = pos2(60.0, 200.0);
    frame(&mut term, vec![egui::Event::PointerMoved(start), button(start, true)]);
    frame(&mut term, vec![egui::Event::PointerMoved(start + vec2(20.0, -20.0))]);
    let above = pos2(80.0, -30.0);
    frame(&mut term, vec![egui::Event::PointerMoved(above)]);
    for _ in 0..10 {
        frame(&mut term, vec![]); // held still above the top
    }
    let up = term.term.lock().grid().display_offset();
    assert!(up >= 20, "scrolled {up} lines");
    // the selection reaches the line now at the top, past the screen it started on
    let selected = term.term.lock().selection_to_string().unwrap_or_default();
    assert!(selected.lines().count() > 20, "{selected}");
    let below = pos2(80.0, 430.0);
    frame(&mut term, vec![egui::Event::PointerMoved(below)]);
    for _ in 0..20 {
        frame(&mut term, vec![]);
    }
    assert!(term.term.lock().grid().display_offset() < up);
    frame(&mut term, vec![button(below, false)]);
}

/// In a full-screen program that asked for drag reports (Claude's full-screen view), the left button goes
/// to it: press, drag (past the top reported as row 1, where Claude keeps scrolling the conversation up
/// while its own selection grows) and release; nothing is selected here. Shift+drag still selects here.
#[test]
fn dragging_in_a_full_screen_program_goes_to_it() {
    let ctx = egui::Context::default();
    crate::theme::install_fonts(&ctx, None);
    let dir = std::env::temp_dir().join(format!("csa-drag-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let out = dir.join("input");
    let _ = std::fs::remove_file(&out);
    // the program: takes every byte as is and keeps it in a file
    let script = format!("stty raw -echo; exec cat > '{}'", out.display());
    let mut term = Terminal::spawn(&ctx, "/bin/sh", &["-c".into(), script], "/", HashMap::new()).unwrap();
    let (font, bold) = (crate::theme::mono(13.5), crate::theme::mono_bold(13.5));
    let pal = Palette::default();
    let screen = Rect::from_min_size(Pos2::ZERO, vec2(800.0, 400.0));
    let mut time = 0.0;
    let mut frame = |term: &mut Terminal, events: Vec<egui::Event>, modifiers: egui::Modifiers| {
        time += 0.05;
        let events = std::iter::once(egui::Event::ModifiersChanged(modifiers)).chain(events).collect();
        let input = egui::RawInput { screen_rect: Some(screen), time: Some(time), events, ..Default::default() };
        ctx.run_ui(input, |ui| {
            egui::CentralPanel::default().frame(egui::Frame::new()).show(ui, |ui| {
                term.ui(ui, &font, &bold, &pal, false);
            });
        })
        .textures_delta
        .clear();
    };
    let none = egui::Modifiers::NONE;
    frame(&mut term, vec![], none);
    for _ in 0..300 {
        if out.exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let mut parser: Processor = Processor::new();
    parser.advance(&mut *term.term.lock(), b"\x1b[?1049h\x1b[?1000h\x1b[?1002h\x1b[?1003h\x1b[?1006h");
    frame(&mut term, vec![], none);
    let button = |pos: Pos2, pressed: bool, modifiers: egui::Modifiers| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers };
    let (start, lower, above) = (pos2(60.0, 200.0), pos2(60.0, 260.0), pos2(90.0, -30.0));
    frame(&mut term, vec![egui::Event::PointerMoved(start), button(start, true, none)], none);
    frame(&mut term, vec![egui::Event::PointerMoved(lower)], none);
    frame(&mut term, vec![egui::Event::PointerMoved(above)], none);
    frame(&mut term, vec![button(above, false, none)], none);
    assert!(term.term.lock().selection.is_none(), "nothing selected here");
    let ((c0, r0), (c1, r1), (c2, r2)) = (term.cell_at(screen, start), term.cell_at(screen, lower), term.cell_at(screen, above));
    assert_eq!(r2, 1, "past the top is row 1");
    let want = format!("\x1b[<0;{c0};{r0}M\x1b[<32;{c1};{r1}M\x1b[<32;{c2};1M\x1b[<0;{c2};1m");
    let read = || String::from_utf8_lossy(&std::fs::read(&out).unwrap_or_default()).into_owned();
    for _ in 0..300 {
        if read().len() >= want.len() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(read(), want);
    // Shift+drag: selected here, nothing sent
    let shift = egui::Modifiers::SHIFT;
    frame(&mut term, vec![egui::Event::PointerMoved(start), button(start, true, shift)], shift);
    frame(&mut term, vec![egui::Event::PointerMoved(lower)], shift);
    frame(&mut term, vec![button(lower, false, shift)], shift);
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert!(term.term.lock().selection.is_some(), "Shift+drag selects here");
    assert_eq!(read(), want, "and sends nothing");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Claude's full-screen view selects and copies by itself (OSC 52), so nothing is selected here: the right-click
/// menu's Copy copies what it copied, until a press on the terminal ends that selection. Typing goes on after it.
#[test]
fn the_menu_copies_what_the_program_copied() {
    let ctx = egui::Context::default();
    crate::theme::install_fonts(&ctx, None);
    let mut term = Terminal::spawn(&ctx, "/bin/sh", &["-c".into(), "sleep 10".into()], "/", HashMap::new()).unwrap();
    let (font, bold) = (crate::theme::mono(13.5), crate::theme::mono_bold(13.5));
    let pal = Palette::default();
    let screen = Rect::from_min_size(Pos2::ZERO, vec2(800.0, 400.0));
    let mut time = 0.0;
    // the frame's clipboard writes, and where it drew the menu's Copy
    let mut frame = |term: &mut Terminal, events: Vec<egui::Event>| {
        time += 0.05;
        let input = egui::RawInput { screen_rect: Some(screen), time: Some(time), events, ..Default::default() };
        let mut out = ctx.run_ui(input, |ui| {
            egui::CentralPanel::default().frame(egui::Frame::new()).show(ui, |ui| {
                term.ui(ui, &font, &bold, &pal, false);
            });
        });
        out.textures_delta.clear();
        let copied: Vec<String> = out.platform_output.commands.iter().filter_map(|c| match c {
            egui::OutputCommand::CopyText(t) => Some(t.clone()),
            _ => None,
        }).collect();
        let copy = out.shapes.iter().find_map(|c| match &c.shape {
            egui::Shape::Text(t) if t.galley.job.text == "Copy" => Some(t.pos + t.galley.size() / 2.0),
            _ => None,
        });
        (copied, copy)
    };
    fn press(pos: Pos2, button: egui::PointerButton, pressed: bool) -> egui::Event {
        egui::Event::PointerButton { pos, button, pressed, modifiers: egui::Modifiers::NONE }
    }
    let left = egui::PointerButton::Primary;
    let at = pos2(200.0, 100.0);
    /// right click at `at`, then a click on the menu's Copy: what that click copied
    fn copy_from_menu(term: &mut Terminal, at: Pos2, frame: &mut impl FnMut(&mut Terminal, Vec<egui::Event>) -> (Vec<String>, Option<Pos2>)) -> Vec<String> {
        let (left, right) = (egui::PointerButton::Primary, egui::PointerButton::Secondary);
        frame(term, vec![egui::Event::PointerMoved(at), press(at, right, true)]);
        frame(term, vec![press(at, right, false)]);
        let (_, item) = frame(term, vec![]);
        let item = item.expect("the menu is open");
        frame(term, vec![egui::Event::PointerMoved(item), press(item, left, true)]);
        let (copied, _) = frame(term, vec![press(item, left, false)]);
        frame(term, vec![egui::Event::PointerMoved(at)]);
        copied
    }
    let mut parser: Processor = Processor::new();
    parser.advance(&mut *term.term.lock(), b"\x1b[?1049h\x1b[?1000h\x1b[?1002h\x1b[?1006hClaude's conversation\r\n");
    frame(&mut term, vec![]);
    assert_eq!(copy_from_menu(&mut term, at, &mut frame), Vec::<String>::new(), "nothing copied yet: Copy is greyed out");
    // the program copies its selection: on the clipboard at once, and the menu's Copy has it
    let hello = b"\x1b]52;c;aGVsbG8gd29ybGQ=\x07";
    parser.advance(&mut *term.term.lock(), hello);
    let (copied, _) = frame(&mut term, vec![]);
    assert_eq!(copied, ["hello world"]);
    assert_eq!(copy_from_menu(&mut term, at, &mut frame), ["hello world"]);
    // the terminal has the keys again after the menu: one typed reaches the program, which ends its selection
    frame(&mut term, vec![egui::Event::Text("x".into())]);
    assert_eq!(term.program_copy, None, "the key typed after the menu's Copy was lost");
    // Ctrl+click (a link) stays here, so the program's selection does too
    parser.advance(&mut *term.term.lock(), hello);
    frame(&mut term, vec![]);
    frame(&mut term, vec![egui::Event::ModifiersChanged(egui::Modifiers::COMMAND), press(at, left, true)]);
    frame(&mut term, vec![press(at, left, false), egui::Event::ModifiersChanged(egui::Modifiers::NONE)]);
    assert_eq!(copy_from_menu(&mut term, at, &mut frame), ["hello world"], "after a Ctrl+click");
    // the program clears the clipboard: nothing for the menu to copy
    parser.advance(&mut *term.term.lock(), b"\x1b]52;c;\x07");
    assert_eq!(frame(&mut term, vec![]).0, [""]);
    assert_eq!(copy_from_menu(&mut term, at, &mut frame), Vec::<String>::new(), "after the clipboard was cleared");
    // a click on the terminal ends that selection
    parser.advance(&mut *term.term.lock(), hello);
    frame(&mut term, vec![]);
    frame(&mut term, vec![press(at, left, true)]);
    frame(&mut term, vec![press(at, left, false)]);
    assert_eq!(copy_from_menu(&mut term, at, &mut frame), Vec::<String>::new(), "after a click, nothing to copy");
}

#[test]
#[ignore]
fn paint_bench() {
    let ctx = egui::Context::default();
    let look = KonsoleLook::load_ghostty().or_else(KonsoleLook::load);
    crate::theme::install_fonts(&ctx, look.as_ref().and_then(|k| k.font.as_deref()));
    let mut term = Terminal::spawn(&ctx, "/bin/sleep", &["600".into()], "/", HashMap::new()).unwrap();
    // a first frame sizes the grid
    frames("warmup", &mut term, &ctx, 5, |_| String::new());
    let cols = term.size.0;
    let n: usize = std::env::var("BENCH_FRAMES").ok().and_then(|v| v.parse().ok()).unwrap_or(300);
    frames("empty", &mut Terminal::spawn(&ctx, "/bin/sleep", &["600".into()], "/", HashMap::new()).unwrap(), &ctx, n, |_| String::new());
    frames("static", &mut term, &ctx, n, |i| if i == 0 { screen(cols) } else { String::new() });
    frames("spinner", &mut term, &ctx, n, |i| {
        let s = if i == 0 { screen(cols) + "\r\n" } else { String::new() };
        s + &format!("\r\x1b[38;2;215;119;87m✻\x1b[0m Thinking… ({}s · ↓ {} tokens · esc to interrupt)\x1b[K", i / 10, i * 7)
    });
    frames("stream", &mut term, &ctx, n, |i| {
        let s = if i == 0 { screen(cols) } else { String::new() };
        s + &format!("\x1b[3{}m⏺\x1b[0m dòng {i}: Tiếng Việt có dấu, lorem ipsum dolor sit amet \x1b[1mconsectetur\x1b[0m adipiscing ⎿ elit\r\n", i % 7 + 1)
    });
}
