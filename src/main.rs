//! Claude Sessions: Claude Code sessions as vertical tabs, each one a terminal (alacritty_terminal + egui).
//!
//!   claude-sessions                 the app (restores the tabs that were open)
//!   claude-sessions hook            Claude Code hook (UserPromptSubmit/Stop/Notification/SessionStart/SessionEnd)
//!   claude-sessions install-hooks   registers that hook in ~/.claude/settings.json (idempotent, keeps others)
//! Screenshots: CSA_SCREENSHOT=out.png [CSA_SIZE=1440x900] claude-sessions (demo tabs, closes itself).
//!   CSA_NEW="~/Pro" [CSA_NEW_SEL=1]: with the New session dialog open, that typed in its field (and that row picked).

mod app;
mod hooks;
mod icons;
mod notify;
mod ptyd;
mod sysmon;
mod term;
mod theme;

use eframe::egui;
use std::path::PathBuf;

fn main() -> eframe::Result {
    match std::env::args().nth(1).as_deref() {
        Some("hook") => {
            hooks::run_hook();
            return Ok(());
        }
        // the PTY keeper, started by the app (src/ptyd.rs)
        Some("ptyd") => {
            ptyd::run_daemon();
            return Ok(());
        }
        Some("install-hooks") => {
            match hooks::install() {
                Ok(m) => println!("{m}"),
                Err(e) => {
                    eprintln!("install-hooks: {e}");
                    std::process::exit(1);
                }
            }
            return Ok(());
        }
        _ => {}
    }
    // the claude in each tab must start as a session of its own, not as a child of whoever launched this app
    cs::drop_parent_claude_env();
    let shot = std::env::var_os("CSA_SCREENSHOT").map(PathBuf::from);
    let size = std::env::var("CSA_SIZE")
        .ok()
        .and_then(|s| {
            let (w, h) = s.split_once('x')?;
            Some([w.parse::<f32>().ok()?, h.parse::<f32>().ok()?])
        })
        .unwrap_or([1440.0, 900.0]);
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Claude Sessions")
        .with_app_id("claude-sessions")
        .with_inner_size(size)
        .with_min_inner_size([760.0, 480.0])
        .with_decorations(false)
        .with_icon(std::sync::Arc::new(
            eframe::icon_data::from_png_bytes(include_bytes!("../assets/app-icon-512.png")).expect("embedded app icon"),
        ));
    if cfg!(target_os = "macos") {
        // native traffic lights over the content instead of no frame at all: the tree header still drags the window
        viewport = viewport.with_decorations(true).with_fullsize_content_view(true).with_titlebar_shown(false).with_title_shown(false);
    }
    if shot.is_some() {
        viewport = viewport.with_active(false);
    }
    // window size, position (macOS, X11) and the tree's width come back from the last run, kept beside tabs.json;
    // screenshots and test runs (fixed size, demo tabs) neither read nor write it
    let test = shot.is_some() || ["CSA_SIZE", "CSA_DEMO", "CSA_OPEN"].iter().any(|v| std::env::var_os(v).is_some());
    let state = if test {
        std::env::temp_dir().join(format!("claude-sessions-test-{}.ron", std::process::id()))
    } else {
        PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/state/claude-sessions/window.ron")
    };
    let options = eframe::NativeOptions { viewport, persist_window: !test, persistence_path: Some(state), ..Default::default() };
    ptyd::remember_exe();
    let result = eframe::run_native("claude-sessions", options, Box::new(move |cc| Ok(Box::new(app::App::new(cc, shot)))));
    // a quit hangs up the sessions; a restart keeps them and runs the new build (a crash never gets here: the
    // keeper keeps them for the next start)
    ptyd::finish();
    result
}
