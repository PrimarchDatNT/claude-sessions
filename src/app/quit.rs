//! Quitting (asked first while something runs), restarting on a new build, and the app without its window.
use crate::app::App;
use crate::app::saved::Kept;
use crate::theme;
use eframe::egui;

/// macOS: ⌘Q, the Dock's Quit and logout end the app through NSApplication's terminate:, past the window's close
/// request. An applicationShouldTerminate: added to winit's app delegate cancels it while Claude works in a tab
/// and has the app ask instead (App::logic shows the dialog); once the user says quit, it lets it through.
#[cfg(target_os = "macos")]
pub(super) mod quit_guard {
    use std::ffi::{c_char, c_void};
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    /// tabs where Claude is working, from App::logic
    pub static RUNNING: AtomicUsize = AtomicUsize::new(0);
    /// the user confirmed quitting
    pub static ALLOW: AtomicBool = AtomicBool::new(false);
    /// a quit was cancelled: App::logic shows the dialog
    pub static ASKED: AtomicBool = AtomicBool::new(false);
    static CTX: OnceLock<eframe::egui::Context> = OnceLock::new();

    #[link(name = "objc")]
    unsafe extern "C" {
        fn objc_getClass(name: *const c_char) -> *mut c_void;
        fn sel_registerName(name: *const c_char) -> *mut c_void;
        fn class_addMethod(cls: *mut c_void, sel: *mut c_void, imp: *const c_void, types: *const c_char) -> bool;
    }

    /// -applicationShouldTerminate: → NSTerminateCancel (0) or NSTerminateNow (1)
    extern "C" fn should_terminate(_this: *mut c_void, _cmd: *mut c_void, _app: *mut c_void) -> usize {
        if ALLOW.load(Ordering::Relaxed) || RUNNING.load(Ordering::Relaxed) == 0 {
            return 1;
        }
        ASKED.store(true, Ordering::Relaxed);
        if let Some(ctx) = CTX.get() {
            ctx.request_repaint();
        }
        0
    }

    pub fn install(ctx: &eframe::egui::Context) {
        let _ = CTX.set(ctx.clone());
        // winit's delegate class exists once the event loop does (before the app is created); it has no
        // applicationShouldTerminate: of its own, so adding one doesn't replace anything
        unsafe {
            let cls = objc_getClass(c"WinitApplicationDelegate".as_ptr());
            if !cls.is_null() {
                let imp = should_terminate as extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> usize;
                class_addMethod(cls, sel_registerName(c"applicationShouldTerminate:".as_ptr()), imp as *const c_void, c"Q@:@".as_ptr());
            }
        }
    }
}

impl App {
    /// Restart into the new build, the sessions kept: each tab's screen and state are saved for the new app,
    /// the window closes, and main() asks the keeper to keep the sessions and runs the new binary.
    pub(super) fn restart(&mut self, ctx: &egui::Context) {
        if let Some(busy) = self.m.git_writes() {
            return self.v.toast(format!("Git is still at work: {busy} Restart when it's done"), ctx);
        }
        for t in &mut self.m.tabs {
            let Some(sid) = t.sid else { continue };
            // nothing read after the snapshot may be lost: the new app reads on from where this one stopped
            t.term.stop_reading();
            let (cols, lines, screen) = t.term.snapshot();
            let kept = Kept {
                cwd: t.cwd.clone(),
                session: t.session.clone(),
                state: t.state,
                attention: t.attention,
                failed: t.failed,
                started: t.started,
                claude_seen: t.claude_seen,
                bg: t.bg.clone(),
                crons: t.crons,
                changed_ms: t.changed_ms,
            };
            let snap = crate::ptyd::Snapshot { cols, lines, title: t.term.title.clone(), tab: serde_json::to_value(kept).unwrap_or_default() };
            crate::ptyd::save_snapshot(sid, &snap, &screen);
        }
        for p in self.m.tabs.iter_mut().flat_map(|t| t.shells.panes_mut()) {
            let Some(sid) = p.sid else { continue };
            p.term.stop_reading();
            let (cols, lines, screen) = p.term.snapshot();
            crate::ptyd::save_snapshot(sid, &crate::ptyd::Snapshot { cols, lines, title: p.term.title.clone(), tab: Default::default() }, &screen);
        }
        self.save_tabs();
        crate::ptyd::RESTART.store(true, std::sync::atomic::Ordering::Relaxed);
        self.leave();
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    /// Tabs whose Claude is working or whose background jobs run: quitting would stop them.
    pub(super) fn running(&self) -> usize {
        if self.m.demo { 0 } else { self.m.tabs.iter().filter(|t| t.would_end().is_some()).count() + usize::from(self.m.git_writes().is_some()) }
    }

    /// The app may end now: what is being written is kept for the next one.
    pub(super) fn leave(&mut self) {
        self.v.save_ui();
        self.m.allow_quit = true;
    }

    /// The tray's Quit or Ctrl+Shift+Q: the app ends (closing the window only hides it), asking first while
    /// anything would stop.
    pub(super) fn quit_for_real(&mut self, ctx: &egui::Context) {
        if self.running() > 0 {
            self.ask_quit(ctx);
        } else {
            self.leave();
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    /// The window was closed to the tray (rather than quit).
    pub fn hidden(&self) -> bool {
        self.m.hiding
    }

    /// Into a new window (the one before was closed to the tray): what belonged to the old one (fonts, the
    /// theme, laid-out rows) is set up again.
    pub fn attach(&mut self, cc: &eframe::CreationContext<'_>) {
        let ctx = &cc.egui_ctx;
        theme::install_fonts(ctx, self.m.font.as_deref());
        egui_extras::install_image_loaders(ctx);
        theme::apply(ctx, &self.m.pal);
        crate::tray::set_window(Some(ctx));
        for t in &mut self.m.tabs {
            t.term.rebind(Some(ctx));
            for p in t.shells.panes_mut() {
                p.term.rebind(Some(ctx));
                p.term.focus_next = false;
            }
        }
        self.m.hiding = false;
        self.v.refocus_terminal();
    }

    /// With the window closed to the tray, the app goes on without one: hook events, desktop notifications,
    /// the tray's dot for tabs that wait. Returns when asked back (the tray, a second start, a clicked
    /// notification): true to make the window again, false to quit.
    pub fn wait_hidden(&mut self) -> bool {
        // the log (or a task) went with the window; it doesn't come back with it
        self.v.drop_panes();
        // what the window held (its GPU device, egui's caches) is free now
        crate::mem::give_back();
        crate::tray::set_window(None);
        for t in &mut self.m.tabs {
            t.term.rebind(None);
            t.term.set_shown(false);
            for p in t.shells.panes_mut() {
                p.term.rebind(None);
                p.term.set_shown(false);
            }
        }
        // stands in for the window's: what is sent to it (repaints, viewport commands) goes nowhere
        let ctx = egui::Context::default();
        loop {
            match crate::tray::wait(std::time::Duration::from_millis(500)) {
                Some(crate::tray::Ask::Show) => return true,
                Some(crate::tray::Ask::Quit) if self.running() == 0 => {
                    self.leave();
                    return false;
                }
                // Claude is working somewhere: ask in the window
                Some(crate::tray::Ask::Quit) => {
                    self.v.quit_ask = true;
                    return true;
                }
                None => self.tick(&ctx),
            }
        }
    }

    /// Show the "Quit?" dialog, bringing the window back if it is minimized or behind others
    pub(super) fn ask_quit(&mut self, ctx: &egui::Context) {
        self.v.quit_ask = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        ctx.request_repaint();
    }
}
