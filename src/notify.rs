//! Desktop notifications that bring you to their tab when clicked, and the number of tabs waiting for you
//! on the app's icon: the Dock badge on macOS, the Unity launcher count on Linux (KDE's task manager and
//! Dash to Dock show it).
//!
//! macOS: the app posts its own notifications (UserNotifications), so they carry its name and icon and a
//! click comes back here; macOS asks once whether to allow them. Without a bundle (the bare binary, e.g.
//! `cargo run`) they go through osascript, as from Script Editor, and a click doesn't reach the app.
//! Linux: notify-send with a default action, which is what clicking the notification sends.

use eframe::egui;
use std::sync::Mutex;

/// tab ids whose notification was clicked, for App::logic()
static CLICKED: Mutex<Vec<u64>> = Mutex::new(Vec::new());

/// once, at startup (not in demo or test runs: on macOS the first run asks for permission)
pub fn init(_ctx: &egui::Context) {
    #[cfg(target_os = "macos")]
    mac::init();
}

/// tabs whose notification was clicked since the last call
pub fn take_clicked() -> Vec<u64> {
    std::mem::take(&mut *CLICKED.lock().unwrap_or_else(|e| e.into_inner()))
}

fn clicked(tab: u64) {
    CLICKED.lock().unwrap_or_else(|e| e.into_inner()).push(tab);
    // the window to the front, made anew if it was closed to the tray
    crate::tray::ask(crate::tray::Ask::Show);
}

/// a notification for this tab; a newer one for the same tab replaces it (macOS)
pub fn send(tab: u64, title: &str, body: &str) {
    #[cfg(target_os = "macos")]
    if mac::send(tab, title, body) {
        return;
    }
    let (title, body) = (title.to_string(), body.to_string());
    // its own thread: notify-send waits for the click, and every child is waited for (no zombies)
    std::thread::spawn(move || {
        if cfg!(target_os = "macos") {
            // title and body as arguments, never inside the script text
            let script = ["-e", "on run argv", "-e", "display notification (item 2 of argv) with title (item 1 of argv)", "-e", "end run"];
            let _ = quiet("osascript").args(script).args([&title, &body]).status();
            return;
        }
        match notify_send("notify-send", CLICK_WAIT, &title, &body) {
            Reply::Clicked => clicked(tab),
            // a notify-send without actions (libnotify before 0.7.10): just the notification
            Reply::Unsupported => {
                let _ = quiet("notify-send").args(NOTIFY_BASE).args(["--", &title, &body]).status();
            }
            Reply::Closed | Reply::Gone => {}
        }
    });
}

/// How long a click on a notification still brings you to its tab (Linux). notify-send -A waits for the click
/// or the close, and KDE keeps an expired notification in its history without closing it: with no deadline every
/// notification left a notify-send waiting for good (61 after two days, ~6 MB each).
const CLICK_WAIT: &str = "1h";

const NOTIFY_BASE: [&str; 6] = ["-a", "Claude Sessions", "-i", "utilities-terminal", "-h", "string:desktop-entry:claude-sessions"];

/// What became of a notification with a click action.
#[derive(Debug, PartialEq)]
enum Reply {
    Clicked,
    /// closed without a click
    Closed,
    /// `program` failed at once: no actions there (or no `timeout`)
    Unsupported,
    /// still open at the deadline, or stopped by someone else: the notification is out, nothing more to do
    Gone,
}

/// Shows a notification with `program` (notify-send) and waits for its click, at most `wait` (`timeout`'s syntax).
fn notify_send(program: &str, wait: &str, title: &str, body: &str) -> Reply {
    let started = std::time::Instant::now();
    // -A waits for the notification to close and prints the action that was invoked
    let out = quiet("timeout").args([wait, program]).args(NOTIFY_BASE).args(["-A", "default=Open", "--", title, body]).stdout(std::process::Stdio::piped()).output();
    match out {
        Ok(o) if o.status.success() => {
            if String::from_utf8_lossy(&o.stdout).lines().any(|l| l.trim() == "default") { Reply::Clicked } else { Reply::Closed }
        }
        // 124: `timeout` stopped it at the deadline
        Ok(o) if o.status.code() == Some(124) => Reply::Gone,
        // failing only later means it was showing: a second notification would repeat it
        _ if started.elapsed() < std::time::Duration::from_secs(10) => Reply::Unsupported,
        _ => Reply::Gone,
    }
}

fn quiet(program: &str) -> std::process::Command {
    let mut c = std::process::Command::new(program);
    c.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    c
}

/// how many tabs wait for you, on the app's icon; 0 hides it. Call when it changes.
pub fn set_badge(n: usize) {
    #[cfg(target_os = "macos")]
    mac::set_badge(n);
    #[cfg(not(target_os = "macos"))]
    linux::set_badge(n);
}

#[cfg(not(target_os = "macos"))]
mod linux {
    use std::collections::HashMap;
    use std::sync::OnceLock;
    use zbus::zvariant::Value;

    /// com.canonical.Unity.LauncherEntry from a connection kept open: KDE drops the count when its sender
    /// leaves the bus, so a one-shot `gdbus emit` would clear it at once
    pub fn set_badge(n: usize) {
        static BUS: OnceLock<Option<zbus::blocking::Connection>> = OnceLock::new();
        let Some(bus) = BUS.get_or_init(|| zbus::blocking::Connection::session().ok()) else { return };
        let props: HashMap<&str, Value> = HashMap::from([("count", Value::I64(n as i64)), ("count-visible", Value::Bool(n > 0))]);
        let _ = bus.emit_signal(
            None::<&str>,
            "/com/canonical/unity/launcherentry/claude_sessions",
            "com.canonical.Unity.LauncherEntry",
            "Update",
            &("application://claude-sessions.desktop", props),
        );
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use block2::{DynBlock, RcBlock};
    use objc2::rc::Retained;
    use objc2::runtime::{Bool, NSObject, NSObjectProtocol, ProtocolObject};
    use objc2::{AllocAnyThread, MainThreadMarker, define_class, msg_send};
    use objc2_app_kit::NSApplication;
    use objc2_foundation::{NSBundle, NSError, NSString};
    use objc2_user_notifications::{
        UNAuthorizationOptions, UNMutableNotificationContent, UNNotification, UNNotificationPresentationOptions, UNNotificationRequest,
        UNNotificationResponse, UNUserNotificationCenter, UNUserNotificationCenterDelegate,
    };
    use std::sync::atomic::{AtomicBool, Ordering};

    /// the app runs from its bundle and posts notifications itself
    static OWN: AtomicBool = AtomicBool::new(false);

    define_class!(
        #[unsafe(super(NSObject))]
        #[name = "ClaudeSessionsNotificationDelegate"]
        struct Delegate;

        unsafe impl NSObjectProtocol for Delegate {}

        unsafe impl UNUserNotificationCenterDelegate for Delegate {
            /// shown while the app is in front too: it notifies only about tabs you aren't looking at
            #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
            fn will_present(
                &self,
                _center: &UNUserNotificationCenter,
                _notification: &UNNotification,
                done: &DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
            ) {
                done.call((UNNotificationPresentationOptions::Banner | UNNotificationPresentationOptions::List,));
            }

            /// clicked: macOS brings the app forward, the app selects the tab
            #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
            fn did_receive(&self, _center: &UNUserNotificationCenter, response: &UNNotificationResponse, done: &DynBlock<dyn Fn()>) {
                let id = response.notification().request().identifier().to_string();
                if let Some(tab) = id.strip_prefix("tab-").and_then(|t| t.parse().ok()) {
                    super::clicked(tab);
                }
                done.call(());
            }
        }
    );

    pub fn init() {
        // UNUserNotificationCenter throws (the app aborts) in a process without a bundle identifier
        if NSBundle::mainBundle().bundleIdentifier().is_none() {
            return;
        }
        let center = UNUserNotificationCenter::currentNotificationCenter();
        let delegate: Retained<Delegate> = unsafe { msg_send![super(Delegate::alloc().set_ivars(())), init] };
        center.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        // the center holds its delegate weakly: this one lives as long as the app
        std::mem::forget(delegate);
        center.requestAuthorizationWithOptions_completionHandler(UNAuthorizationOptions::Alert, &RcBlock::new(|_ok: Bool, _err: *mut NSError| {}));
        OWN.store(true, Ordering::Relaxed);
    }

    /// false when the app can't post its own (no bundle): the caller falls back to osascript
    pub fn send(tab: u64, title: &str, body: &str) -> bool {
        if !OWN.load(Ordering::Relaxed) {
            return false;
        }
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(title));
        content.setBody(&NSString::from_str(body));
        let id = NSString::from_str(&format!("tab-{tab}"));
        let request = UNNotificationRequest::requestWithIdentifier_content_trigger(&id, &content, None);
        UNUserNotificationCenter::currentNotificationCenter().addNotificationRequest_withCompletionHandler(&request, None);
        true
    }

    pub fn set_badge(n: usize) {
        let Some(mtm) = MainThreadMarker::new() else { return };
        let label = (n > 0).then(|| NSString::from_str(&n.to_string()));
        NSApplication::sharedApplication(mtm).dockTile().setBadgeLabel(label.as_deref());
    }
}

#[cfg(all(test, not(target_os = "macos")))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// a stand-in for notify-send: a shell script
    fn fake(dir: &std::path::Path, name: &str, script: &str) -> String {
        let p = dir.join(name);
        std::fs::write(&p, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p.to_string_lossy().into_owned()
    }

    #[test]
    fn a_notification_waits_for_its_click_at_most_the_deadline() {
        let dir = std::env::temp_dir().join(format!("cs-notify-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let clicked = fake(&dir, "clicked", "echo default");
        let closed = fake(&dir, "closed", "exit 0");
        let old = fake(&dir, "old", "echo 'Unknown option -A' >&2; exit 1");
        let forever = fake(&dir, "forever", "exec sleep 30");
        assert_eq!(notify_send(&clicked, "5s", "t", "b"), Reply::Clicked);
        assert_eq!(notify_send(&closed, "5s", "t", "b"), Reply::Closed);
        assert_eq!(notify_send(&old, "5s", "t", "b"), Reply::Unsupported);
        let t = std::time::Instant::now();
        assert_eq!(notify_send(&forever, "1s", "t", "b"), Reply::Gone);
        assert!(t.elapsed() < std::time::Duration::from_secs(5), "{:?}", t.elapsed());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
