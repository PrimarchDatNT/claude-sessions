//! The processes in the terminal, and programs started from the app.

/// Children are listed per thread (/proc/PID/task/TID/children) and fish is multi-threaded: read them all.
#[cfg(not(target_os = "macos"))]
pub(super) fn child_named(pid: u32, name: &str) -> bool {
    let Ok(tasks) = std::fs::read_dir(format!("/proc/{pid}/task")) else { return false };
    tasks.flatten().any(|task| {
        std::fs::read_to_string(task.path().join("children")).is_ok_and(|list| {
            list.split_whitespace().any(|c| std::fs::read_to_string(format!("/proc/{c}/comm")).is_ok_and(|n| n.trim_end() == name))
        })
    })
}

/// macOS: libproc lists a process's children and names them.
#[cfg(target_os = "macos")]
pub(super) fn child_named(pid: u32, name: &str) -> bool {
    cs::macos::children(pid as libc::pid_t)
        .into_iter()
        .any(|c| cs::macos::name(c).as_deref() == Some(name) || cs::macos::arg0_name(c).as_deref() == Some(name))
}

/// The process group in the foreground of `pid`'s terminal, by its leader, unless it is `pid`'s own (the shell waits at
/// its prompt).
pub(super) fn foreground(pid: u32) -> Option<u32> {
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

#[cfg(test)]
mod process_tests {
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
