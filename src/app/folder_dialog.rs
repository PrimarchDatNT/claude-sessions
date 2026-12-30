//! The system's folder dialog, for a new session or a patch file.
use eframe::egui;
#[cfg(not(target_os = "macos"))]
use std::path::Path;

/// What the system's folder picker gave back.
pub(super) enum Picked {
    Folder(String),
    Cancelled,
    /// no picker to run (Linux without tre-filemanager, a desktop portal, kdialog or zenity)
    Unavailable,
}

/// Runs the system's folder picker starting at `start`, on a thread of its own (it waits for the user), and
/// sends back what was picked: macOS `choose folder` (osascript); elsewhere tre-filemanager's when it's
/// installed, else the desktop portal's (the dialog of Plasma, GNOME, or of the session's portal.conf), else
/// kdialog or zenity.
/// `prompt`: what it is for.
pub(super) fn pick_folder(prompt: &'static str, start: String, ctx: egui::Context) -> std::sync::mpsc::Receiver<Picked> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        #[cfg(not(target_os = "macos"))]
        if let Some(picked) = tre_filemanager_pick(prompt, &start).or_else(|| portal::pick_folder(prompt, &start)) {
            let _ = tx.send(picked);
            ctx.request_repaint();
            return;
        }
        let run = |cmd: &str, args: &[String]| std::process::Command::new(cmd).args(args).output();
        let out = if cfg!(target_os = "macos") {
            let start = start.replace('\\', "\\\\").replace('"', "\\\"");
            let script = format!("POSIX path of (choose folder with prompt \"{prompt}\" default location (POSIX file \"{start}\"))");
            run("osascript", &["-e".into(), script])
        } else {
            run("kdialog", &["--getexistingdirectory".into(), start.clone()])
                .or_else(|_| run("zenity", &["--file-selection".into(), "--directory".into(), format!("--filename={start}/")]))
        };
        let picked = match out {
            Ok(o) if o.status.success() => {
                let p = String::from_utf8_lossy(&o.stdout).trim().to_string();
                if p.is_empty() { Picked::Cancelled } else { Picked::Folder(p) }
            }
            Ok(_) => Picked::Cancelled,
            Err(_) => Picked::Unavailable,
        };
        let _ = tx.send(picked);
        ctx.request_repaint();
    });
    rx
}

/// tre-filemanager's folder picker (`--pick-folder`), when it's on PATH and has one. None: no such picker, or it
/// failed (no display…), so the next one is tried.
#[cfg(not(target_os = "macos"))]
fn tre_filemanager_pick(prompt: &str, start: &str) -> Option<Picked> {
    let path = std::env::var_os("PATH")?;
    let exe = std::env::split_paths(&path).map(|d| d.join("tre-filemanager")).find(|p| p.is_file())?;
    pick_with_tre_filemanager(&exe, prompt, start)
}

/// `exe --pick-folder`: it prints the folder chosen and exits 0, or exits 1 when cancelled. A build from before
/// the picker would take the flag for a folder to open and stay up as a File Manager window, so the binary is
/// looked through for the flag first (its `--help` text holds it; tre-filemanager's tests/cli.rs checks).
#[cfg(not(target_os = "macos"))]
fn pick_with_tre_filemanager(exe: &Path, prompt: &str, start: &str) -> Option<Picked> {
    const FLAG: &str = "--pick-folder";
    let file = std::fs::File::open(exe).ok()?;
    // SAFETY: read only; an update replaces the binary with a new file (install.sh renames over it)
    let map = unsafe { memmap2::Mmap::map(&file) }.ok()?;
    if !map.windows(FLAG.len()).any(|w| w == FLAG.as_bytes()) {
        return None;
    }
    drop(map);
    let out = std::process::Command::new(exe).args([FLAG, "--title", prompt, start]).output().ok()?;
    let printed = String::from_utf8_lossy(&out.stdout);
    let folder = printed.strip_suffix('\n').unwrap_or(&printed);
    match out.status.code() {
        Some(0) if !folder.is_empty() => Some(Picked::Folder(folder.to_string())),
        Some(1) => Some(Picked::Cancelled),
        _ => None,
    }
}

/// org.freedesktop.portal.FileChooser: the folder picker of whatever desktop runs, kdialog or zenity not needed
#[cfg(not(target_os = "macos"))]
mod portal {
    use super::Picked;
    use std::collections::HashMap;
    use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

    const DESKTOP: &str = "org.freedesktop.portal.Desktop";

    /// None when there is no portal to ask (or it failed before showing anything): the caller tries kdialog and zenity
    pub fn pick_folder(prompt: &str, start: &str) -> Option<Picked> {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let bus = zbus::blocking::Connection::session().ok()?;
        // the Request's path follows from our bus name and the token: listen on it before asking, or a fast
        // answer would come before the listener
        let token = format!("claude_sessions_{}_{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        let sender = bus.unique_name()?.as_str().trim_start_matches(':').replace('.', "_");
        let path = format!("/org/freedesktop/portal/desktop/request/{sender}/{token}");
        let proxy = |path: &str, iface: &'static str| {
            zbus::blocking::proxy::Builder::<zbus::blocking::Proxy>::new(&bus)
                .destination(DESKTOP)
                .and_then(|b| b.path(path.to_string()))
                .and_then(|b| b.interface(iface))
                .map(|b| b.cache_properties(zbus::proxy::CacheProperties::No))
                .and_then(|b| b.build())
                .ok()
        };
        let mut responses = proxy(&path, "org.freedesktop.portal.Request")?.receive_signal("Response").ok()?;
        let mut folder = start.as_bytes().to_vec();
        folder.push(0);
        let options: HashMap<&str, Value> = HashMap::from([
            ("handle_token", Value::from(token.as_str())),
            ("directory", Value::from(true)),
            ("modal", Value::from(true)),
            ("current_folder", Value::from(folder)),
        ]);
        let chooser = proxy("/org/freedesktop/portal/desktop", "org.freedesktop.portal.FileChooser")?;
        let _: OwnedObjectPath = chooser.call("OpenFile", &("", prompt, options)).ok()?;
        let (code, results): (u32, HashMap<String, OwnedValue>) = responses.next()?.body().deserialize().ok()?;
        match code {
            0 => {
                let uris: Vec<String> = results.get("uris").and_then(|v| v.try_clone().ok()).and_then(|v| v.try_into().ok()).unwrap_or_default();
                Some(uris.first().and_then(|u| file_path(u)).map_or(Picked::Cancelled, Picked::Folder))
            }
            1 => Some(Picked::Cancelled),
            _ => None,
        }
    }

    /// file:///home/me/My%20Folder → /home/me/My Folder
    pub(super) fn file_path(uri: &str) -> Option<String> {
        let rest = uri.strip_prefix("file://")?;
        let rest = &rest[rest.find('/')?..];
        let (mut out, b) = (Vec::with_capacity(rest.len()), rest.as_bytes());
        let mut i = 0;
        while i < b.len() {
            let hex = |c: u8| (c as char).to_digit(16);
            match (b[i], b.get(i + 1).copied().and_then(hex), b.get(i + 2).copied().and_then(hex)) {
                (b'%', Some(h), Some(l)) => {
                    out.push((h * 16 + l) as u8);
                    i += 3;
                }
                (c, ..) => {
                    out.push(c);
                    i += 1;
                }
            }
        }
        String::from_utf8(out).ok()
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn portal_uris_become_paths() {
            assert_eq!(super::file_path("file:///home/me/My%20Folder").as_deref(), Some("/home/me/My Folder"));
            assert_eq!(super::file_path("file:///home/me/D%E1%BB%B1%20%C3%A1n").as_deref(), Some("/home/me/Dự án"));
            assert_eq!(super::file_path("file://localhost/tmp/x").as_deref(), Some("/tmp/x"));
            assert_eq!(super::file_path("/tmp/x"), None);
        }

        /// tre-filemanager's picker: a folder (exit 0), cancelled (exit 1), or not asked at all when the binary
        /// has no `--pick-folder` (an older build would open a File Manager window instead).
        #[test]
        fn tre_filemanager_picks_only_when_it_can() {
            use std::os::unix::fs::PermissionsExt;
            let dir = std::env::temp_dir().join(format!("csa-tre-pick-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let fake = |name: &str, body: &str| {
                let p = dir.join(name);
                std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
                std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
                p
            };
            let picks = |p: &std::path::Path| super::super::pick_with_tre_filemanager(p, "Pick", "/tmp");
            // the start folder is the last argument
            let chosen = fake("chosen", r#"[ "$1" = --pick-folder ] && [ "$4" = /tmp ] && echo "/home/me/Dự án " && exit 0; exit 2"#);
            assert!(matches!(picks(&chosen), Some(super::Picked::Folder(f)) if f == "/home/me/Dự án "));
            assert!(matches!(picks(&fake("cancelled", "# --pick-folder\nexit 1")), Some(super::Picked::Cancelled)));
            assert!(picks(&fake("failed", "# --pick-folder\nexit 2")).is_none(), "a failure goes on to the next picker");
            assert!(picks(&fake("old", "echo /home/me; exit 0")).is_none(), "no picker in it: not run");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}
