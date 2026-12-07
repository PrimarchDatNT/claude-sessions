//! Closing the window keeps the app running, as Slack or Telegram do: the tabs go on, the hooks are read and
//! their notifications sent, and the icon in the panel's tray (StatusNotifierItem) brings the window back; its
//! menu quits. Linux only, and only while a tray shows icons (a StatusNotifierHost: KDE, TRE's bar…); without
//! one, closing the window quits as before. Wayland can't hide a window, so it is closed and made anew (the
//! app's state outlives it, see main.rs).
//!
//! One app at a time: a second start asks the first to show its window and leaves (a D-Bus name), instead of
//! taking the same tabs.json and keeper sessions a second time.

use eframe::egui;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

/// What the tray, a second start or a clicked notification asks of the app.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Ask {
    Show,
    /// (the tray's menu: Linux only)
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    Quit,
}

struct Asks {
    tx: Mutex<Sender<Ask>>,
    rx: Mutex<Receiver<Ask>>,
}

fn asks() -> &'static Asks {
    static ASKS: OnceLock<Asks> = OnceLock::new();
    ASKS.get_or_init(|| {
        let (tx, rx) = channel();
        Asks { tx: Mutex::new(tx), rx: Mutex::new(rx) }
    })
}

/// The window's context while there is a window: an ask wakes its next frame.
static WINDOW: Mutex<Option<egui::Context>> = Mutex::new(None);

pub fn set_window(ctx: Option<&egui::Context>) {
    *WINDOW.lock().unwrap_or_else(|e| e.into_inner()) = ctx.cloned();
}

pub fn ask(a: Ask) {
    let _ = asks().tx.lock().unwrap_or_else(|e| e.into_inner()).send(a);
    if let Some(c) = WINDOW.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        c.request_repaint();
    }
}

/// An ask waiting, if any (while the window is open).
pub fn take() -> Option<Ask> {
    asks().rx.lock().unwrap_or_else(|e| e.into_inner()).try_recv().ok()
}

/// The next ask, waiting at most `d` (while the window is closed).
pub fn wait(d: Duration) -> Option<Ask> {
    asks().rx.lock().unwrap_or_else(|e| e.into_inner()).recv_timeout(d).ok()
}

#[cfg(target_os = "linux")]
pub use linux::{can_hide, first_instance, set_waiting, start};

#[cfg(not(target_os = "linux"))]
mod other {
    pub fn start() {}
    pub fn can_hide() -> bool {
        false
    }
    pub fn set_waiting(_n: usize) {}
    pub fn first_instance() -> bool {
        true
    }
}
#[cfg(not(target_os = "linux"))]
pub use other::{can_hide, first_instance, set_waiting, start};

#[cfg(target_os = "linux")]
mod linux {
    use super::{Ask, ask};
    use ksni::blocking::TrayMethods as _;
    use std::sync::OnceLock;
    use std::time::Duration;

    const NAME: &str = "io.github.ClaudeSessions";
    const PATH: &str = "/io/github/ClaudeSessions";

    struct Icon {
        /// tabs that wait for you: a dot on the icon, a line in its tooltip
        waiting: usize,
    }

    impl ksni::Tray for Icon {
        fn id(&self) -> String {
            "claude-sessions".into()
        }

        fn title(&self) -> String {
            "Claude Sessions".into()
        }

        fn icon_pixmap(&self) -> Vec<ksni::Icon> {
            static PLAIN: OnceLock<Vec<ksni::Icon>> = OnceLock::new();
            static DOT: OnceLock<Vec<ksni::Icon>> = OnceLock::new();
            let cell = if self.waiting > 0 { &DOT } else { &PLAIN };
            cell.get_or_init(|| pixmaps(self.waiting > 0)).clone()
        }

        fn tool_tip(&self) -> ksni::ToolTip {
            let description = match self.waiting {
                0 => String::new(),
                1 => "1 tab waits for you".into(),
                n => format!("{n} tabs wait for you"),
            };
            ksni::ToolTip { title: "Claude Sessions".into(), description, ..Default::default() }
        }

        fn activate(&mut self, _x: i32, _y: i32) {
            ask(Ask::Show);
        }

        fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
            use ksni::menu::StandardItem;
            vec![
                StandardItem { label: "Show Claude Sessions".into(), activate: Box::new(|_: &mut Self| ask(Ask::Show)), ..Default::default() }.into(),
                ksni::MenuItem::Separator,
                StandardItem {
                    label: "Quit".into(),
                    icon_name: "application-exit".into(),
                    activate: Box::new(|_: &mut Self| ask(Ask::Quit)),
                    ..Default::default()
                }
                .into(),
            ]
        }

        /// the tray went away (the panel restarts): keep the item, it registers again when one is back
        fn watcher_offline(&self, _reason: ksni::OfflineReason) -> bool {
            true
        }
    }

    /// The app icon at the sizes trays draw, ARGB32 in network order; `dot`: with an amber dot (tabs wait).
    fn pixmaps(dot: bool) -> Vec<ksni::Icon> {
        let Ok(img) = image::load_from_memory_with_format(include_bytes!("../assets/app-icon-512.png"), image::ImageFormat::Png) else {
            return vec![];
        };
        let img = img.to_rgba8();
        [22u32, 32, 48, 64]
            .iter()
            .map(|&n| {
                let mut px = image::imageops::resize(&img, n, n, image::imageops::FilterType::Lanczos3);
                if dot {
                    draw_dot(&mut px);
                }
                let data = px.pixels().flat_map(|p| [p[3], p[0], p[1], p[2]]).collect();
                ksni::Icon { width: n as i32, height: n as i32, data }
            })
            .collect()
    }

    /// An amber dot with a dark ring at the top right, a third of the icon wide.
    fn draw_dot(px: &mut image::RgbaImage) {
        let n = px.width() as f32;
        let (cx, cy, r) = (n * 0.78, n * 0.22, n * 0.2);
        for (x, y, p) in px.enumerate_pixels_mut() {
            let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
            let (color, edge) = if d <= r - 1.0 { ([0xf5, 0xa6, 0x23], r - 1.0) } else { ([0x1c, 0x1c, 0x1e], r + n * 0.06) };
            // antialiased: how much of the pixel the disc covers
            let cover = (edge + 0.5 - d).clamp(0.0, 1.0);
            if cover > 0.0 {
                for c in 0..3 {
                    p[c] = (p[c] as f32 * (1.0 - cover) + color[c] as f32 * cover) as u8;
                }
                p[3] = p[3].max((cover * 255.0) as u8);
            }
        }
    }

    static HANDLE: OnceLock<ksni::blocking::Handle<Icon>> = OnceLock::new();

    /// The tray icon, from now on (registers with the panel's tray whenever there is one).
    pub fn start() {
        // after a restart in place (exec) the old process's name (StatusNotifierItem-PID-1, same pid) may still be
        // held for a moment
        for _ in 0..20 {
            let icon = Icon { waiting: 0 };
            match icon.assume_sni_available(true).spawn() {
                Ok(h) => {
                    let _ = HANDLE.set(h);
                    return;
                }
                Err(e) => {
                    eprintln!("claude-sessions: tray icon: {e}");
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        }
    }

    pub fn set_waiting(n: usize) {
        if let Some(h) = HANDLE.get() {
            h.update(|t| t.waiting = n);
        }
    }

    /// Closing the window may only hide it while the icon is there to bring it back: a tray shows icons.
    pub fn can_hide() -> bool {
        if HANDLE.get().is_none_or(|h| h.is_closed()) {
            return false;
        }
        let host = || -> zbus::Result<bool> {
            let c = session()?;
            let p = zbus::blocking::Proxy::new(c, "org.kde.StatusNotifierWatcher", "/StatusNotifierWatcher", "org.kde.StatusNotifierWatcher")?;
            p.get_property::<bool>("IsStatusNotifierHostRegistered").map_err(Into::into)
        };
        host().unwrap_or(false)
    }

    fn session() -> zbus::Result<&'static zbus::blocking::Connection> {
        static CONN: OnceLock<zbus::blocking::Connection> = OnceLock::new();
        if let Some(c) = CONN.get() {
            return Ok(c);
        }
        let c = zbus::blocking::Connection::session()?;
        Ok(CONN.get_or_init(|| c))
    }

    struct Remote;

    #[zbus::interface(name = "io.github.ClaudeSessions")]
    impl Remote {
        /// Another start of the app: show this one's window instead.
        fn show(&self) {
            ask(Ask::Show);
        }
    }

    /// Takes the app's D-Bus name. False when another app has it: it was asked to show its window, and this one
    /// should leave. Without a session bus there's no telling: true.
    pub fn first_instance() -> bool {
        use zbus::fdo::{RequestNameFlags, RequestNameReply};
        static CONN: OnceLock<zbus::blocking::Connection> = OnceLock::new();
        // the object first, then the name: a Show sent right after can't be lost
        let conn = match zbus::blocking::connection::Builder::session().and_then(|b| b.serve_at(PATH, Remote)).and_then(|b| b.build()) {
            Ok(c) => CONN.get_or_init(|| c),
            Err(e) => {
                eprintln!("claude-sessions: no D-Bus session ({e}); not checking for another window");
                return true;
            }
        };
        for _ in 0..40 {
            let taken = match conn.request_name_with_flags(NAME, RequestNameFlags::DoNotQueue.into()) {
                Ok(RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner) => return true,
                Ok(_) | Err(zbus::Error::NameTaken) => true,
                Err(e) => {
                    eprintln!("claude-sessions: D-Bus name {NAME}: {e}; not checking for another window");
                    return true;
                }
            };
            if taken {
                match show_other() {
                    // shown, or alive but slow to answer: it's there
                    Some(true) | None => return false,
                    // the name is going away (the old process of a restart in place): once more
                    Some(false) => std::thread::sleep(Duration::from_millis(50)),
                }
            }
        }
        // held all along by something that doesn't answer: rather no window than the same tabs twice
        eprintln!("claude-sessions: {NAME} is held by another process that doesn't answer; leaving");
        false
    }

    /// Asks the app holding the name to show itself: Some(true) done, Some(false) nobody answers to the name,
    /// None no answer within 2 s.
    fn show_other() -> Option<bool> {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let r = (|| -> zbus::Result<()> {
                let c = zbus::blocking::Connection::session()?;
                c.call_method(Some(NAME), PATH, Some(NAME), "Show", &())?;
                Ok(())
            })();
            if let Err(e) = &r {
                eprintln!("claude-sessions: asking the other window to show: {e}");
            }
            let _ = tx.send(r.is_ok());
        });
        rx.recv_timeout(Duration::from_secs(2)).ok()
    }
}
