//! Terminal widget: alacritty_terminal (the emulator Zed's terminal uses) drawn with egui.
//! Grid, colors, bold/underline, wide chars, selection + copy, scrollback, bracketed paste,
//! IME (fcitx5: commit, preedit, delete-surrounding) and the keys Claude Code needs.

#[cfg(test)]
mod claude_click_tests;
mod input;
mod keys;
mod links;
mod look;
mod paint;
#[cfg(test)]
mod paint_tests;
mod process;
mod snapshot;
#[cfg(test)]
mod tests;

use crate::term::paint::{RowCache, Spin};
use crate::term::process::{child_named, foreground};
use crate::term::snapshot::ansi_snapshot;
use alacritty_terminal::event::{Event as TermEvent, EventListener, Notify, WindowSize};
use alacritty_terminal::event_loop::{EventLoop, EventLoopSender, Msg, Notifier};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::tty::{self, Options, Shell};
use alacritty_terminal::vte::ansi::Rgb;
use eframe::egui::{self, Vec2, vec2};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
pub use crate::term::look::{KonsoleLook, Palette, own_look, own_look_path};
#[cfg(target_os = "macos")]
pub use crate::term::look::ghostty_option_as_alt;
pub use crate::term::process::launch;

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

pub(super) struct Size {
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

/// Seconds since the app started, on a clock that goes on across windows (egui's input time starts again with
/// each window, see `Terminal::rebind`).
pub fn clock() -> f64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_secs_f64()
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

pub(super) fn grid_has_text(term: &Term<Listener>) -> bool {
    let grid = term.grid();
    (0..grid.screen_lines()).any(|l| {
        let row = &grid[Line(l as i32)];
        (0..grid.columns()).any(|c| !row[Column(c)].c.is_whitespace() && row[Column(c)].c != '\0')
    })
}
