//! Claude Sessions: Claude Code sessions as vertical tabs, each one a terminal (alacritty_terminal + egui).
//!
//!   claude-sessions                 the app (restores the tabs that were open; a second start shows the first)
//!   claude-sessions hook            Claude Code hook (UserPromptSubmit/Stop/StopFailure/Notification/SessionStart/SessionEnd)
//!   claude-sessions install-hooks   registers that hook in ~/.claude/settings.json (idempotent, keeps others)
//! Screenshots: CSA_SCREENSHOT=out.png [CSA_SIZE=1440x900] claude-sessions (demo tabs, closes itself).
//!   CSA_NEW="~/Pro" [CSA_NEW_SEL=1]: with the New session dialog open, that typed in its field (and that row picked).
//!   CSA_LOG=1 [CSA_LOG_OPEN=1]: the selected demo tab's session log (its real file, only read) in place of its
//!   terminal [with its last row in the View more popup].
//!   CSA_TASK=N [CSA_TASK_OPEN=1]: the Nth sub task listed under the selected demo tab in place of its terminal [with
//!   its last step in the View more popup]. CSA_TASKS=real: the demo tabs' real sub tasks, read from their transcripts.
//!   CSA_SUB_MORE=N: the selected tab's sub tasks unfolded, N of the earlier ones listed too.
//!   CSA_TOKEN_UI=branch: the status bar's list of branches open.
//!   CSA_TOOL=terminal|git|both [CSA_SPLIT=N] [CSA_TOOL_MAX=1] [CSA_TOOL_W=600]: the selected demo tab's tool window [N more shells beside the
//!   first; maximized]. For Git: [CSA_REPO=path] [CSA_GIT=local] [CSA_DIFF=1: the first file's diff; =page: a .md file's
//!   Preview] [CSA_PATCH="hash hash": these commits picked; CSA_PATCH_ASK=1: with the Create Patch dialog].
//!   CSA_PICK="query" [CSA_PICK_TAB=all [CSA_PICK_CAT=apps|folders|devices|files|status]]: the first tab's Change icon
//!   dialog with that typed [on its All icons tab, one category].

mod app;
mod beside;
mod diff;
mod git;
mod gitui;
mod glide;
mod graph;
mod hooks;
mod icon_grid;
mod icons;
mod md;
mod mem;
mod notify;
mod page;
mod ptyd;
mod reader;
mod shells;
mod subtasks;
mod sysmon;
mod term;
mod theme;
mod tokens;
mod toolwin;
mod tray;
mod widgets;

use eframe::egui;
use std::path::PathBuf;

/// The window's icon, kept decoded as long as the app runs: macOS draws it in the Dock (512 px), Linux at most in a
/// task bar (128 px: 64 KB rather than 1 MB).
#[cfg(target_os = "macos")]
const WINDOW_ICON: &[u8] = include_bytes!("../assets/app-icon-512.png");
#[cfg(not(target_os = "macos"))]
const WINDOW_ICON: &[u8] = include_bytes!("../assets/app-icon-128.png");

#[cfg(feature = "dhat-heap")]
#[global_allocator]
static ALLOC: dhat::Alloc = dhat::Alloc;

/// Heap profiling (feature dhat-heap): the profile of what is live CSA_DHAT_SECS after start goes to
/// dhat-heap.json (open it in https://nnethercote.github.io/dh_view/dh_view.html).
#[cfg(feature = "dhat-heap")]
pub static DHAT: std::sync::Mutex<Option<dhat::Profiler>> = std::sync::Mutex::new(None);

/// How the window is drawn. wgpu's defaults are made for games: GPU memory taken in blocks of 64–256 MB per kind of
/// memory, which held ~260 MB for egui's few MB of textures and buffers (on an integrated GPU that is system RAM; the
/// process's RSS doesn't show it, the DRM fdinfo does). MemoryUsage takes 4–8 MB blocks: ~80 MB, half of it the
/// window's swapchain images.
fn wgpu_options(vulkan_only: bool) -> eframe::egui_wgpu::WgpuConfiguration {
    use eframe::egui_wgpu::{WgpuConfiguration, WgpuSetup, WgpuSetupCreateNew};
    use eframe::wgpu;
    let mut setup = WgpuSetupCreateNew::without_display_handle();
    if vulkan_only {
        setup.instance_descriptor.backends = wgpu::Backends::VULKAN;
    }
    let device = setup.device_descriptor.clone();
    setup.device_descriptor = std::sync::Arc::new(move |adapter| wgpu::DeviceDescriptor { memory_hints: wgpu::MemoryHints::MemoryUsage, ..device(adapter) });
    WgpuConfiguration { wgpu_setup: WgpuSetup::CreateNew(setup), ..Default::default() }
}

/// Linux: OpenGL (glow), not Vulkan. Mesa's Vulkan driver on Intel (anv over i915) puts every buffer the app owns
/// into every GPU submit and locks them all for its length; buffers the kernel moved to swap while the app sat idle
/// are read back inside that lock. The compositor, which needs the window's last frame to show the screen, waits
/// with it: 269 ms with the whole screen still in a TRE trace (16-12-2026, swap full). Mesa's GL driver submits and
/// locks only the buffers a frame uses. Measured against Vulkan (4K, scale 2.25): same CPU, the same pixels (at most 1
/// step of rounding), 39 MB more RSS (Mesa's GL driver maps LLVM, 6 MB of it the process's own) but 120 MB less GPU
/// memory (system RAM on an integrated GPU) and ~20% less GPU time.
#[cfg(target_os = "linux")]
fn renderer(glow: bool) -> eframe::Renderer {
    if glow { eframe::Renderer::Glow } else { eframe::Renderer::Wgpu }
}

#[cfg(not(target_os = "linux"))]
fn renderer(_glow: bool) -> eframe::Renderer {
    eframe::Renderer::Wgpu
}

fn main() -> eframe::Result {
    mem::tune();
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
        // a tab's own process on macOS, started by launchd for the keeper
        Some("tab") => {
            ptyd::run_tab();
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
    #[cfg(feature = "dhat-heap")]
    {
        *DHAT.lock().unwrap() = Some(dhat::Profiler::new_heap());
        let secs: u64 = std::env::var("CSA_DHAT_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(60);
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(secs));
            drop(DHAT.lock().unwrap().take()); // writes dhat-heap.json: what is live now, by where it was allocated
            eprintln!("dhat: wrote dhat-heap.json");
        });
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
        .with_decorations(!tre_session())
        .with_icon(std::sync::Arc::new(eframe::icon_data::from_png_bytes(WINDOW_ICON).expect("embedded app icon")));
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
    ptyd::remember_exe();
    if !test {
        // one app: a second start brings the first one's window back instead
        if !tray::first_instance() {
            return Ok(());
        }
        tray::start();
    }
    // The App outlives its window: closed to the tray (tray.rs), the window goes, the app goes on without one,
    // and a new window takes it up again when asked back.
    let mut app: Option<app::App> = None;
    // Linux: OpenGL (glow, see renderer); where it can't draw the window, wgpu: Vulkan alone, then its OpenGL.
    // WGPU_BACKEND set means wgpu, and it decides the backend.
    let mut glow = cfg!(target_os = "linux") && std::env::var_os("WGPU_BACKEND").is_none();
    let mut vulkan_only = cfg!(target_os = "linux") && std::env::var_os("WGPU_BACKEND").is_none();
    let result = loop {
        let options = eframe::NativeOptions {
            viewport: viewport.clone(),
            persist_window: !test,
            persistence_path: Some(state.clone()),
            renderer: renderer(glow),
            wgpu_options: wgpu_options(vulkan_only),
            ..Default::default()
        };
        let slot = &mut app;
        // cloned, not taken: a window that fails to come up (GL or Vulkan can't draw) leaves it for the next try
        let shot = shot.clone();
        let run = eframe::run_native(
            "claude-sessions",
            options,
            Box::new(move |cc| {
                // GL only on the GPU: with software GL alone (no GPU driver for GL, a VM) wgpu draws instead
                // (Vulkan, then its GL), as before glow. glutin's HardwareAcceleration::Required doesn't do
                // this: Mesa doesn't mark llvmpipe's EGL configs slow.
                #[cfg(target_os = "linux")]
                if let Some(gl) = &cc.gl {
                    use eframe::glow::HasContext as _;
                    // SAFETY: eframe made the context current before calling us
                    let name = unsafe { gl.get_parameter_string(eframe::glow::RENDERER) };
                    if name.starts_with("llvmpipe") || name.starts_with("softpipe") {
                        return Err(format!("software GL ({name})").into());
                    }
                }
                let fresh = slot.is_none();
                if fresh {
                    *slot = Some(app::App::new(cc, shot));
                }
                let a = slot.as_mut().expect("just made");
                if !fresh {
                    a.attach(cc);
                }
                Ok(Box::new(app::Window(a)))
            }),
        );
        let Some(a) = app.as_mut() else {
            if glow && let Err(e) = &run {
                eprintln!("claude-sessions: OpenGL can't draw here ({e}); wgpu then");
                glow = false;
                continue;
            }
            if vulkan_only && matches!(run, Err(eframe::Error::Wgpu(_))) {
                eprintln!("claude-sessions: Vulkan can't draw here ({}); OpenGL then", run.as_ref().err().map(|e| e.to_string()).unwrap_or_default());
                vulkan_only = false;
                continue;
            }
            break run;
        };
        if run.is_err() || !a.hidden() || !a.wait_hidden() {
            break run;
        }
    };
    // a quit hangs up the sessions; a restart keeps them and runs the new build; a window whose display went away
    // (a logout) keeps them for the next start (as does a crash, which never gets here)
    ptyd::finish(result.is_err());
    result
}

/// In TRE the tree header is the title bar, so the window asks for no frame (TRE then draws none); on any other
/// desktop (KDE, GNOME…) it asks for one and gets that desktop's title bar and resize edges.
fn tre_session() -> bool {
    std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|d| d.split(':').any(|n| n.eq_ignore_ascii_case("TRE")))
}
