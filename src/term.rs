//! Terminal widget: alacritty_terminal (the emulator Zed's terminal uses) drawn with egui.
//! Grid, colors, bold/underline, wide chars, selection + copy, scrollback, bracketed paste,
//! IME (fcitx5: commit, preedit, delete-surrounding) and the keys Claude Code needs.

use alacritty_terminal::event::{Event as TermEvent, EventListener, Notify, WindowSize};
use alacritty_terminal::event_loop::{EventLoop, EventLoopSender, Msg, Notifier};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::color::Colors;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::tty::{self, Options, Shell};
use alacritty_terminal::vte::ansi::{Color as AColor, CursorShape, NamedColor, Rgb};
use eframe::egui::{self, Color32, FontId, Pos2, Rect, Sense, Vec2, pos2, vec2};
use eframe::emath::GuiRounding as _;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};

pub const PAD: f32 = 10.0;

/// Runs on the PTY thread, often while it holds the terminal lock. It must never wait on egui's lock
/// (the UI thread locks the terminal while drawing), so it only queues the event and pokes a waker thread
/// that calls request_repaint. Calling egui from here deadlocked the app (4/12: froze while scrolling).
/// New output (Wakeup) only wakes the UI while this terminal is on screen: a background tab or a covered
/// window costs no frames. Every other event (exit, bell, title, replies the shell waits for) always does.
#[derive(Clone)]
pub struct Listener {
    tx: Sender<TermEvent>,
    wake: Sender<()>,
    shown: Arc<AtomicBool>,
}

impl EventListener for Listener {
    fn send_event(&self, event: TermEvent) {
        if matches!(event, TermEvent::Wakeup) {
            if self.shown.load(Ordering::Relaxed) {
                let _ = self.wake.send(());
            }
            return; // nothing to do with it but draw
        }
        let _ = self.tx.send(event);
        let _ = self.wake.send(());
    }
}

/// At most this often a terminal asks for a frame while output streams: every frame of a 120 Hz screen (at 16 ms, two
/// of five came late: 13 to 20 ms between changes); a slower screen's own pace holds it back. The first output after a
/// quiet moment (a typed key's echo) is drawn at once.
const MIN_FRAME: std::time::Duration = std::time::Duration::from_millis(8);

/// Rows that move this soon (s) after the wheel turned are its doing, and slide (src/glide.rs). Claude answers in 3 to
/// 5 ms, a busy machine later.
const WHEEL_ANSWER: f64 = 0.3;

/// A selection dragged past the top or bottom scrolls the view this often (s): one line, plus one per cell
/// height the pointer is beyond the edge.
const DRAG_SCROLL_EVERY: f64 = 0.03;

struct Size {
    cols: usize,
    lines: usize,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.lines
    }
    fn screen_lines(&self) -> usize {
        self.lines
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

pub struct Terminal {
    term: Arc<FairMutex<Term<Listener>>>,
    sender: EventLoopSender,
    rx: Receiver<TermEvent>,
    pub pid: u32,
    pub exited: bool,
    pub title: String,
    pub bell: bool,
    size: (usize, usize),
    cell: Vec2,
    /// the fonts' own advance (regular, bold): runs get letter spacing up to the whole-pixel cell width
    advance: (f32, f32),
    preedit: String,
    scroll_acc: f32,
    /// when the wheel last moved the text, or asked the program to (`clock`)
    wheeled: f64,
    /// when a selection dragged past the top or bottom last scrolled the view
    drag_scrolled: f64,
    /// a left-button drag handed to the program (`drags_to_program`): the last cell reported (1-based col, row)
    app_drag: Option<(usize, usize)>,
    /// what the program last put on the clipboard itself (OSC 52), until the next press it gets or key: Claude's
    /// full-screen view selects and copies on its own, so with nothing selected here the menu's Copy copies this
    program_copy: Option<String>,
    notice: Option<(String, f64)>,
    /// cells of the link under the pointer while ⌘ (Ctrl elsewhere) is held: drawn underlined
    hover_link: Vec<Point>,
    /// a .md file clicked, as written: the app shows it
    page_asked: Option<String>,
    pub focus_next: bool,
    shown: Arc<AtomicBool>,
    rows: RowCache,
    spin: Spin,
    /// waits for the PTY reader thread to end (after Msg::Shutdown)
    reader: Option<Box<dyn FnOnce() + Send>>,
    /// the context the waker asks for frames, if there's a window (`rebind`)
    repaint: Arc<std::sync::Mutex<Option<egui::Context>>>,
}

/// The braille spinner (Node's ora `dots`) drawn in place of the star of Claude's spinner line.
const SPINNER: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];

/// Whether a row has the shape of Claude's spinner line (`✻ Calculating… (12s · ↓ 300 tokens)`): at its start a
/// star of the animation (`*` in place of `✳` off macOS), a space, then a word. Whether it is live is `Spin`'s.
fn is_claude_spinner(row: &[CellLook]) -> bool {
    match row {
        [star, word, ..] => star.col == 0 && "·✢✳*✶✻✽".contains(star.c) && word.col == 2 && word.c.is_alphabetic(),
        _ => false,
    }
}

/// Claude's spinner line as seen over the frames: its words (up to the ellipsis or the parenthesis) and its star,
/// and when that star last changed.
struct Spin {
    word: String,
    star: char,
    /// the times of the star's last two changes, older first
    changed: [f64; 2],
}

impl Default for Spin {
    fn default() -> Self {
        Self { word: String::new(), star: ' ', changed: [f64::NEG_INFINITY; 2] }
    }
}

impl Spin {
    /// The braille frame to draw in place of the star of a spinner-shaped `row` at `now`, or None: its star
    /// hasn't changed twice since its words were first seen, the last time within the last second, so Claude
    /// isn't animating it (the line that closes a turn,
    /// a claude stopped or gone mid-turn, another program's line of that shape, reduced motion).
    fn frame(&mut self, row: &[CellLook], now: f64) -> Option<char> {
        let word: String = row[1..].iter().map(|c| c.c).take_while(|&c| c != '…' && c != '(').collect();
        if word != self.word {
            *self = Self { word, star: row[0].c, ..Self::default() };
        } else if row[0].c != self.star {
            self.star = row[0].c;
            self.changed = [self.changed[1], now];
        }
        (self.changed[0].is_finite() && now - self.changed[1] < 1.0).then(|| SPINNER[(now / 0.08) as usize % SPINNER.len()])
    }
}

/// Seconds since the app started, on a clock that goes on across windows (egui's input time starts again with
/// each window, see `Terminal::rebind`).
pub fn clock() -> f64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_secs_f64()
}

/// One cell as the row cache sees it: everything that decides its pixels. Blank cells on the default
/// background are left out.
#[derive(Clone, PartialEq, Eq, Hash)]
struct CellLook {
    col: u16,
    c: char,
    /// combining characters drawn on it
    zw: Option<Box<[char]>>,
    fg: Color32,
    bg: Color32,
    bold: bool,
    underline: bool,
    wide: bool,
}

/// What turns a row's cells into shapes besides the cells: when any of it changes, every cached row goes.
#[derive(Clone, PartialEq)]
struct RowParams {
    cell: Vec2,
    advance: (f32, f32),
    font: FontId,
    bold: FontId,
    /// the second, half-opacity pass of font-thicken, this far right (0: none)
    thick: f32,
    bg: Color32,
    ppp: f32,
}

/// The shapes of the rows on screen, keyed by their cells. A row that didn't change, or only moved (output
/// scrolling up), is drawn from here: only new rows are laid out. While Claude works that is the spinner
/// line and the few lines below it, not the whole screen every frame.
#[derive(Default)]
struct RowCache {
    params: Option<RowParams>,
    rows: HashMap<u64, CachedRow, rustc_hash::FxBuildHasher>,
    /// the pass that last drew this terminal, and egui's glyph atlas fill after it
    pass: u64,
    fill: f32,
    /// cells per screen row, reused every frame, and each row's key (0: empty)
    grid: Vec<Vec<CellLook>>,
    keys: Vec<u64>,
    /// the rows the wheel moved, on their way
    glide: crate::glide::Glide,
}

struct CachedRow {
    cells: Vec<CellLook>,
    /// relative to the row's top-left corner
    shapes: Vec<egui::Shape>,
    pass: u64,
}

/// Children are listed per thread (/proc/PID/task/TID/children) and fish is multi-threaded: read them all.
#[cfg(not(target_os = "macos"))]
fn child_named(pid: u32, name: &str) -> bool {
    let Ok(tasks) = std::fs::read_dir(format!("/proc/{pid}/task")) else { return false };
    tasks.flatten().any(|task| {
        std::fs::read_to_string(task.path().join("children")).is_ok_and(|list| {
            list.split_whitespace().any(|c| std::fs::read_to_string(format!("/proc/{c}/comm")).is_ok_and(|n| n.trim_end() == name))
        })
    })
}

/// macOS: libproc lists a process's children and names them.
#[cfg(target_os = "macos")]
fn child_named(pid: u32, name: &str) -> bool {
    cs::macos::children(pid as libc::pid_t)
        .into_iter()
        .any(|c| cs::macos::name(c).as_deref() == Some(name) || cs::macos::arg0_name(c).as_deref() == Some(name))
}

/// The process group in the foreground of `pid`'s terminal, by its leader, unless it is `pid`'s own (the shell waits at
/// its prompt).
fn foreground(pid: u32) -> Option<u32> {
    #[cfg(target_os = "macos")]
    let (front, own) = cs::macos::foreground(pid as libc::pid_t)?;
    #[cfg(not(target_os = "macos"))]
    let (front, own) = {
        // "pid (comm) state ppid pgrp session tty tpgid …": comm may hold spaces and parentheses
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let f: Vec<i32> = stat.rsplit_once(')')?.1.split_whitespace().skip(1).take(5).filter_map(|v| v.parse().ok()).collect();
        (*f.get(4)?, *f.get(1)?)
    };
    (front > 0 && front != own).then_some(front as u32)
}

impl Drop for Terminal {
    fn drop(&mut self) {
        // The event loop drops the PTY, which sends SIGHUP to the shell (and claude in it) and waits for it to end: on a
        // thread of its own, since a loop that has ended already leaves that to whoever lets go of it
        let _ = self.sender.send(Msg::Shutdown);
        if let Some(join) = self.reader.take() {
            std::thread::spawn(join);
        }
    }
}

/// The look of a run of cells, as one SGR sequence.
#[derive(Clone, PartialEq)]
struct Sgr {
    fg: AColor,
    bg: AColor,
    flags: Flags,
    underline: Option<AColor>,
}

impl Sgr {
    const FLAGS: [(Flags, &'static str); 11] = [
        (Flags::BOLD, "1"),
        (Flags::DIM, "2"),
        (Flags::ITALIC, "3"),
        (Flags::UNDERLINE, "4"),
        (Flags::DOUBLE_UNDERLINE, "4:2"),
        (Flags::UNDERCURL, "4:3"),
        (Flags::DOTTED_UNDERLINE, "4:4"),
        (Flags::DASHED_UNDERLINE, "4:5"),
        (Flags::INVERSE, "7"),
        (Flags::HIDDEN, "8"),
        (Flags::STRIKEOUT, "9"),
    ];

    fn of(cell: &alacritty_terminal::term::cell::Cell) -> Self {
        let mask = Self::FLAGS.iter().fold(Flags::empty(), |m, (f, _)| m | *f);
        Sgr { fg: cell.fg, bg: cell.bg, flags: cell.flags & mask, underline: cell.underline_color() }
    }

    fn write(&self, out: &mut Vec<u8>) {
        use std::io::Write as _;
        out.extend_from_slice(b"\x1b[0");
        for (f, code) in Self::FLAGS {
            if self.flags.contains(f) {
                let _ = write!(out, ";{code}");
            }
        }
        let color = |out: &mut Vec<u8>, c: AColor, base: u16, bright: u16, ext: u16| {
            let _ = match c {
                AColor::Named(n) => match n as u16 {
                    i @ 0..=7 => write!(out, ";{}", base + i),
                    i @ 8..=15 => write!(out, ";{}", bright + i - 8),
                    i @ 259..=266 => write!(out, ";{}", base + i - 259), // DimBlack…: dim is a flag of its own
                    _ => Ok(()),                                       // the default color
                },
                AColor::Indexed(i) => write!(out, ";{ext};5;{i}"),
                AColor::Spec(Rgb { r, g, b }) => write!(out, ";{ext};2;{r};{g};{b}"),
            };
        };
        color(out, self.fg, 30, 90, 38);
        color(out, self.bg, 40, 100, 48);
        if let Some(c) = self.underline {
            color(out, c, 58, 58, 58);
        }
        out.push(b'm');
    }
}

/// The screen and scrollback of `term` as bytes that draw them again in a fresh Term of the same size, as VS
/// Code revives its terminals: every row with its colors and attributes (wrapped rows written in full, so they
/// wrap again), then the cursor and the modes the program set (bracketed paste, mouse, focus reports…).
pub fn ansi_snapshot<L: EventListener>(term: &Term<L>) -> Vec<u8> {
    use std::io::Write as _;
    let g = term.grid();
    let mode = *term.mode();
    let mut out = Vec::new();
    if mode.contains(TermMode::ALT_SCREEN) {
        out.extend_from_slice(b"\x1b[?1049h");
    }
    let (top, bottom, cols) = (-(g.history_size() as i32), g.screen_lines() as i32 - 1, g.columns());
    let blank = |c: &alacritty_terminal::term::cell::Cell| {
        c.c == ' ' && c.bg == AColor::Named(NamedColor::Background) && c.zerowidth().is_none() && !c.flags.intersects(Flags::INVERSE | Flags::ALL_UNDERLINES | Flags::STRIKEOUT)
    };
    let plain = Sgr { fg: AColor::Named(NamedColor::Foreground), bg: AColor::Named(NamedColor::Background), flags: Flags::empty(), underline: None };
    let mut cur = plain.clone();
    for line in top..=bottom {
        let row = &g[Line(line)];
        let wrapped = row[Column(cols - 1)].flags.contains(Flags::WRAPLINE);
        let end = if wrapped { cols } else { (0..cols).rev().find(|&c| !blank(&row[Column(c)])).map_or(0, |c| c + 1) };
        for col in 0..end {
            let cell = &row[Column(col)];
            if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            let sgr = Sgr::of(cell);
            if sgr != cur {
                sgr.write(&mut out);
                cur = sgr;
            }
            let mut buf = [0u8; 4];
            out.extend_from_slice((if cell.c == '\0' { ' ' } else { cell.c }).encode_utf8(&mut buf).as_bytes());
            for z in cell.zerowidth().unwrap_or_default() {
                out.extend_from_slice(z.encode_utf8(&mut buf).as_bytes());
            }
        }
        if line < bottom && !wrapped {
            // plain first: a line scrolled in takes the background in effect
            if cur != plain {
                out.extend_from_slice(b"\x1b[0m");
                cur = plain.clone();
            }
            out.extend_from_slice(b"\r\n");
        }
    }
    let cursor = g.cursor.point;
    let _ = write!(out, "\x1b[0m\x1b[{};{}H", cursor.line.0 + 1, cursor.column.0 + 1);
    let modes = [
        (TermMode::SHOW_CURSOR, "?25"),
        (TermMode::APP_CURSOR, "?1"),
        (TermMode::ORIGIN, "?6"),
        (TermMode::LINE_WRAP, "?7"),
        (TermMode::MOUSE_REPORT_CLICK, "?1000"),
        (TermMode::MOUSE_DRAG, "?1002"),
        (TermMode::MOUSE_MOTION, "?1003"),
        (TermMode::FOCUS_IN_OUT, "?1004"),
        (TermMode::UTF8_MOUSE, "?1005"),
        (TermMode::SGR_MOUSE, "?1006"),
        (TermMode::ALTERNATE_SCROLL, "?1007"),
        (TermMode::URGENCY_HINTS, "?1042"),
        (TermMode::BRACKETED_PASTE, "?2004"),
        (TermMode::INSERT, "4"),
        (TermMode::LINE_FEED_NEW_LINE, "20"),
    ];
    for (m, code) in modes {
        if mode.contains(m) != TermMode::default().contains(m) {
            let _ = write!(out, "\x1b[{code}{}", if mode.contains(m) { 'h' } else { 'l' });
        }
    }
    if mode.contains(TermMode::APP_KEYPAD) {
        out.extend_from_slice(b"\x1b=");
    }
    let kitty = [TermMode::DISAMBIGUATE_ESC_CODES, TermMode::REPORT_EVENT_TYPES, TermMode::REPORT_ALTERNATE_KEYS, TermMode::REPORT_ALL_KEYS_AS_ESC, TermMode::REPORT_ASSOCIATED_TEXT]
        .iter()
        .enumerate()
        .filter(|(_, m)| mode.contains(**m))
        .fold(0, |n, (i, _)| n | 1 << i);
    if kitty != 0 {
        let _ = write!(out, "\x1b[>{kitty}u");
    }
    out
}

/// Claude Code's fullscreen UI with real clicks: `CSA_CLICK_SESSION=<id> CSA_CLICK_CWD=<dir> cargo test --release
/// claude_click -- --ignored --nocapture` (resumes that session; sends nothing to the model).
#[cfg(test)]
mod claude_click_tests {
    use super::*;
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
}

#[cfg(test)]
mod restart_tests {
    use super::*;
    use crate::ptyd::tests::{connect, start_keeper};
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
}

#[cfg(test)]
mod snapshot_tests {
    use super::*;
    use alacritty_terminal::event::VoidListener;

    fn term(cols: usize, lines: usize, bytes: &[u8]) -> Term<VoidListener> {
        let mut t = Term::new(Config::default(), &Size { cols, lines }, VoidListener);
        let mut p: alacritty_terminal::vte::ansi::Processor = alacritty_terminal::vte::ansi::Processor::new();
        p.advance(&mut t, bytes);
        t
    }

    /// Every cell (scrollback too) as "line,column: what it holds".
    fn cells(t: &Term<VoidListener>) -> Vec<String> {
        let g = t.grid();
        (-(g.history_size() as i32)..g.screen_lines() as i32)
            .flat_map(|l| {
                (0..g.columns()).map(move |c| {
                    let cell = &g[Line(l)][Column(c)];
                    format!("{l},{c}: {:?} {:?} {:?} {:?} {:?} {:?}", cell.c, cell.fg, cell.bg, cell.flags, cell.zerowidth(), cell.underline_color())
                })
            })
            .collect()
    }

    fn same(a: &Term<VoidListener>, b: &Term<VoidListener>) {
        let (ca, cb) = (cells(a), cells(b));
        if let Some(i) = (0..ca.len().max(cb.len())).find(|&i| ca.get(i) != cb.get(i)) {
            panic!("first difference:\n  before {:?}\n  after  {:?}", ca.get(i), cb.get(i));
        }
    }

    /// Snapshot, then draw it in a fresh terminal: the same cells (scrollback too), cursor and modes.
    #[test]
    fn a_snapshot_draws_the_same_screen_again() {
        let mut input = Vec::new();
        for i in 0..30 {
            input.extend(format!("line {i} \x1b[1;31mbold red\x1b[0m \x1b[38;5;208m208\x1b[48;2;1;2;3m rgb bg\x1b[0m\r\n").bytes());
        }
        input.extend("\x1b[3;4:3;58;5;99mcurly\x1b[0m 中文 e\u{301} \x1b[7minv\x1b[0m\r\n".bytes());
        input.extend(format!("{}\r\n", "w".repeat(25)).bytes()); // wraps once at 20 columns
        input.extend(b"\x1b[2mdim\x1b[0m\x1b[?2004h\x1b[?1004h\x1b[?1006h\x1b[?1000h\x1b[?25l\x1b[5;7H");
        let a = term(20, 8, &input);
        let b = term(20, 8, &ansi_snapshot(&a));
        same(&a, &b);
        assert_eq!(a.grid().cursor.point, b.grid().cursor.point);
        assert_eq!(*a.mode(), *b.mode());
        assert!(a.grid().history_size() > 10, "the scrollback is part of it");
    }

    #[test]
    fn the_alternate_screen_comes_back_on_the_alternate_screen() {
        let a = term(20, 5, b"main\r\n\x1b[?1049h\x1b[Hfull screen app");
        let b = term(20, 5, &ansi_snapshot(&a));
        assert!(b.mode().contains(TermMode::ALT_SCREEN));
        same(&a, &b);
    }
}

#[derive(Clone)]
pub struct Palette {
    pub fg: Color32,
    pub bg: Color32,
    pub cursor: Color32,
    pub selection: Color32,
    pub ansi: [Color32; 16],
    /// colors for dim (SGR 2) text: Konsole's ColorNFaint / ForegroundFaint
    pub faint: [Color32; 8],
    pub fg_faint: Color32,
}

impl Default for Palette {
    fn default() -> Self {
        let h = |c: u32| Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8);
        Self {
            fg: h(0xd4d4d4),
            bg: h(0x161617),
            cursor: h(0xd4d4d4),
            selection: Color32::from_rgba_unmultiplied(0x3d, 0x8b, 0xfd, 90),
            ansi: [
                h(0x1f1f20), h(0xf28b82), h(0x3fb27f), h(0xe8b33c), h(0x3d8bfd), h(0xa879e8), h(0x4fb3c8), h(0xd4d4d4),
                h(0x6b6b70), h(0xf6a39c), h(0x5fd19b), h(0xf2c766), h(0x6aa7ff), h(0xc19bf2), h(0x75cde0), h(0xf2f2f2),
            ],
            faint: [
                h(0x1f1f20), h(0xb8706a), h(0x32906a), h(0xba8f30), h(0x3170cc), h(0x8661ba), h(0x3f90a0), h(0x9a9a9a),
            ],
            fg_faint: h(0x9a9a9a),
        }
    }
}

/// The terminal look of the user's default Konsole profile: its color scheme (16 colors, faint colors,
/// foreground, background) and font. Claude Code themes based on `dark-ansi` draw with these 16 colors,
/// so Claude looks the same here as in Konsole.
pub struct KonsoleLook {
    pub palette: Palette,
    /// fontconfig pattern, e.g. "RobotoMono Nerd Font:style=Medium"
    pub font: Option<String>,
    /// font size in logical px (points × 96/72, as Konsole draws it)
    pub font_px: Option<f32>,
    /// heavier glyphs (Ghostty's font-thicken)
    pub thicken: bool,
}

fn ini_get<'a>(text: &'a str, section: &str, key: &str) -> Option<&'a str> {
    let mut in_sec = false;
    for line in text.lines() {
        let l = line.trim();
        if l.starts_with('[') {
            in_sec = l == format!("[{section}]");
        } else if in_sec && let Some((k, v)) = l.split_once('=') && k.trim() == key {
            return Some(v.trim());
        }
    }
    None
}

fn parse_rgb(v: &str) -> Option<Color32> {
    let p: Vec<u8> = v.split(',').filter_map(|x| x.trim().parse().ok()).collect();
    (p.len() >= 3).then(|| Color32::from_rgb(p[0], p[1], p[2]))
}

impl KonsoleLook {
    pub fn load() -> Option<Self> {
        let home = std::env::var("HOME").ok()?;
        let rc = std::fs::read_to_string(format!("{home}/.config/konsolerc")).unwrap_or_default();
        let profile_name = ini_get(&rc, "Desktop Entry", "DefaultProfile").unwrap_or("").to_string();
        let profile = std::fs::read_to_string(format!("{home}/.local/share/konsole/{profile_name}")).ok()?;
        let scheme_name = ini_get(&profile, "Appearance", "ColorScheme").unwrap_or("Breeze");
        let scheme = [format!("{home}/.local/share/konsole/{scheme_name}.colorscheme"), format!("/usr/share/konsole/{scheme_name}.colorscheme")]
            .iter()
            .find_map(|p| std::fs::read_to_string(p).ok())?;
        let c = |sec: &str| ini_get(&scheme, sec, "Color").and_then(parse_rgb);
        let mut pal = Palette::default();
        pal.fg = c("Foreground")?;
        pal.bg = c("Background")?;
        pal.fg_faint = c("ForegroundFaint").unwrap_or(pal.fg);
        for i in 0..8 {
            if let Some(v) = c(&format!("Color{i}")) {
                pal.ansi[i] = v;
            }
            if let Some(v) = c(&format!("Color{i}Intense")) {
                pal.ansi[i + 8] = v;
            }
            pal.faint[i] = c(&format!("Color{i}Faint")).unwrap_or(pal.ansi[i]);
        }
        pal.cursor = pal.fg;
        // Font=RobotoMono Nerd Font [GOOG],12,-1,5,500,0,0,0,0,0,0,0,0,0,0,1,Medium,0,0
        let (mut font, mut font_px) = (None, None);
        if let Some(f) = ini_get(&profile, "Appearance", "Font") {
            let parts: Vec<&str> = f.split(',').collect();
            let family = parts.first().map(|s| s.split(" [").next().unwrap_or(s).trim().to_string());
            let style = parts.get(16).map(|s| s.trim()).filter(|s| !s.is_empty());
            font = family.map(|fam| match style {
                Some(st) => format!("{fam}:style={st}"),
                None => fam,
            });
            font_px = parts.get(1).and_then(|p| p.trim().parse::<f32>().ok()).filter(|p| *p > 0.0).map(|pt| pt * 96.0 / 72.0);
        }
        Some(Self { palette: pal, font, font_px, thicken: false })
    }
}

fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(m(a.r(), b.r()), m(a.g(), b.g()), m(a.b(), b.b()))
}

fn parse_hex(v: &str) -> Option<Color32> {
    let h = v.trim().trim_start_matches('#');
    let n = u32::from_str_radix(h.get(..6)?, 16).ok()?;
    (h.len() == 6).then(|| Color32::from_rgb((n >> 16) as u8, (n >> 8) as u8, n as u8))
}

impl KonsoleLook {
    /// The same look from the user's Ghostty config (the terminal on macOS): background, foreground,
    /// palette = N=#rrggbb, font-family + font-style, font-size (points = logical px on macOS).
    /// Dim text like Ghostty's default faint-opacity 0.5: the color halfway to the background.
    pub fn load_ghostty() -> Option<Self> {
        let text = ghostty_config()?;
        let mut pal = Palette::default();
        let (mut family, mut style, mut size, mut thicken) = (None, None, None, false);
        let mut any = false;
        for line in text.lines() {
            let l = line.trim();
            if l.starts_with('#') {
                continue;
            }
            let Some((k, v)) = l.split_once('=') else { continue };
            let (k, v) = (k.trim(), v.trim().trim_matches('"'));
            match k {
                "background" => pal.bg = parse_hex(v).unwrap_or(pal.bg),
                "foreground" => pal.fg = parse_hex(v).unwrap_or(pal.fg),
                "palette" => {
                    if let Some((i, c)) = v.split_once('=') && let (Ok(i), Some(c)) = (i.trim().parse::<usize>(), parse_hex(c)) && i < 16 {
                        pal.ansi[i] = c;
                    }
                }
                "font-family" if family.is_none() && !v.is_empty() => family = Some(v.to_string()),
                "font-style" if !v.is_empty() => style = Some(v.to_string()),
                "font-size" => size = v.parse::<f32>().ok().filter(|s| *s > 0.0),
                "font-thicken" => thicken = v == "true",
                _ => continue,
            }
            any = true;
        }
        if !any {
            return None;
        }
        pal.cursor = pal.fg;
        pal.fg_faint = mix(pal.fg, pal.bg, 0.5);
        for i in 0..8 {
            pal.faint[i] = mix(pal.ansi[i], pal.bg, 0.5);
        }
        let font = family.map(|f| match style {
            Some(st) => format!("{f}:style={st}"),
            None => f,
        });
        Some(Self { palette: pal, font, font_px: size, thicken })
    }
}

/// The app's own terminal look, over the Ghostty (macOS) or Konsole one, which stay as they are:
/// ~/.config/claude-sessions/terminal.toml with `foreground` and/or `background` as "#RRGGBB" (or "#RRGGBBAA",
/// the alpha ignored: the terminal is opaque) and `font-size` (points, as Ghostty's). Read at start and again when
/// it changes (App::tick). Dim text follows the colors as in Ghostty: halfway to the background.
pub fn own_look_path() -> std::path::PathBuf {
    let base = std::env::var("XDG_CONFIG_HOME").unwrap_or_else(|_| format!("{}/.config", std::env::var("HOME").unwrap_or_default()));
    format!("{base}/claude-sessions/terminal.toml").into()
}

/// terminal.toml (`text`): its colors over `pal`, and its font size (Some when it sets one); Err (what's wrong in
/// it: a bad file, an unknown key, a value that isn't a color or a size) changes nothing.
pub fn own_look(pal: &mut Palette, text: &str) -> Result<Option<f32>, String> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Own {
        foreground: Option<String>,
        background: Option<String>,
        #[serde(rename = "font-size")]
        font_size: Option<f32>,
    }
    let own: Own = toml::from_str(text).map_err(|e| e.message().to_string())?;
    if let Some(size) = own.font_size.filter(|s| !(6.0..=72.0).contains(s)) {
        return Err(format!("font-size = {size} isn't a size from 6 to 72"));
    }
    let color = |key: &str, v: &Option<String>| {
        let Some(v) = v.as_deref() else { return Ok(None) };
        let h = v.trim().trim_start_matches('#');
        parse_hex(if h.len() == 8 { h.get(..6).unwrap_or(h) } else { h }).map(Some).ok_or_else(|| format!("{key} = \"{v}\" isn't a #RRGGBB color"))
    };
    let (fg, bg) = (color("foreground", &own.foreground)?, color("background", &own.background)?);
    if let Some(c) = fg {
        pal.fg = c;
    }
    if let Some(c) = bg {
        pal.bg = c;
        for i in 0..8 {
            pal.faint[i] = mix(pal.ansi[i], c, 0.5);
        }
    }
    if fg.is_some() || bg.is_some() {
        pal.fg_faint = mix(pal.fg, pal.bg, 0.5);
    }
    Ok(own.font_size)
}

/// The user's Ghostty config files, joined (later lines win, as in Ghostty); None without any.
fn ghostty_config() -> Option<String> {
    let home = std::env::var("HOME").ok()?;
    let xdg = std::env::var("XDG_CONFIG_HOME").unwrap_or_else(|_| format!("{home}/.config"));
    let paths = [
        format!("{xdg}/ghostty/config"),
        format!("{xdg}/ghostty/config.ghostty"),
        format!("{home}/Library/Application Support/com.mitchellh.ghostty/config"),
        format!("{home}/Library/Application Support/com.mitchellh.ghostty/config.ghostty"),
    ];
    let mut text = String::new();
    for p in &paths {
        if let Ok(t) = std::fs::read_to_string(p) {
            text.push_str(&t);
            text.push('\n');
        }
    }
    (!text.trim().is_empty()).then_some(text)
}

/// Ghostty's macos-option-as-alt (the last one set): "left", "right", "true" (both) or "false".
#[cfg(target_os = "macos")]
pub fn ghostty_option_as_alt() -> Option<String> {
    option_as_alt_in(&ghostty_config()?)
}

#[cfg(any(target_os = "macos", test))]
fn option_as_alt_in(config: &str) -> Option<String> {
    config
        .lines()
        .filter_map(|l| l.trim().split_once('='))
        .filter(|(k, _)| k.trim() == "macos-option-as-alt")
        .map(|(_, v)| v.trim().trim_matches('"').to_ascii_lowercase())
        .next_back()
}

fn rgb(c: Rgb) -> Color32 {
    Color32::from_rgb(c.r, c.g, c.b)
}

impl Palette {
    fn indexed(&self, i: usize) -> Color32 {
        match i {
            0..=15 => self.ansi[i],
            16..=231 => {
                let i = i - 16;
                let v = |x: usize| if x == 0 { 0 } else { (55 + x * 40) as u8 };
                Color32::from_rgb(v(i / 36), v(i / 6 % 6), v(i % 6))
            }
            232..=255 => {
                let g = (8 + (i - 232) * 10) as u8;
                Color32::from_rgb(g, g, g)
            }
            _ => self.fg,
        }
    }

    /// Dim text: the scheme's faint color for the default foreground and the 8 base colors.
    fn resolve_faint(&self, c: AColor, colors: &Colors) -> Option<Color32> {
        match c {
            AColor::Named(NamedColor::Foreground) | AColor::Named(NamedColor::DimForeground) => Some(self.fg_faint),
            AColor::Named(n) if (n as usize) < 8 && colors[n].is_none() => Some(self.faint[n as usize]),
            AColor::Indexed(i) if i < 8 && colors[i as usize].is_none() => Some(self.faint[i as usize]),
            _ => None,
        }
    }

    fn resolve(&self, c: AColor, colors: &Colors, bold: bool) -> Color32 {
        match c {
            AColor::Spec(v) => rgb(v),
            AColor::Indexed(i) => {
                let i = if bold && i < 8 { i + 8 } else { i } as usize;
                colors[i].map(rgb).unwrap_or_else(|| self.indexed(i))
            }
            AColor::Named(n) => {
                let n = if bold { n.to_bright() } else { n };
                if let Some(v) = colors[n] {
                    return rgb(v);
                }
                match n {
                    NamedColor::Foreground | NamedColor::BrightForeground => self.fg,
                    NamedColor::DimForeground => self.fg_faint,
                    NamedColor::Background => self.bg,
                    NamedColor::Cursor => self.cursor,
                    n if (n as usize) < 16 => self.ansi[n as usize],
                    n => self.faint[(n as usize - NamedColor::DimBlack as usize) % 8],
                }
            }
        }
    }
}

/// What every tab's program gets in its environment besides the app's own.
fn term_env(mut env: HashMap<String, String>) -> HashMap<String, String> {
    env.insert("TERM".into(), "xterm-256color".into());
    env.insert("COLORTERM".into(), "truecolor".into());
    env.entry("COLORFGBG".into()).or_insert_with(|| "15;0".into());
    env
}

impl Terminal {
    /// A terminal running `program` inside this process: it ends with the app. For tests, the demo tabs, and
    /// when there is no PTY keeper.
    pub fn spawn(
        ctx: &egui::Context,
        program: &str,
        args: &[String],
        cwd: &str,
        env: HashMap<String, String>,
    ) -> std::io::Result<Self> {
        let opts = Options {
            shell: Some(Shell::new(program.into(), args.to_vec())),
            working_directory: Some(cwd.into()),
            drain_on_exit: true,
            env: term_env(env),
        };
        let ws = WindowSize { num_lines: 30, num_cols: 100, cell_width: 8, cell_height: 16 };
        let pty = tty::new(&opts, ws, 0)?;
        let pid = pty.child().id();
        Self::start(ctx, pty, pid, (100, 30), None)
    }

    /// A terminal whose program the PTY keeper runs (src/ptyd.rs), so it outlives this app. Also returns the
    /// keeper's id of the session.
    pub fn spawn_kept(
        keeper: &crate::ptyd::Client,
        tab: u64,
        ctx: &egui::Context,
        program: &str,
        args: &[String],
        cwd: &str,
        env: HashMap<String, String>,
    ) -> std::io::Result<(Self, u64)> {
        let mut all: HashMap<String, String> = std::env::vars().collect();
        all.extend(term_env(env));
        let (sid, pty) = keeper.spawn(tab, program, args, cwd, all.into_iter().collect(), (100, 30))?;
        let pid = pty.pid;
        Ok((Self::start(ctx, pty, pid, (100, 30), None)?, sid))
    }

    /// A session an app before this one left with the keeper. Its screen comes back from the snapshot that app
    /// saved before restarting; after a crash there is none, and the program redraws itself: the PTY is made a
    /// row shorter now, and the first frame's real size reaches it as a resize.
    pub fn adopt(ctx: &egui::Context, pty: crate::ptyd::HeldPty, snap: Option<(&crate::ptyd::Snapshot, &[u8])>) -> std::io::Result<Self> {
        let pid = pty.pid;
        match snap {
            Some((s, screen)) if s.cols > 0 && s.lines > 0 => {
                let mut t = Self::start(ctx, pty, pid, (s.cols, s.lines), Some(screen))?;
                t.title = s.title.clone();
                Ok(t)
            }
            _ => {
                let (rows, cols) = pty.size().unwrap_or((30, 100));
                let rows = rows.saturating_sub(1).max(1);
                pty.set_size(rows, cols);
                Self::start(ctx, pty, pid, (cols as usize, rows as usize), None)
            }
        }
    }

    /// The terminal around a running PTY: its screen (drawn from `screen`, a snapshot, when given) and the
    /// thread that reads the PTY into it.
    fn start<P>(ctx: &egui::Context, pty: P, pid: u32, size: (usize, usize), screen: Option<&[u8]>) -> std::io::Result<Self>
    where
        P: tty::EventedPty + alacritty_terminal::event::OnResize + Send + 'static,
    {
        let (tx, rx) = channel();
        let (wake, wake_rx) = channel::<()>();
        let repaint = Arc::new(std::sync::Mutex::new(Some(ctx.clone())));
        let c = repaint.clone();
        // ends when the terminal (and every Listener clone) is gone
        std::thread::Builder::new().name("term-waker".into()).spawn(move || {
            while wake_rx.recv().is_ok() {
                while wake_rx.try_recv().is_ok() {}
                // the window of the moment; none while the app has no window (closed to the tray)
                if let Some(c) = c.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
                    c.request_repaint();
                }
                // what arrives meanwhile is drawn by one frame right after
                std::thread::sleep(MIN_FRAME);
            }
        })?;
        let shown = Arc::new(AtomicBool::new(true));
        let listener = Listener { tx, wake, shown: shown.clone() };
        let term = Arc::new(FairMutex::new(Term::new(Config::default(), &Size { cols: size.0, lines: size.1 }, listener.clone())));
        if let Some(screen) = screen {
            let mut parser: alacritty_terminal::vte::ansi::Processor = alacritty_terminal::vte::ansi::Processor::new();
            parser.advance(&mut *term.lock(), screen);
        }
        let ev = EventLoop::new(term.clone(), listener, pty, true, false)?;
        let sender = ev.channel();
        let thread = ev.spawn();
        let reader: Box<dyn FnOnce() + Send> = Box::new(move || {
            let _ = thread.join();
        });
        Ok(Self {
            term,
            sender,
            rx,
            pid,
            exited: false,
            title: String::new(),
            bell: false,
            size,
            cell: vec2(8.0, 16.0),
            advance: (8.0, 8.0),
            preedit: String::new(),
            scroll_acc: 0.0,
            wheeled: f64::NEG_INFINITY,
            drag_scrolled: 0.0,
            app_drag: None,
            program_copy: None,
            notice: None,
            hover_link: Vec::new(),
            page_asked: None,
            focus_next: true,
            shown,
            rows: RowCache::default(),
            spin: Spin::default(),
            reader: Some(reader),
            repaint,
        })
    }

    /// Draws in another window from now on (the app's window is made anew after it was closed to the tray), or
    /// in none (`None`: nothing asks for frames). Rows laid out for the old window's fonts are dropped.
    pub fn rebind(&mut self, ctx: Option<&egui::Context>) {
        *self.repaint.lock().unwrap_or_else(|e| e.into_inner()) = ctx.cloned();
        self.rows = RowCache::default();
        // times of the old window's clock (egui's input time starts again with each window)
        self.notice = None;
        self.drag_scrolled = 0.0;
        self.app_drag = None;
        self.focus_next = ctx.is_some();
    }

    /// Stops reading the PTY and waits until the reader has: what the program writes from now on stays in the
    /// PTY for whoever reads it next (the app after a restart), and the screen no longer changes.
    /// Ends a terminal that lives inside the app (no keeper to hang it up): the PTY is dropped, which sends SIGHUP to its
    /// program, and the terminal counts as exited.
    pub fn hang_up(&mut self) {
        let _ = self.sender.send(Msg::Shutdown);
        self.exited = true;
    }

    pub fn stop_reading(&mut self) {
        let _ = self.sender.send(Msg::Shutdown);
        if let Some(join) = self.reader.take() {
            join();
        }
    }

    /// The screen and scrollback as bytes that draw them again (`ansi_snapshot`), with the size they are for.
    pub fn snapshot(&self) -> (usize, usize, Vec<u8>) {
        let t = self.term.lock();
        (t.grid().columns(), t.grid().screen_lines(), ansi_snapshot(&t))
    }

    pub fn write(&mut self, bytes: impl Into<Vec<u8>>) {
        let bytes: Vec<u8> = bytes.into();
        if !bytes.is_empty() {
            Notifier(self.sender.clone()).notify(bytes);
        }
    }

    /// Type text as if pasted (bracketed when the app asked for it), e.g. dropped file paths.
    pub fn paste(&mut self, text: &str) {
        let mode = *self.term.lock().mode();
        if mode.contains(TermMode::BRACKETED_PASTE) {
            self.write(format!("\x1b[200~{}\x1b[201~", text.replace('\x1b', "")));
        } else {
            self.write(text.replace("\r\n", "\r").replace('\n', "\r"));
        }
    }

    /// Whether this terminal is on screen (selected tab of a visible window): only then does output ask for frames.
    pub fn set_shown(&mut self, shown: bool) {
        self.shown.store(shown, Ordering::Relaxed);
    }

    /// Handles what the terminal reported: replies the shell waits for, exit, title, bell. Called for every tab
    /// each tick (App::logic), not only the one on screen.
    pub fn drain_events(&mut self, ctx: &egui::Context, pal: &Palette) {
        while let Ok(e) = self.rx.try_recv() {
            match e {
                TermEvent::PtyWrite(s) => self.write(s),
                TermEvent::Title(t) => self.title = t,
                TermEvent::ResetTitle => self.title.clear(),
                TermEvent::Bell => self.bell = true,
                TermEvent::ChildExit(_) | TermEvent::Exit => self.exited = true,
                TermEvent::ClipboardStore(_, s) => {
                    self.program_copy = Some(s.clone()).filter(|s| !s.is_empty()); // empty: it cleared the clipboard
                    ctx.copy_text(s);
                }
                TermEvent::ColorRequest(i, f) => {
                    let c = match i {
                        256 => pal.fg,
                        257 => pal.bg,
                        258 => pal.cursor,
                        i => pal.indexed(i),
                    };
                    self.write(f(Rgb { r: c.r(), g: c.g(), b: c.b() }));
                }
                TermEvent::TextAreaSizeRequest(f) => {
                    self.write(f(WindowSize {
                        num_lines: self.size.1 as u16,
                        num_cols: self.size.0 as u16,
                        cell_width: self.cell.x as u16,
                        cell_height: self.cell.y as u16,
                    }));
                }
                _ => {}
            }
        }
    }

    fn point_at(&self, rect: Rect, pos: Pos2, offset: usize) -> (Point, Side) {
        let x = ((pos.x - rect.left() - PAD) / self.cell.x).max(0.0);
        let col = (x as usize).min(self.size.0.saturating_sub(1));
        let row = (((pos.y - rect.top() - PAD) / self.cell.y).max(0.0) as usize).min(self.size.1.saturating_sub(1));
        let side = if x.fract() < 0.5 { Side::Left } else { Side::Right };
        (Point::new(Line(row as i32 - offset as i32), Column(col)), side)
    }

    /// The screen cell (1-based col, row) under `pos`, held to the grid: past the top it is row 1, past the
    /// bottom the last row, as other terminals report a drag that left the window.
    fn cell_at(&self, rect: Rect, pos: Pos2) -> (usize, usize) {
        let (pt, _) = self.point_at(rect, pos, 0);
        (pt.column.0 + 1, pt.line.0.max(0) as usize + 1)
    }

    /// Hands the left button to the program (`drags_to_program`): the press on the terminal, each move to
    /// another cell while it is held (also outside the window: past the top as row 1, so Claude keeps
    /// scrolling up while the selection grows), and the release wherever it happens.
    fn forward_left_button(&mut self, ui: &egui::Ui, resp: &egui::Response, rect: Rect, mode: TermMode, alt: bool) {
        let events = ui.input(|i| i.events.clone());
        let mut released = false;
        for e in events {
            match e {
                egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: true, .. }
                    if self.app_drag.is_none() && resp.hovered() =>
                {
                    let cell = self.cell_at(rect, pos);
                    self.term.lock().selection = None;
                    if let Some(b) = left_button_bytes(mode, Button::Press, cell.0, cell.1, alt) {
                        self.write(b);
                    }
                    self.app_drag = Some(cell);
                }
                egui::Event::PointerMoved(pos) => {
                    if let Some(last) = self.app_drag {
                        let cell = self.cell_at(rect, pos);
                        if cell != last {
                            if let Some(b) = left_button_bytes(mode, Button::Drag, cell.0, cell.1, alt) {
                                self.write(b);
                            }
                            self.app_drag = Some(cell);
                        }
                    }
                }
                egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: false, .. }
                    if self.app_drag.is_some() =>
                {
                    self.app_drag = None;
                    let cell = self.cell_at(rect, pos);
                    if let Some(b) = left_button_bytes(mode, Button::Release, cell.0, cell.1, alt) {
                        self.write(b);
                    }
                    released = true;
                }
                _ => {}
            }
        }
        // the release went elsewhere (another tab took the frame, the window lost the pointer): end the drag
        // where it was, so the program doesn't wait for it
        if !released
            && !ui.input(|i| i.pointer.primary_down())
            && let Some((col, row)) = self.app_drag.take()
            && let Some(b) = left_button_bytes(mode, Button::Release, col, row, alt)
        {
            self.write(b);
        }
    }

    /// Draws the terminal into the remaining space and feeds it input while focused.
    /// `thicken`: heavier glyphs, as Ghostty's font-thicken.
    pub fn ui(&mut self, ui: &mut egui::Ui, font: &FontId, bold: &FontId, pal: &Palette, thicken: bool) -> egui::Response {
        let ctx = ui.ctx().clone();
        self.drain_events(&ctx, pal);
        let rect = ui.available_rect_before_wrap();
        let resp = ui.allocate_rect(rect, Sense::click_and_drag());
        let id = resp.id;

        // cell size from the font, grid size from the rect
        let (cw, cwb, ch) = ui.fonts_mut(|f| (f.glyph_width(font, 'M'), f.glyph_width(bold, 'M'), f.row_height(font)));
        // whole device pixels per cell, like Ghostty and Konsole: every glyph then starts on a pixel boundary
        // (a 9.6 px cell put glyphs at fractional positions: blurry, uneven text on a 1x screen)
        let ppp = ui.ctx().pixels_per_point();
        let snap = |v: f32| ((v * ppp).round() / ppp).max(1.0);
        self.cell = vec2(snap(cw), snap(ch));
        self.advance = (cw, cwb);
        let cols = (((rect.width() - 2.0 * PAD) / self.cell.x) as usize).max(10);
        let lines = (((rect.height() - 2.0 * PAD) / self.cell.y) as usize).max(3);
        if (cols, lines) != self.size {
            self.size = (cols, lines);
            self.term.lock().resize(Size { cols, lines });
            let _ = self.sender.send(Msg::Resize(WindowSize {
                num_lines: lines as u16,
                num_cols: cols as u16,
                cell_width: self.cell.x as u16,
                cell_height: self.cell.y as u16,
            }));
        }

        if self.focus_next || resp.clicked() || resp.drag_started() {
            resp.request_focus();
            self.focus_next = false;
        }
        ui.memory_mut(|m| {
            m.set_focus_lock_filter(id, egui::EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true })
        });
        let focused = resp.has_focus();

        // selection: drag, double-click = word, triple-click = line. Local (selecting works without Shift),
        // except in a program on the alternate screen that asked for drag reports (`drags_to_program`: Claude's
        // full-screen view selects, scrolls the conversation when the drag reaches the top or bottom, and copies
        // on release by itself): there the left button goes to it, and Shift still selects here. A local
        // selection is copied as soon as the mouse is released, because Claude redraws all the time and a
        // selection may not survive until a key press. A plain click (no drag) does go to a program that asked
        // for mouse reports: Claude's "Jump to bottom" pill, etc.
        let offset = self.term.lock().grid().display_offset();
        // this window's time (reset by `rebind` for the next window)
        let now = ui.input(|i| i.time);
        let mode = *self.term.lock().mode();
        let mods = ui.input(|i| i.modifiers);
        // a press here ends the program's selection too (Claude clears its highlight on a click); with Ctrl/⌘ (a link)
        // or Shift (a selection here) the press never reaches the program
        if resp.hovered() && !mods.shift && !mods.command && ui.input(|i| i.pointer.primary_pressed()) {
            self.program_copy = None;
        }
        if self.app_drag.is_some() || (drags_to_program(mode) && !mods.shift && !mods.command) {
            self.forward_left_button(ui, &resp, rect, mode, mods.alt);
        } else if resp.triple_clicked() || resp.double_clicked() {
            if let Some(p) = resp.interact_pointer_pos() {
                let (pt, side) = self.point_at(rect, p, offset);
                let ty = if resp.triple_clicked() { SelectionType::Lines } else { SelectionType::Semantic };
                self.term.lock().selection = Some(Selection::new(ty, pt, side));
                self.copy_selection(&ctx, now);
            }
        } else if resp.drag_started_by(egui::PointerButton::Primary) {
            if let Some(p) = resp.interact_pointer_pos() {
                let (pt, side) = self.point_at(rect, p, offset);
                self.term.lock().selection = Some(Selection::new(SelectionType::Simple, pt, side));
            }
        } else if resp.dragged_by(egui::PointerButton::Primary) {
            if let Some(p) = resp.interact_pointer_pos() {
                // dragged past the top or bottom (into the padding or beyond): the view scrolls through the
                // scrollback and the selection follows, faster the farther the pointer is, also while it stays
                let over = if p.y < rect.top() + PAD {
                    p.y - (rect.top() + PAD)
                } else if p.y > rect.bottom() - PAD {
                    p.y - (rect.bottom() - PAD)
                } else {
                    0.0
                };
                let mut offset = offset;
                if over != 0.0 {
                    if now - self.drag_scrolled >= DRAG_SCROLL_EVERY {
                        let n = 1 + (over.abs() / self.cell.y) as i32;
                        let mut t = self.term.lock();
                        t.scroll_display(Scroll::Delta(if over < 0.0 { n } else { -n }));
                        offset = t.grid().display_offset();
                        self.drag_scrolled = now;
                    }
                    ctx.request_repaint_after(std::time::Duration::from_secs_f64(DRAG_SCROLL_EVERY));
                }
                let (pt, side) = self.point_at(rect, p, offset);
                if let Some(sel) = self.term.lock().selection.as_mut() {
                    sel.update(pt, side);
                }
            }
        } else if resp.drag_stopped_by(egui::PointerButton::Primary) {
            self.copy_selection(&ctx, now);
        } else if resp.clicked() && ui.input(|i| i.modifiers.command) {
            // ⌘+click (Ctrl+click elsewhere) opens the link under the pointer
            if let Some(p) = resp.interact_pointer_pos() {
                let (pt, _) = self.point_at(rect, p, offset);
                let link = link_at(&self.term.lock(), pt); // not locked as the link is opened
                match link.map(|l| l.to) {
                    Some(To::Url(url)) => {
                        open_url(&url);
                        self.notice = Some((format!("Opening {}", right_trunc_chars(&url, 60)), now));
                    }
                    Some(To::Page(path)) => self.page_asked = Some(path),
                    None => {}
                }
            }
        } else if resp.clicked() {
            self.term.lock().selection = None;
            let (mode, mods) = (*self.term.lock().mode(), ui.input(|i| i.modifiers));
            if let (Some(p), 0, false) = (resp.interact_pointer_pos(), offset, mods.shift) {
                let (pt, _) = self.point_at(rect, p, 0);
                if let Some(bytes) = click_bytes(mode, pt.column.0 + 1, pt.line.0.max(0) as usize + 1, mods.alt) {
                    self.write(bytes);
                }
            }
        }
        // link under the pointer while the modifier is held: underline + hand cursor
        self.hover_link.clear();
        if ui.input(|i| i.modifiers.command) && let Some(p) = resp.hover_pos() {
            let (pt, _) = self.point_at(rect, p, offset);
            if let Some(link) = link_at(&self.term.lock(), pt) {
                self.hover_link = link.cells;
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
        }
        resp.context_menu(|ui| {
            // the selection here, else what the program copied of its own (Claude's full-screen view)
            let local = self.term.lock().selection_to_string().is_some_and(|s| !s.is_empty());
            if ui.add_enabled(local || self.program_copy.is_some(), egui::Button::new("Copy")).clicked() {
                if local {
                    self.copy_selection(&ctx, now);
                } else if let Some(t) = self.program_copy.clone() {
                    self.notice = Some((format!("Copied {} characters", t.chars().count()), now));
                    ctx.copy_text(t);
                }
                self.focus_next = true;
                ui.close();
            }
            if ui.button("Paste").clicked() {
                if let Some(t) = wl_paste() {
                    self.paste(&t);
                }
                self.focus_next = true;
                ui.close();
            }
        });

        if focused {
            self.handle_input(&ctx, rect);
        }
        if resp.hovered() {
            // wheel → scrollback (or arrow keys in full-screen apps)
            let turned: Vec<_> = ui.input(|i| i.events.iter().filter_map(|e| if let egui::Event::MouseWheel { unit, delta, .. } = e { Some((*unit, delta.y)) } else { None }).collect());
            let program = !turned.is_empty() && self.term.lock().mode().intersects(TermMode::MOUSE_MODE);
            let lines: f32 = turned.into_iter().map(|(unit, y)| match unit {
                egui::MouseWheelUnit::Line => notch_lines(y, cfg!(target_os = "macos"), program),
                egui::MouseWheelUnit::Page => y * self.size.1 as f32,
                egui::MouseWheelUnit::Point => y / self.cell.y, // a trackpad: with the finger
            }).sum();
            self.scroll_acc += lines;
            let n = self.scroll_acc.trunc() as i32;
            if n != 0 {
                self.scroll_acc -= n as f32;
                self.wheeled = clock();
                let mode = *self.term.lock().mode();
                let pos = ui.input(|i| i.pointer.hover_pos()).unwrap_or(rect.center());
                let (pt, _) = self.point_at(rect, pos, 0);
                if let Some(bytes) = wheel_bytes(mode, n, pt.column.0 + 1, pt.line.0.max(0) as usize + 1) {
                    self.write(bytes);
                } else {
                    self.term.lock().scroll_display(Scroll::Delta(n));
                }
            }
        }

        self.paint(ui, rect, font, bold, pal, focused, thicken);
        if let Some((msg, t)) = &self.notice {
            if now - t < 1.6 {
                let pos = rect.right_top() + vec2(-14.0, 10.0);
                let g = ui.painter().layout_no_wrap(msg.clone(), FontId::proportional(12.5), pal.fg);
                let r = egui::Rect::from_min_size(pos - vec2(g.size().x + 20.0, 0.0), g.size() + vec2(20.0, 10.0));
                ui.painter().rect_filled(r, 6.0, Color32::from_rgb(0x26, 0x26, 0x28));
                ui.painter().galley(r.min + vec2(10.0, 5.0), g, pal.fg);
                ctx.request_repaint_after(std::time::Duration::from_millis(200));
            } else {
                self.notice = None;
            }
        }
        resp
    }

    fn handle_input(&mut self, ctx: &egui::Context, rect: Rect) {
        let (events, mods) = ctx.input(|i| (i.events.clone(), i.modifiers));
        let mode = *self.term.lock().mode();
        let mut out: Vec<u8> = Vec::new();
        for e in events {
            match e {
                egui::Event::Text(t) => {
                    // Alt+key = ESC key. On macOS the ⌥ set as Alt (App::new) arrives here as the plain key ("b"),
                    // the other ⌥ as the character it types ("∫"), which goes out as is
                    if mods.alt && !mods.ctrl && (!cfg!(target_os = "macos") || t.is_ascii()) {
                        out.push(0x1b);
                    }
                    out.extend(t.as_bytes());
                }
                egui::Event::Ime(egui::ImeEvent::Commit(t)) => {
                    self.preedit.clear();
                    out.extend(t.as_bytes());
                }
                egui::Event::Ime(egui::ImeEvent::Preedit { text, .. }) => self.preedit = text,
                egui::Event::Ime(egui::ImeEvent::DeleteSurrounding { before_chars, .. }) => {
                    out.extend(std::iter::repeat_n(0x7f, before_chars));
                }
                egui::Event::Paste(t) => {
                    if mode.contains(TermMode::BRACKETED_PASTE) {
                        out.extend(format!("\x1b[200~{}\x1b[201~", t.replace('\x1b', "")).as_bytes());
                    } else {
                        out.extend(t.replace("\r\n", "\r").replace('\n', "\r").as_bytes());
                    }
                }
                egui::Event::Copy => {
                    let sel = self.term.lock().selection_to_string().filter(|s| !s.is_empty());
                    match sel {
                        Some(s) => {
                            ctx.copy_text(s);
                            self.term.lock().selection = None;
                        }
                        None if cfg!(target_os = "macos") => {}
                        None => out.push(0x03),
                    }
                }
                egui::Event::Cut if cfg!(target_os = "macos") => {
                    if let Some(s) = self.term.lock().selection_to_string().filter(|s| !s.is_empty()) {
                        ctx.copy_text(s);
                    }
                }
                egui::Event::Cut => out.push(0x18),
                egui::Event::MiddleClickPaste { text, .. } => {
                    if mode.contains(TermMode::BRACKETED_PASTE) {
                        out.extend(format!("\x1b[200~{}\x1b[201~", text.replace('\x1b', "")).as_bytes());
                    } else {
                        out.extend(text.replace('\n', "\r").as_bytes());
                    }
                }
                // only an image on the clipboard: Claude Code reads it itself on ^V
                egui::Event::PasteImage(_) => out.push(0x16),
                egui::Event::Key { key: egui::Key::C, pressed: true, modifiers, .. } if modifiers.ctrl && modifiers.shift => {
                    if let Some(s) = self.term.lock().selection_to_string().filter(|s| !s.is_empty()) {
                        ctx.copy_text(s);
                    }
                }
                egui::Event::Key { key: egui::Key::V, pressed: true, modifiers, .. } if modifiers.ctrl && modifiers.shift => {
                    if let Some(t) = wl_paste() {
                        if mode.contains(TermMode::BRACKETED_PASTE) {
                            out.extend(format!("\x1b[200~{}\x1b[201~", t.replace('\x1b', "")).as_bytes());
                        } else {
                            out.extend(t.replace('\n', "\r").as_bytes());
                        }
                    }
                }
                egui::Event::Key { key, pressed: true, modifiers, .. } => {
                    if let Some(b) = key_bytes(key, modifiers, mode) {
                        out.extend(b);
                    }
                }
                _ => {}
            }
        }
        if !out.is_empty() {
            self.program_copy = None;
            let mut t = self.term.lock();
            if t.grid().display_offset() != 0 {
                t.scroll_display(Scroll::Bottom);
            }
            drop(t);
            self.write(out);
        }
        // IME window follows the cursor
        let cur = self.term.lock().renderable_content().cursor.point;
        let off = self.term.lock().grid().display_offset() as i32;
        let pos = pos2(
            rect.left() + PAD + cur.column.0 as f32 * self.cell.x,
            rect.top() + PAD + (cur.line.0 + off) as f32 * self.cell.y,
        );
        let cursor_rect = Rect::from_min_size(pos, vec2(2.0, self.cell.y));
        ctx.output_mut(|o| {
            o.ime = Some(egui::output::IMEOutput {
                purpose: Default::default(),
                rect,
                cursor_rect,
                should_interrupt_composition: false,
            })
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn paint(&mut self, ui: &egui::Ui, rect: Rect, font: &FontId, bold: &FontId, pal: &Palette, focused: bool, thicken: bool) {
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, pal.bg);
        let ctx = ui.ctx();
        let ppp = ctx.pixels_per_point();
        let origin = (rect.min + vec2(PAD, PAD)).round_to_pixels(ppp);
        let cell = self.cell;

        // the cells, copied out under the lock (the PTY thread waits on it); laid out after it is released
        let mut grid = std::mem::take(&mut self.rows.grid);
        let (cursor, mode, offset) = {
            let term = self.term.lock();
            let lines = term.screen_lines();
            grid.resize_with(lines, Vec::new);
            grid.iter_mut().for_each(Vec::clear);
            let content = term.renderable_content();
            let offset = content.display_offset as i32;
            let colors = content.colors;
            let sel = content.selection;
            for item in content.display_iter {
                let p = item.point;
                let Some(row) = usize::try_from(p.line.0 + offset).ok().filter(|&r| r < lines) else { continue };
                let flags = item.cell.flags;
                if flags.contains(Flags::WIDE_CHAR_SPACER) {
                    continue;
                }
                let bold = flags.contains(Flags::BOLD);
                let mut fg = pal.resolve(item.cell.fg, colors, bold);
                let mut bg = pal.resolve(item.cell.bg, colors, false);
                if flags.contains(Flags::INVERSE) {
                    std::mem::swap(&mut fg, &mut bg);
                }
                if flags.contains(Flags::DIM) {
                    fg = pal.resolve_faint(item.cell.fg, colors).unwrap_or_else(|| fg.gamma_multiply(0.66));
                }
                if sel.is_some_and(|s| s.contains(p)) {
                    bg = pal.selection;
                }
                let underline = flags.intersects(Flags::ALL_UNDERLINES);
                let mut c = item.cell.c;
                if flags.contains(Flags::HIDDEN) || c == '\0' {
                    c = ' ';
                }
                if c == ' ' && bg == pal.bg && !underline {
                    continue;
                }
                let zw = if c == ' ' { None } else { item.cell.zerowidth().map(Into::into) };
                let wide = flags.contains(Flags::WIDE_CHAR);
                grid[row].push(CellLook { col: p.column.0 as u16, c, zw, fg, bg, bold, underline, wide });
            }
            (content.cursor, content.mode, offset)
        };
        // Claude's spinner line, the lowest on screen and not in the scrollback: its star drawn as a braille
        // spinner, turning on the app's own clock, while Claude animates it
        if offset == 0 && let Some(row) = grid.iter_mut().rev().find(|r| is_claude_spinner(r)) && let Some(frame) = self.spin.frame(row, clock()) {
            row[0].c = frame;
            ctx.request_repaint_after(std::time::Duration::from_millis(80));
        }

        // second pass half a device pixel right at half opacity: against Ghostty with font-thicken (same text,
        // 1x screen) the same ink and contrast per glyph; at full opacity it looked too heavy
        let thick = if thicken { 0.5 / ppp } else { 0.0 };
        let params = RowParams { cell, advance: self.advance, font: font.clone(), bold: bold.clone(), thick, bg: pal.bg, ppp };
        let pass = ctx.cumulative_pass_nr();
        let fill = ctx.fonts(|f| f.font_atlas_fill_ratio());
        let cache = &mut self.rows;
        // Galleys point into egui's glyph atlas, which egui empties when it gets full (the fill drops). It may
        // also have been emptied during passes that didn't draw this terminal (another tab on screen).
        if cache.params.as_ref() != Some(&params) || pass != cache.pass + 1 || fill < cache.fill {
            cache.rows.clear();
            cache.glide.forget();
            cache.params = Some(params.clone());
        }
        cache.keys.clear();
        for cells in &grid {
            if cells.is_empty() {
                cache.keys.push(0);
                continue;
            }
            let key = {
                use std::hash::{Hash as _, Hasher as _};
                let mut h = rustc_hash::FxHasher::default();
                cells.hash(&mut h);
                h.finish().max(1)
            };
            cache.keys.push(key);
            if !cache.rows.get(&key).is_some_and(|r| r.cells == *cells) {
                let shapes = row_shapes(&painter, cells, &params);
                cache.rows.insert(key, CachedRow { cells: cells.clone(), shapes, pass });
            }
        }
        let RowCache { rows, keys, glide, .. } = cache;
        glide.step(keys, clock() - self.wheeled < WHEEL_ANSWER, ctx.input(|i| i.stable_dt).min(0.05));
        if glide.sliding() {
            ctx.request_repaint();
        }
        // (whole pixels: text between two of them is blurred)
        let slid = |lines: f32| (lines * cell.y * ppp).round() / ppp;
        let part = glide.part();
        let edge = |row: usize| origin.y + row as f32 * cell.y;
        let sliding = painter.with_clip_rect(rect.intersect(Rect::from_x_y_ranges(rect.x_range(), edge(part.start)..=edge(part.end))));
        let still = keys.iter().enumerate().map(|(i, key)| (*key, i as f32, if part.contains(&i) { &sliding } else { &painter }, glide.offset(i)));
        for (key, line, painter, off) in still.chain(glide.leaving().map(|(key, line)| (key, line, &sliding, 0.0))) {
            let Some(row) = rows.get_mut(&key) else { continue };
            row.pass = pass;
            let at = vec2(origin.x, origin.y + slid(line + off));
            for s in &row.shapes {
                painter.add(moved(s, at));
            }
        }
        cache.rows.retain(|_, r| r.pass == pass);
        cache.pass = pass;
        cache.fill = ctx.fonts(|f| f.font_atlas_fill_ratio());
        cache.grid = grid;

        for p in &self.hover_link {
            let row = p.line.0 + offset;
            let x = origin.x + p.column.0 as f32 * cell.x;
            let y = origin.y + (row as f32 + cache.glide.offset(row as usize)) * cell.y + cell.y - 1.5;
            painter.hline(x..=x + cell.x, y, egui::Stroke::new(1.0, pal.ansi[12]));
        }

        // cursor (Claude Code mostly hides it and draws its own) and IME preedit
        let cur = cursor;
        let crow = cur.point.line.0 + offset;
        let cpos = origin + vec2(cur.point.column.0 as f32 * cell.x, (crow as f32 + cache.glide.offset(crow as usize)) * cell.y);
        if !self.preedit.is_empty() {
            let g = painter.text(cpos, egui::Align2::LEFT_TOP, &self.preedit, font.clone(), pal.fg);
            painter.hline(g.left()..=g.right(), g.bottom() - 1.0, egui::Stroke::new(1.0, pal.fg));
        } else if mode.contains(TermMode::SHOW_CURSOR) && cur.shape != CursorShape::Hidden {
            let r = Rect::from_min_size(cpos, cell);
            match (focused, cur.shape) {
                (true, CursorShape::Beam) => {
                    painter.rect_filled(Rect::from_min_size(cpos, vec2(2.0, cell.y)), 0.0, pal.cursor);
                }
                (true, CursorShape::Underline) => {
                    painter.hline(r.x_range(), r.bottom() - 1.0, egui::Stroke::new(2.0, pal.cursor));
                }
                (true, _) => {
                    painter.rect_filled(r, 0.0, pal.cursor.gamma_multiply(0.75));
                }
                (false, _) => {
                    painter.rect_stroke(r, 0.0, egui::Stroke::new(1.0, pal.cursor), egui::StrokeKind::Inside);
                }
            }
        }
        if offset > 0 {
            let t = format!("↑ {offset} lines · Shift+PgDn or type to jump to the bottom");
            painter.text(rect.right_top() + vec2(-12.0, 8.0), egui::Align2::RIGHT_TOP, t, FontId::proportional(12.0), pal.ansi[8]);
        }
    }

    fn copy_selection(&mut self, ctx: &egui::Context, now: f64) {
        let text = self.term.lock().selection_to_string().filter(|s| !s.trim().is_empty());
        if let Some(t) = text {
            let n = t.chars().count();
            ctx.copy_text(t.clone());
            ctx.output_mut(|o| o.commands.push(egui::OutputCommand::TextSelectionSettled(t)));
            self.notice = Some((format!("Copied {n} characters"), now));
        }
    }

    /// An IME composition is showing (its preedit text).
    pub fn composing(&self) -> bool {
        !self.preedit.is_empty()
    }

    /// The program has drawn something: a visible character on screen (escape sequences, spaces and the
    /// cursor alone don't count). Until then the app shows its loading line in place of an empty terminal.
    pub fn has_text(&self) -> bool {
        grid_has_text(&self.term.lock())
    }

    /// The visible screen as text, one line per row.
    pub fn screen_text(&self) -> String {
        let term = self.term.lock();
        let grid = term.grid();
        let mut out = String::new();
        for line in 0..grid.screen_lines() {
            let row = &grid[Line(line as i32)];
            for col in 0..grid.columns() {
                out.push(row[Column(col)].c);
            }
            out.push('\n');
        }
        out
    }

    /// Whether the shell has a direct child process named `name` (claude runs as one: `cl` is a fish function).
    pub fn has_child(&self, name: &str) -> bool {
        child_named(self.pid, name)
    }

    /// The program running in the shell now (its foreground job), by name; None: the shell waits at its prompt.
    pub fn job(&self) -> Option<String> {
        let pid = foreground(self.pid)?;
        #[cfg(target_os = "macos")]
        let name = cs::macos::arg0_name(pid as libc::pid_t).or_else(|| cs::macos::name(pid as libc::pid_t))?;
        #[cfg(not(target_os = "macos"))]
        let name = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?.trim().to_string();
        Some(name).filter(|n| !n.is_empty())
    }

    /// The .md file clicked since the last call.
    pub fn take_page(&mut self) -> Option<String> {
        self.page_asked.take()
    }

    /// The folder its shell is in now.
    pub fn cwd(&self) -> Option<String> {
        #[cfg(target_os = "macos")]
        let dir = cs::macos::cwd(self.pid as libc::pid_t)?;
        #[cfg(not(target_os = "macos"))]
        let dir = std::fs::read_link(format!("/proc/{}/cwd", self.pid)).ok()?;
        dir.is_dir().then(|| dir.to_string_lossy().into_owned())
    }

    pub fn alt_screen(&self) -> bool {
        self.term.lock().mode().contains(TermMode::ALT_SCREEN)
    }

    /// How far up the scrollback the screen is (0: at the bottom).
    #[cfg(test)]
    pub fn display_offset(&self) -> usize {
        self.term.lock().grid().display_offset()
    }

    pub fn scroll(&mut self, s: Scroll) {
        self.term.lock().scroll_display(s);
    }
}

/// Wheel steps (n > 0 = up) for an app that asked for mouse reports (SGR or X10), or arrow keys for a
/// full-screen app with alternate scroll; None = scroll our own scrollback.
/// A cached row shape at its place on screen. Not Shape::translate: on text that copies the galley and moves
/// every glyph in it, which cost more than laying the row out again.
fn moved(s: &egui::Shape, d: Vec2) -> egui::Shape {
    use egui::Shape;
    match s {
        Shape::Text(t) => Shape::Text(egui::epaint::TextShape { pos: t.pos + d, ..t.clone() }),
        Shape::Rect(r) => Shape::Rect(egui::epaint::RectShape { rect: r.rect.translate(d), ..r.clone() }),
        Shape::LineSegment { points, stroke } => Shape::LineSegment { points: points.map(|p| p + d), stroke: *stroke },
        other => {
            let mut s = other.clone();
            s.translate(d);
            s
        }
    }
}

/// `row_shapes`' text run being gathered: first cell's x, the column after its last cell, color, bold
type TextRun = Option<(f32, u16, Color32, bool)>;
/// `row_shapes`' `draw`: text, x, the width to center it in, bold, color
type DrawText<'a> = dyn FnMut(&str, f32, Option<f32>, bool, Color32) + 'a;

/// One row's shapes, relative to its top-left corner: background spans, underlines, then text.
/// Text goes in runs of one color and weight, the blanks between words included, every glyph advanced by
/// exactly one cell (letter spacing makes up the font's advance to the whole-pixel cell). A glyph whose
/// advance isn't the font's own (a fallback font: ⏺ ✻, icons, wide characters) is drawn alone, centered in
/// its cell(s), so it can't push the rest of the line off the grid.
fn row_shapes(painter: &egui::Painter, cells: &[CellLook], p: &RowParams) -> Vec<egui::Shape> {
    use egui::Shape;
    let cell = p.cell;
    let width = |c: &CellLook| if c.wide { 2.0 * cell.x } else { cell.x };
    let mut out = Vec::new();

    // backgrounds and underlines: one shape per span of one color
    let mut spans: Vec<(f32, f32, Color32)> = Vec::new();
    let span = |spans: &mut Vec<(f32, f32, Color32)>, x0: f32, x1: f32, c: Color32| match spans.last_mut() {
        Some(last) if last.2 == c && (last.1 - x0).abs() < 0.01 => last.1 = x1,
        _ => spans.push((x0, x1, c)),
    };
    for c in cells.iter().filter(|c| c.bg != p.bg) {
        let x = c.col as f32 * cell.x;
        span(&mut spans, x, x + width(c), c.bg);
    }
    out.extend(spans.drain(..).map(|(x0, x1, c)| Shape::rect_filled(Rect::from_min_max(pos2(x0, 0.0), pos2(x1, cell.y)), 0.0, c)));
    for c in cells.iter().filter(|c| c.underline) {
        let x = c.col as f32 * cell.x;
        span(&mut spans, x, x + width(c), c.fg);
    }
    out.extend(spans.drain(..).map(|(x0, x1, c)| Shape::hline(x0..=x1, cell.y - 1.5, egui::Stroke::new(1.0, c))));

    // `text` with its first glyph's left edge at x (or centered in `center_w`); with p.thick, a second time
    // that far right at half opacity (sub-pixel, as the galley's leading space: galley positions are rounded
    // to pixels) to widen stems, like Ghostty's font-thicken
    let mut draw = |text: &str, x: f32, center_w: Option<f32>, bold: bool, c: Color32| {
        let (font_id, adv) = if bold { (&p.bold, p.advance.1) } else { (&p.font, p.advance.0) };
        let job = |lead: f32, c: Color32| {
            let format = egui::TextFormat { font_id: font_id.clone(), color: c, extra_letter_spacing: cell.x - adv, ..Default::default() };
            let mut j = egui::text::LayoutJob::default();
            j.append(text, lead, format);
            painter.layout_job(j)
        };
        let g = job(0.0, c);
        let x = match center_w {
            Some(w) => x + (w - (g.size().x - (cell.x - adv))) / 2.0,
            None => x,
        };
        if p.thick > 0.0 {
            out.push(Shape::galley(pos2(x, 0.0), job(p.thick, c.gamma_multiply(0.5)), c));
        }
        out.push(Shape::galley(pos2(x, 0.0), g, c));
    };
    // the run being gathered: its text, first cell's x, the column after its last cell, color, bold
    let mut run = String::new();
    let mut at: TextRun = None;
    let flush = |run: &mut String, at: &mut TextRun, draw: &mut DrawText<'_>| {
        if let Some((x, _, c, b)) = at.take() {
            draw(run.as_str(), x, None, b, c);
        }
        run.clear();
    };
    for c in cells.iter().filter(|c| c.c != ' ') {
        let (font_id, adv) = if c.bold { (&p.bold, p.advance.1) } else { (&p.font, p.advance.0) };
        let fits = !c.wide && (c.c.is_ascii() || (painter.ctx().fonts_mut(|f| f.glyph_width(font_id, c.c)) - adv).abs() < 0.01);
        if fits {
            match &mut at {
                Some((_, next, fg, b)) if *fg == c.fg && *b == c.bold && c.col >= *next => {
                    run.extend(std::iter::repeat_n(' ', (c.col - *next) as usize));
                    *next = c.col + 1;
                }
                _ => {
                    flush(&mut run, &mut at, &mut draw);
                    at = Some((c.col as f32 * cell.x, c.col + 1, c.fg, c.bold));
                }
            }
            run.push(c.c);
            run.extend(c.zw.iter().flat_map(|z| z.iter()));
        } else {
            flush(&mut run, &mut at, &mut draw);
            let mut s = String::from(c.c);
            s.extend(c.zw.iter().flat_map(|z| z.iter()));
            draw(&s, c.col as f32 * cell.x, Some(width(c)), c.bold, c.fg);
        }
    }
    flush(&mut run, &mut at, &mut draw);
    out
}

fn grid_has_text(term: &Term<Listener>) -> bool {
    let grid = term.grid();
    (0..grid.screen_lines()).any(|l| {
        let row = &grid[Line(l as i32)];
        (0..grid.columns()).any(|c| !row[Column(c)].c.is_whitespace() && row[Column(c)].c != '\0')
    })
}

#[derive(Clone, PartialEq, Debug)]
pub enum To {
    /// for the system to open
    Url(String),
    /// a .md file, as written: the app draws it
    Page(String),
}

impl To {
    fn url(url: String) -> To {
        let path = url.get(..7).filter(|s| s.eq_ignore_ascii_case("file://")).and_then(|_| file_path(&url[7..]));
        path.filter(|p| crate::md::is_page(p)).map_or(To::Url(url), To::Page)
    }
}

/// The path in what follows `file://` (a host, then the path, its odd characters as %20).
fn file_path(rest: &str) -> Option<String> {
    let path = rest[rest.find('/')?..].split(['#', '?']).next()?.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    while i < path.len() {
        let hex = path.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok());
        match hex.filter(|_| path[i] == b'%') {
            Some(c) => (out.push(c), i += 3),
            None => (out.push(path[i]), i += 1),
        };
    }
    String::from_utf8(out).ok()
}

pub struct Link {
    pub to: To,
    /// grid points of its characters (line as in the grid: negative = scrollback)
    pub cells: Vec<Point>,
}

/// Schemes ⌘+click may open: web pages and local files, nothing that launches other apps.
fn openable(url: &str) -> bool {
    ["https://", "http://", "file://"].iter().any(|s| url.len() > s.len() && url[..s.len()].eq_ignore_ascii_case(s))
}

fn open_url(url: &str) {
    let opener = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    let mut cmd = std::process::Command::new(opener);
    cmd.arg(url);
    launch(cmd);
}

/// Starts an opener (xdg-open, open, a file manager) and lets it go: a thread waits for its end, so it doesn't
/// stay behind as a zombie until the app exits (14 xdg-open of opened links did). Its pid, for the test.
pub fn launch(mut cmd: std::process::Command) -> Option<u32> {
    use std::process::Stdio;
    let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().ok()?;
    let pid = child.id();
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Some(pid)
}

fn right_trunc_chars(s: &str, n: usize) -> String {
    if s.chars().count() <= n { s.to_string() } else { s.chars().take(n - 1).collect::<String>() + "…" }
}

/// The link at a grid point: the cell's OSC 8 hyperlink, else an http(s)/file URL or the path of a .md file written in
/// the text of its line (soft-wrapped rows joined, so one the terminal wrapped is found whole).
pub fn link_at(term: &Term<Listener>, pt: Point) -> Option<Link> {
    let grid = term.grid();
    let (top, bottom) = (-(grid.history_size() as i32), grid.screen_lines() as i32 - 1);
    let cols = grid.columns();
    if pt.line.0 < top || pt.line.0 > bottom || pt.column.0 >= cols {
        return None;
    }
    let wraps = |l: i32| grid[Line(l)][Column(cols - 1)].flags.contains(Flags::WRAPLINE);
    if let Some(h) = grid[pt.line][pt.column].hyperlink() {
        let uri = h.uri().to_string();
        if !openable(&uri) {
            return None;
        }
        // every cell around it carrying the same link
        let mut cells = vec![];
        let (mut l0, mut l1) = (pt.line.0, pt.line.0);
        while l0 > top && wraps(l0 - 1) {
            l0 -= 1;
        }
        while l1 < bottom && wraps(l1) {
            l1 += 1;
        }
        for l in l0..=l1 {
            for c in 0..cols {
                if grid[Line(l)][Column(c)].hyperlink().is_some_and(|x| x.uri() == uri) {
                    cells.push(Point::new(Line(l), Column(c)));
                }
            }
        }
        return Some(Link { to: To::url(uri), cells });
    }
    // the logical line around the point, one char per cell (wide-char spacers skipped)
    let (mut l0, mut l1) = (pt.line.0, pt.line.0);
    while l0 > top && wraps(l0 - 1) {
        l0 -= 1;
    }
    while l1 < bottom && wraps(l1) {
        l1 += 1;
    }
    let mut chars: Vec<char> = vec![];
    let mut at: Vec<Point> = vec![];
    let mut click = None;
    for l in l0..=l1 {
        for c in 0..cols {
            let cell = &grid[Line(l)][Column(c)];
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            if l == pt.line.0 && c == pt.column.0 {
                click = Some(chars.len());
            }
            chars.push(cell.c);
            at.push(Point::new(Line(l), Column(c)));
        }
    }
    let click = click?;
    let link = |(a, b): (usize, usize), to: fn(String) -> To| Link { to: to(chars[a..b].iter().collect()), cells: at[a..b].to_vec() };
    url_span(&chars, click).map(|s| link(s, To::url)).or_else(|| page_span(&chars, click).map(|s| link(s, To::Page)))
}

/// The path of a .md file in `chars` that covers index `i`, as a char range: "docs/guide.md" of `(docs/guide.md:17)`.
fn page_span(chars: &[char], i: usize) -> Option<(usize, usize)> {
    let stop = |c: char| c.is_whitespace() || c == '\0' || "<>\"'`|(){}[]*,;:=#…“”‘’".contains(c) || ('\u{2500}'..='\u{259f}').contains(&c);
    if stop(*chars.get(i)?) {
        return None;
    }
    let mut start = chars[..i].iter().rposition(|&c| stop(c)).map_or(0, |k| k + 1);
    let mut end = chars[i..].iter().position(|&c| stop(c)).map_or(chars.len(), |k| i + k);
    // Claude's @docs/guide.md; the end of a sentence
    start += chars[start..end].iter().take_while(|&&c| c == '@').count();
    end -= chars[start..end].iter().rev().take_while(|&&c| ".!?".contains(c)).count();
    let path: String = chars.get(start..end)?.iter().collect();
    let named = path.rsplit('/').next().is_some_and(|n| !n.starts_with('.'));
    ((start..end).contains(&i) && named && crate::md::is_page(&path)).then_some((start, end))
}

/// The http(s)/file URL in `chars` that covers index `i`, as a char range.
fn url_span(chars: &[char], i: usize) -> Option<(usize, usize)> {
    let stop = |c: char| c.is_whitespace() || c == '\0' || "<>\"'`|{}^\\".contains(c) || ('\u{2500}'..='\u{259f}').contains(&c);
    let mut start = i;
    while start > 0 && !stop(chars[start - 1]) {
        start -= 1;
    }
    let mut end = i;
    while end < chars.len() && !stop(chars[end]) {
        end += 1;
    }
    if start >= end {
        return None;
    }
    // the scheme may sit after other text in the same word, e.g. (https://…) or url=https://…
    let word: String = chars[start..end].iter().collect::<String>().to_ascii_lowercase();
    let off = ["https://", "http://", "file://"].iter().filter_map(|s| word.find(s)).min()?;
    let start = start + word[..off].chars().count();
    if i < start {
        return None;
    }
    // trailing punctuation belongs to the sentence; a closing paren only when it has no partner in the URL
    while end > start {
        let c = chars[end - 1];
        let count = |x: char| chars[start..end].iter().filter(|&&y| y == x).count();
        if ".,;:!?".contains(c) || (c == ')' && count(')') > count('(')) || (c == ']' && count(']') > count('[')) {
            end -= 1;
        } else {
            break;
        }
    }
    (i < end && end - start > 8).then_some((start, end))
}

/// A left click (press and release) at 1-based `col`, `row` as the program asked to get mouse reports; None if
/// it didn't.
fn click_bytes(mode: TermMode, col: usize, row: usize, alt: bool) -> Option<Vec<u8>> {
    let press = left_button_bytes(mode, Button::Press, col, row, alt)?;
    Some([press, left_button_bytes(mode, Button::Release, col, row, alt)?].concat())
}

/// Whether the left button goes to the program instead of selecting here: it is on the alternate screen and
/// asked for drag reports, as Claude's full-screen view does (it selects, scrolls the conversation while the
/// drag is at the top or bottom, and copies on release by itself). A program that only asked for clicks, or
/// one on the normal screen (Claude's inline view, a shell), gets the local selection.
fn drags_to_program(mode: TermMode) -> bool {
    mode.contains(TermMode::ALT_SCREEN) && mode.intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Button {
    Press,
    Drag,
    Release,
}

/// The left button pressed, moved while held, or released at 1-based `col`, `row`, as the program asked to get
/// mouse reports (SGR, or the old encoding where a release is button 3); None if it didn't ask.
fn left_button_bytes(mode: TermMode, ev: Button, col: usize, row: usize, alt: bool) -> Option<Vec<u8>> {
    if !mode.intersects(TermMode::MOUSE_MODE) {
        return None;
    }
    let mut btn = if alt { 8u8 } else { 0 };
    if ev == Button::Drag {
        btn |= 32;
    }
    if mode.contains(TermMode::SGR_MOUSE) {
        let end = if ev == Button::Release { 'm' } else { 'M' };
        return Some(format!("\x1b[<{btn};{col};{row}{end}").into_bytes());
    }
    if ev == Button::Release {
        btn |= 3;
    }
    Some(vec![0x1b, b'[', b'M', 32 + btn, (32 + col.min(223)) as u8, (32 + row.min(223)) as u8])
}

/// The lines a mouse's wheel moves the text by.
/// `speeds_up`: the system makes more of a notch the faster they come (macOS: up to 7 or so), rather than count them;
/// that is added to the three, not multiplied by them. `program`: one that takes the wheel gets three steps a notch, no
/// more: Claude goes faster by itself the faster they come, and both together turned whole pages.
fn notch_lines(delta: f32, speeds_up: bool, program: bool) -> f32 {
    match speeds_up && delta.abs() > 1.0 {
        true if program => 3.0 * delta.signum(),
        true => delta + 2.0 * delta.signum(),
        false => delta * 3.0,
    }
}

fn wheel_bytes(mode: TermMode, n: i32, col: usize, row: usize) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    if mode.intersects(TermMode::MOUSE_MODE) {
        let btn = if n > 0 { 64u8 } else { 65 };
        for _ in 0..n.unsigned_abs() {
            if mode.contains(TermMode::SGR_MOUSE) {
                out.extend(format!("\x1b[<{btn};{col};{row}M").into_bytes());
            } else {
                out.extend([0x1b, b'[', b'M', 32 + btn, (32 + col.min(223)) as u8, (32 + row.min(223)) as u8]);
            }
        }
        return Some(out);
    }
    if mode.contains(TermMode::ALT_SCREEN) && mode.contains(TermMode::ALTERNATE_SCROLL) {
        let key = match (n > 0, mode.contains(TermMode::APP_CURSOR)) {
            (true, true) => "\x1bOA",
            (true, false) => "\x1b[A",
            (false, true) => "\x1bOB",
            (false, false) => "\x1b[B",
        };
        return Some(key.repeat(n.unsigned_abs() as usize).into_bytes());
    }
    None
}

#[cfg(target_os = "macos")]
fn wl_paste() -> Option<String> {
    let s = arboard::Clipboard::new().ok()?.get_text().ok()?;
    (!s.is_empty()).then_some(s)
}

#[cfg(not(target_os = "macos"))]
fn wl_paste() -> Option<String> {
    use std::io::Read;
    use wl_clipboard_rs::paste::{ClipboardType, MimeType, Seat, get_contents};
    let (mut pipe, _) = get_contents(ClipboardType::Regular, Seat::Unspecified, MimeType::Text).ok()?;
    let mut s = String::new();
    pipe.read_to_string(&mut s).ok()?;
    (!s.is_empty()).then_some(s)
}

/// Bytes for a key press (xterm conventions). Shift+Enter sends ESC CR, which Claude Code reads as a newline.
fn key_bytes(key: egui::Key, m: egui::Modifiers, mode: TermMode) -> Option<Vec<u8>> {
    use egui::Key::*;
    let app = mode.contains(TermMode::APP_CURSOR);
    let modnum = 1 + (m.shift as u8) + 2 * (m.alt as u8) + 4 * (m.ctrl as u8);
    let csi = |c: char| -> Vec<u8> {
        if modnum > 1 {
            format!("\x1b[1;{modnum}{c}").into_bytes()
        } else if app {
            format!("\x1bO{c}").into_bytes()
        } else {
            format!("\x1b[{c}").into_bytes()
        }
    };
    let tilde = |n: u8| -> Vec<u8> {
        if modnum > 1 { format!("\x1b[{n};{modnum}~").into_bytes() } else { format!("\x1b[{n}~").into_bytes() }
    };
    if cfg!(target_os = "macos") && m.mac_cmd && !m.ctrl {
        // Cmd is not a terminal modifier: line-editing keys of mac terminals, nothing for the rest
        return match key {
            ArrowLeft => Some(vec![0x01]),  // ^A line start
            ArrowRight => Some(vec![0x05]), // ^E line end
            Backspace => Some(vec![0x15]),  // ^U delete to line start
            Enter if m.shift => Some(b"\x1b\r".to_vec()),
            _ => None,
        };
    }
    let b = match key {
        Enter if m.shift || m.alt => b"\x1b\r".to_vec(),
        Enter => b"\r".to_vec(),
        Backspace if m.ctrl => vec![0x17],
        Backspace if m.alt => b"\x1b\x7f".to_vec(),
        Backspace => vec![0x7f],
        Tab if m.shift => b"\x1b[Z".to_vec(),
        Tab => b"\t".to_vec(),
        Escape => vec![0x1b],
        ArrowUp => csi('A'),
        ArrowDown => csi('B'),
        ArrowRight => csi('C'),
        ArrowLeft => csi('D'),
        Home => csi('H'),
        End => csi('F'),
        PageUp => tilde(5),
        PageDown => tilde(6),
        Insert => tilde(2),
        Delete => tilde(3),
        F1 => b"\x1bOP".to_vec(),
        F2 => b"\x1bOQ".to_vec(),
        F3 => b"\x1bOR".to_vec(),
        F4 => b"\x1bOS".to_vec(),
        F5 => tilde(15),
        F6 => tilde(17),
        F7 => tilde(18),
        F8 => tilde(19),
        F9 => tilde(20),
        F10 => tilde(21),
        F11 => tilde(23),
        F12 => tilde(24),
        _ if m.ctrl && !m.shift => {
            // Ctrl+letter / symbol → control byte (egui sends no Text event for these)
            let name = key.name();
            let c = name.chars().next()?;
            if name.len() == 1 && c.is_ascii_alphabetic() {
                let mut v = vec![(c.to_ascii_lowercase() as u8) & 0x1f];
                if m.alt {
                    v.insert(0, 0x1b);
                }
                v
            } else {
                match key {
                    OpenBracket => vec![0x1b],
                    Backslash => vec![0x1c],
                    CloseBracket => vec![0x1d],
                    Space => vec![0x00],
                    Slash | Minus => vec![0x1f],
                    _ => return None,
                }
            }
        }
        _ => return None,
    };
    Some(b)
}

#[cfg(test)]
mod link_tests {
    use super::url_span;

    fn url(text: &str, at: &str) -> Option<String> {
        let chars: Vec<char> = text.chars().collect();
        let i = text[..text.find(at).unwrap()].chars().count();
        url_span(&chars, i).map(|(a, b)| chars[a..b].iter().collect())
    }

    #[test]
    fn links_on_a_real_grid() {
        use super::{Listener, Size, To, link_at};
        use alacritty_terminal::index::{Column, Line, Point};
        use alacritty_terminal::term::{Config, Term};
        use alacritty_terminal::vte::ansi::Processor;
        use std::sync::atomic::AtomicBool;
        use std::sync::{Arc, mpsc::channel};
        let (tx, _rx) = channel();
        let (wake, _wrx) = channel();
        let listener = Listener { tx, wake, shown: Arc::new(AtomicBool::new(false)) };
        let mut term = Term::new(Config::default(), &Size { cols: 20, lines: 6 }, listener);
        let mut vt: Processor = Processor::new();
        // a URL the terminal soft-wraps over two rows, then an OSC 8 hyperlink on plain text
        vt.advance(&mut term, b"see https://example.com/path/x ok\r\n\x1b]8;;https://a.dev/doc\x1b\\the docs\x1b]8;;\x1b\\ here");
        let at = |l: i32, c: usize| link_at(&term, Point::new(Line(l), Column(c))).map(|k| (k.to, k.cells.len()));
        let web = |u: &str, n: usize| Some((To::Url(u.into()), n));
        assert_eq!(at(1, 3), web("https://example.com/path/x", 26));
        assert_eq!(at(0, 6), web("https://example.com/path/x", 26));
        assert_eq!(at(0, 1), None);
        assert_eq!(at(2, 2), web("https://a.dev/doc", 8));
        assert_eq!(at(2, 12), None);
        // a .md file: its path wrapped, and as Claude Code links the files it names
        vt.advance(&mut term, b"\r\nread docs/long/guide.md:7\r\n\x1b]8;;file:///r/My%20notes.md\x1b\\notes\x1b]8;;\x1b\\ \x1b]8;;file:///r/a.png\x1b\\pic\x1b]8;;\x1b\\");
        let at = |l: i32, c: usize| link_at(&term, Point::new(Line(l), Column(c))).map(|k| (k.to, k.cells.len()));
        assert_eq!(at(4, 1), Some((To::Page("docs/long/guide.md".into()), 18)));
        assert_eq!(at(3, 6), Some((To::Page("docs/long/guide.md".into()), 18)));
        assert_eq!((at(3, 1), at(4, 4)), (None, None));
        assert_eq!(at(5, 2), Some((To::Page("/r/My notes.md".into()), 5)));
        assert_eq!(at(5, 7), web("file:///r/a.png", 3));
    }

    #[test]
    fn md_files_in_terminal_text() {
        let page = |text: &str, at: &str| {
            let chars: Vec<char> = text.chars().collect();
            super::page_span(&chars, text[..text.find(at).unwrap()].chars().count()).map(|(a, b)| chars[a..b].iter().collect::<String>())
        };
        for (text, path) in [
            ("xem `docs/guide.md`.", "docs/guide.md"),
            ("sửa xong README.md.", "README.md"),
            ("⏺ Update(~/x/CLAUDE.md)", "~/x/CLAUDE.md"),
            ("(/r/a b/../c.MD:17:3)", "b/../c.MD"),
            ("[guide](docs/guide.md#wheel)", "docs/guide.md"),
            ("@docs/ghi-chú.md, …", "docs/ghi-chú.md"),
            ("│ **notes.md** │", "notes.md"),
            (" src/app.rs, plan.markdown", "plan.markdown"),
        ] {
            assert_eq!(page(text, path).as_deref(), Some(path), "{text}");
            assert_eq!(page(text, path.rsplit('.').next().unwrap()).as_deref(), Some(path), "{text}: at its end");
        }
        for (text, at) in [("*.md", "md"), (".md", "md"), ("docs/.md", "md"), ("a.md ", " "), ("src/md.rs", "md"), ("cmd", "md"), ("x.md:17", "17"), ("x.mdown", "x")] {
            assert_eq!(page(text, at), None, "{text}");
        }
    }

    #[test]
    fn text_on_screen() {
        use super::{Listener, Size, grid_has_text};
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

    #[test]
    fn urls_in_terminal_text() {
        assert_eq!(url("xem https://example.com/a?b=1. rồi", "example").as_deref(), Some("https://example.com/a?b=1"));
        assert_eq!(url("(https://x.dev/foo(bar)) ok", "x.dev").as_deref(), Some("https://x.dev/foo(bar)"));
        assert_eq!(url("url=https://a.dev/c,", "a.dev").as_deref(), Some("https://a.dev/c"));
        assert_eq!(url("url=https://a.dev/c", "url"), None);
        assert_eq!(url("│ https://a.dev/c │", "a.dev").as_deref(), Some("https://a.dev/c"));
        assert_eq!(url("mở file:///Users/x/a.png đi", "Users").as_deref(), Some("file:///Users/x/a.png"));
        assert_eq!(url("<https://a.dev/x>", "a.dev").as_deref(), Some("https://a.dev/x"));
        assert_eq!(url("không có link ở đây", "link"), None);
        assert_eq!(url("ftp://a.dev/x", "a.dev"), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Key, Modifiers};

    fn k(key: Key, m: Modifiers) -> Vec<u8> {
        key_bytes(key, m, TermMode::empty()).unwrap_or_default()
    }

    #[test]
    fn keys_claude_code_needs() {
        assert_eq!(k(Key::Enter, Modifiers::NONE), b"\r");
        assert_eq!(k(Key::Enter, Modifiers::SHIFT), b"\x1b\r"); // newline in Claude's prompt
        assert_eq!(k(Key::Tab, Modifiers::SHIFT), b"\x1b[Z"); // mode switch
        assert_eq!(k(Key::Escape, Modifiers::NONE), b"\x1b");
        assert_eq!(k(Key::R, Modifiers::CTRL), vec![0x12]);
        assert_eq!(k(Key::Backspace, Modifiers::NONE), vec![0x7f]);
        assert_eq!(k(Key::ArrowUp, Modifiers::NONE), b"\x1b[A");
        assert_eq!(k(Key::ArrowUp, Modifiers::CTRL), b"\x1b[1;5A");
        assert_eq!(key_bytes(Key::ArrowUp, Modifiers::NONE, TermMode::APP_CURSOR).unwrap(), b"\x1bOA");
        assert_eq!(k(Key::PageDown, Modifiers::NONE), b"\x1b[6~");
        assert!(key_bytes(Key::A, Modifiers::NONE, TermMode::empty()).is_none()); // comes as Text
    }

    #[test]
    fn wheel_goes_to_claude_not_prompt_history() {
        // Claude's fullscreen UI: ?1049h + ?1000h + ?1006h → SGR wheel events at the pointer cell
        let claude = TermMode::ALT_SCREEN | TermMode::MOUSE_REPORT_CLICK | TermMode::SGR_MOUSE | TermMode::ALTERNATE_SCROLL;
        assert_eq!(wheel_bytes(claude, 2, 10, 5).unwrap(), b"\x1b[<64;10;5M\x1b[<64;10;5M");
        assert_eq!(wheel_bytes(claude, -1, 1, 1).unwrap(), b"\x1b[<65;1;1M");
        // less/vim style: alternate screen, no mouse → arrows
        assert_eq!(wheel_bytes(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL, 1, 1, 1).unwrap(), b"\x1b[A");
        // plain shell → our scrollback
        assert!(wheel_bytes(TermMode::empty(), 3, 1, 1).is_none());
        // a click goes to the program only when it asked for mouse reports
        assert_eq!(click_bytes(claude, 12, 40, false).unwrap(), b"\x1b[<0;12;40M\x1b[<0;12;40m");
        assert_eq!(click_bytes(claude, 1, 1, true).unwrap(), b"\x1b[<8;1;1M\x1b[<8;1;1m");
        assert_eq!(click_bytes(TermMode::MOUSE_REPORT_CLICK, 1, 2, false).unwrap(), b"\x1b[M !\"\x1b[M#!\"");
        assert!(click_bytes(TermMode::ALT_SCREEN | TermMode::SGR_MOUSE, 1, 1, false).is_none());
    }

    #[test]
    fn left_button_goes_to_a_full_screen_program_that_asked_for_drags() {
        // Claude's full-screen view (mouse "full": ?1000 ?1002 ?1003 ?1006 on the alternate screen)
        let full = TermMode::ALT_SCREEN | TermMode::MOUSE_REPORT_CLICK | TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION | TermMode::SGR_MOUSE;
        assert!(drags_to_program(full));
        // CLAUDE_CODE_DISABLE_MOUSE_CLICKS ("scroll": ?1000 ?1006), Claude's inline view, a shell: selected here
        assert!(!drags_to_program(TermMode::ALT_SCREEN | TermMode::MOUSE_REPORT_CLICK | TermMode::SGR_MOUSE));
        assert!(!drags_to_program(TermMode::MOUSE_DRAG | TermMode::SGR_MOUSE));
        assert!(!drags_to_program(TermMode::empty()));
        assert_eq!(left_button_bytes(full, Button::Press, 12, 40, false).unwrap(), b"\x1b[<0;12;40M");
        assert_eq!(left_button_bytes(full, Button::Drag, 13, 1, false).unwrap(), b"\x1b[<32;13;1M");
        assert_eq!(left_button_bytes(full, Button::Release, 13, 1, false).unwrap(), b"\x1b[<0;13;1m");
        assert_eq!(left_button_bytes(full, Button::Drag, 1, 2, true).unwrap(), b"\x1b[<40;1;2M");
        // the old encoding: drag = 32 + button, release = button 3
        let old = TermMode::ALT_SCREEN | TermMode::MOUSE_DRAG;
        assert_eq!(left_button_bytes(old, Button::Drag, 1, 2, false).unwrap(), b"\x1b[M@!\"");
        assert_eq!(left_button_bytes(old, Button::Release, 1, 2, false).unwrap(), b"\x1b[M#!\"");
        assert!(left_button_bytes(TermMode::ALT_SCREEN, Button::Press, 1, 1, false).is_none());
    }

    #[test]
    fn palette_cube_and_grays() {
        let p = Palette::default();
        assert_eq!(p.indexed(16), Color32::from_rgb(0, 0, 0));
        assert_eq!(p.indexed(231), Color32::from_rgb(255, 255, 255));
        assert_eq!(p.indexed(232), Color32::from_rgb(8, 8, 8));
    }
}

#[cfg(test)]
mod konsole_tests {
    use super::*;

    #[test]
    fn parent_claude_markers_are_recognized() {
        for k in ["CLAUDECODE", "CLAUDE_CODE_SESSION_ID", "CLAUDE_CODE_CHILD_SESSION", "CLAUDE_CODE_MESSAGING_TOKEN", "CLAUDE_PID", "CLAUDE_EFFORT", "CLAUDE_SESSIONS_TAB"] {
            assert!(cs::is_parent_claude_var(k), "{k}");
        }
        for k in ["PATH", "ANTHROPIC_MODEL", "CLAUDE_CONFIG_DIR"] {
            assert!(!cs::is_parent_claude_var(k), "{k}");
        }
    }

    #[test]
    fn ini_and_font_parsing() {
        let scheme = "[Background]\nColor=40,40,40\n\n[Color4]\nColor=65,199,124\n";
        assert_eq!(ini_get(scheme, "Color4", "Color").and_then(parse_rgb), Some(Color32::from_rgb(65, 199, 124)));
        assert_eq!(ini_get(scheme, "Background", "Color"), Some("40,40,40"));
        assert_eq!(ini_get(scheme, "Color1", "Color"), None);
    }

    /// Prints what the app reads from this machine's Konsole profile:
    /// `cargo test --release konsole_look_on_this_machine -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn konsole_look_on_this_machine() {
        let k = KonsoleLook::load().expect("a Konsole profile");
        let hex = |c: Color32| format!("#{:02x}{:02x}{:02x}", c.r(), c.g(), c.b());
        println!("fg {} bg {} fg_faint {}", hex(k.palette.fg), hex(k.palette.bg), hex(k.palette.fg_faint));
        println!("ansi {:?}", k.palette.ansi.iter().map(|c| hex(*c)).collect::<Vec<_>>());
        println!("font {:?} {:?}px", k.font, k.font_px);
    }
}

#[cfg(test)]
mod process_tests {
    /// A shell that ignores the hang-up is waited for by the PTY's drop, never by whoever closes the terminal.
    #[test]
    fn closing_a_terminal_never_waits_for_its_shell() {
        let ctx = eframe::egui::Context::default();
        let script = "trap '' HUP; echo ready; sleep 3".to_string();
        let term = super::Terminal::spawn(&ctx, "/bin/sh", &["-c".into(), script], "/", Default::default()).unwrap();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !term.screen_text().contains("ready") {
            assert!(std::time::Instant::now() < end, "sh didn't start");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        // its reader has ended already: then nobody but the terminal holds the PTY
        let _ = term.sender.send(super::Msg::Shutdown);
        std::thread::sleep(std::time::Duration::from_millis(200));
        let start = std::time::Instant::now();
        drop(term);
        assert!(start.elapsed() < std::time::Duration::from_millis(500), "the app stood still for {:?}", start.elapsed());
    }

    #[test]
    fn finds_a_child_by_name() {
        let me = std::process::id();
        // sleep under a name of its own: other tests of this process start a `sleep` too (act_kill, stops_only_live_processes)
        let dir = std::env::temp_dir().join(format!("csa-child-{me}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let nap = dir.join("csa-nap");
        let sleep = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).map(|d| d.join("sleep")).find(|p| p.is_file()).expect("no sleep on PATH");
        std::os::unix::fs::symlink(&sleep, &nap).unwrap();
        let wait_for = |want: bool| (0..50).any(|_| super::child_named(me, "csa-nap") == want || { std::thread::sleep(std::time::Duration::from_millis(20)); false });
        let mut cmd = std::process::Command::new(&nap);
        // busybox and other multi-call builds pick the tool by argv[0]. Linux's comm comes from the file name;
        // macOS's child_named also matches argv[0], so there it stays the link's path
        #[cfg(target_os = "linux")]
        std::os::unix::process::CommandExt::arg0(&mut cmd, "sleep");
        let mut c = cmd.arg("2").spawn().unwrap();
        assert!(wait_for(true), "csa-nap not seen"); // right after fork it still carries this thread's name
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(c.try_wait().unwrap().is_none(), "csa-nap exited: its sleep didn't run"); // a dead child is still listed until reaped
        assert!(!super::child_named(me, "claude"));
        let _ = c.kill();
        let _ = c.wait();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(wait_for(false), "csa-nap still seen");
    }
}

#[cfg(test)]
mod own_color_tests {
    use super::*;

    #[test]
    fn own_colors_over_the_look() {
        let mut pal = Palette::default();
        assert_eq!(own_look(&mut pal, "foreground = \"A9B7C6FF\"\nbackground = \"#080808\"\n"), Ok(None));
        assert_eq!(pal.fg, Color32::from_rgb(0xa9, 0xb7, 0xc6));
        assert_eq!(pal.bg, Color32::from_rgb(0x08, 0x08, 0x08));
        assert_eq!(pal.fg_faint, mix(pal.fg, pal.bg, 0.5));
        assert_eq!(pal.faint[1], mix(pal.ansi[1], pal.bg, 0.5));
        // a bad value, key or file is an error and changes nothing
        let before = (pal.fg, pal.bg);
        assert!(own_look(&mut pal, "foreground = \"blue\"").is_err());
        assert!(own_look(&mut pal, "foreground = \"#CDD0D5\"\nbackground = \"#08080\"").is_err());
        assert!(own_look(&mut pal, "backgrond = \"#080808\"").is_err());
        assert!(own_look(&mut pal, "foreground = ").is_err());
        assert!(own_look(&mut pal, "foreground = \"#CDD0D5\"\nfont-size = 0").is_err(), "a size that can't be read");
        assert!(own_look(&mut pal, "font-size = \"18\"").is_err());
        assert_eq!((pal.fg, pal.bg), before);
    }

    /// font-size: points as in Ghostty, whole or not
    #[test]
    fn own_font_size() {
        let mut pal = Palette::default();
        assert_eq!(own_look(&mut pal, "font-size = 18\n"), Ok(Some(18.0)));
        assert_eq!(own_look(&mut pal, "font-size = 15.5\nforeground = \"#CFD7E0\""), Ok(Some(15.5)));
        assert_eq!(pal.fg, Color32::from_rgb(0xcf, 0xd7, 0xe0));
        for bad in ["font-size = 4", "font-size = 100", "font-size = -18", "font-size = nan", "fontsize = 18"] {
            assert!(own_look(&mut pal, bad).is_err(), "{bad}");
        }
    }
}

#[cfg(test)]
mod option_tests {
    use super::option_as_alt_in;

    #[test]
    fn ghostty_option_as_alt() {
        assert_eq!(option_as_alt_in("font-size = 16\nmacos-option-as-alt = left\n").as_deref(), Some("left"));
        assert_eq!(option_as_alt_in("macos-option-as-alt=true\nmacos-option-as-alt = \"Right\"").as_deref(), Some("right"));
        assert_eq!(option_as_alt_in("# macos-option-as-alt = true\nfont-thicken = true"), None);
    }
}

/// Drawing the terminal, without a window. The cost per frame: `cargo test --release paint_bench --
/// --ignored --nocapture`. A Claude-like screen (colors, Vietnamese, ⏺ ⎿, box-drawing rules, a highlighted
/// prompt row) in the user's terminal look; then frames with nothing changed, a spinner line, a stream.
#[cfg(test)]
mod paint_tests {
    use super::*;
    use alacritty_terminal::vte::ansi::Processor;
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
}

#[cfg(test)]
mod launch_tests {
    #[test]
    fn a_launched_opener_is_reaped_when_it_ends() {
        let pid = super::launch(std::process::Command::new("true")).expect("spawn true");
        let gone = (0..200).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(10));
            !std::path::Path::new(&format!("/proc/{pid}")).exists()
        });
        // a zombie keeps its /proc entry until its parent waits for it
        assert!(gone, "pid {pid} still in /proc: not waited for");
    }
}
