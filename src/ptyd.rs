//! The PTY keeper (`claude-sessions ptyd`): a small background process that starts each tab's program on a
//! PTY and keeps the PTY's master side open, so the sessions outlive the window: restarting the app for an
//! update, or a crash, no longer ends them. The app gets each master fd over a Unix socket (SCM_RIGHTS) and
//! reads, writes and resizes it itself as before, so no byte of output goes through the keeper. iTerm2's
//! session restoration works the same way.
//!
//! A session belongs to the app connection that spawned or adopted it. `Bye { keep: false }` (a normal quit)
//! hangs up its sessions, as closing the window always did; `keep: true` (Restart) or no Bye at all (a crash)
//! leaves them orphaned for the next app to adopt. Orphans nobody adopts within ORPHAN_GRACE are hung up. With
//! no session and no app left, the keeper exits.
//!
//! The keeper is the children's parent: it reaps them, and tells the app through each session's exit socket
//! (it writes the wait status there and closes it), so the app sees an exit without being the parent.
//!
//! On macOS a small process between them is the parent (`claude-sessions tab`, `run_tab`), one per tab, started by
//! launchd as a job: only a job gets a coalition of its own, and the Dock's Force Quit ends every process in the
//! coalition of the app it is asked for. In the keeper's, a hung program with a window started in one tab took
//! every tab with it.

use alacritty_terminal::event::{OnResize, WindowSize};
use alacritty_terminal::tty::{ChildEvent, EventedPty, EventedReadWrite};
use polling::{Event, PollMode, Poller};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::ffi::CString;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Bumped when a request or reply changes incompatibly; an app and a keeper that differ don't talk.
/// The protocol's version, one more for each request added. Requests and answers are only ever added (a new
/// field with `#[serde(default)]`), never changed or removed, so an app and a keeper from different builds keep
/// talking across updates: a keeper answers a request it doesn't know with Err, and the app sends a request only
/// to a keeper whose version has it. Breaking this would leave the next app unable to take its sessions back
/// (they'd run on unseen, and resuming them would start a second Claude on the same conversation).
/// 1: Hello Spawn Adopt Close Bye · 2: Claim
const VERSION: u32 = 2;
/// Orphaned sessions (their app quit by a crash or was killed, logged out…) are hung up after this long.
const ORPHAN_GRACE: Duration = Duration::from_secs(15 * 60);
/// With no session and no app connected for this long, the keeper exits.
const IDLE_EXIT: Duration = Duration::from_secs(10);
/// fds one message carries at most (a session: master + exit socket)
const MAX_FDS: usize = 4;

// alacritty's event loop polls with these keys (`tty::PTY_READ_WRITE_TOKEN`, `PTY_CHILD_EVENT_TOKEN`, which it
// doesn't export); `held_pty_reports_output_and_exit` fails if they change
const READ_WRITE_TOKEN: usize = 0;
const CHILD_EVENT_TOKEN: usize = 1;

/// The folder of the socket, the lock, the log and the screen snapshots: next to the hook events.
pub fn dir() -> PathBuf {
    match std::env::var_os("CSA_PTYD_DIR") {
        Some(d) => PathBuf::from(d),
        None => crate::hooks::events_path().parent().map(Path::to_path_buf).unwrap_or_else(std::env::temp_dir),
    }
}

#[derive(Serialize, Deserialize, Debug)]
#[serde(tag = "t")]
enum Req {
    Hello { version: u32 },
    Spawn { tab: u64, program: String, args: Vec<String>, cwd: String, env: Vec<(String, String)>, cols: u16, rows: u16 },
    /// the orphaned sessions become this connection's
    Adopt,
    /// hang up one session (its tab closed)
    Close { sid: u64 },
    /// the app is leaving: hang up its sessions, or keep them for the next app
    Bye { keep: bool },
    /// (2) these sessions are this connection's: the app held them on a connection that broke
    Claim { sids: Vec<u64> },
}

#[derive(Serialize, Deserialize, Debug)]
#[serde(tag = "t")]
enum Resp {
    Hello {
        version: u32,
        #[serde(default)]
        pid: u32,
    },
    /// fds: the PTY master, the exit socket
    Spawned { sid: u64, pid: u32 },
    /// one per adopted session, then Done; fds as Spawned
    Session { sid: u64, tab: u64, pid: u32 },
    Done,
    Ok,
    Err { msg: String },
}

// ---------------------------------------------------------------------------------------------------------
// messages: a 4-byte length, JSON, and fds sent along with the first byte

fn send(sock: &UnixStream, msg: &impl Serialize, fds: &[RawFd]) -> io::Result<()> {
    assert!(fds.len() <= MAX_FDS);
    let body = serde_json::to_vec(msg).map_err(io::Error::other)?;
    let mut buf = Vec::with_capacity(4 + body.len());
    buf.extend_from_slice(&(body.len() as u32).to_le_bytes());
    buf.extend_from_slice(&body);
    let sent = send_with_fds(sock.as_raw_fd(), &buf, fds)?;
    (&*sock).write_all(&buf[sent..])
}

fn send_with_fds(sock: RawFd, buf: &[u8], fds: &[RawFd]) -> io::Result<usize> {
    let size = std::mem::size_of_val(fds);
    // u64s: the control buffer must be aligned for cmsghdr
    let mut control = vec![0u64; (unsafe { libc::CMSG_SPACE(size as u32) } as usize).div_ceil(8)];
    let mut iov = libc::iovec { iov_base: buf.as_ptr() as *mut libc::c_void, iov_len: buf.len() };
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1 as _;
    if !fds.is_empty() {
        msg.msg_control = control.as_mut_ptr() as *mut libc::c_void;
        msg.msg_controllen = unsafe { libc::CMSG_SPACE(size as u32) } as _;
        unsafe {
            let c = libc::CMSG_FIRSTHDR(&msg);
            (*c).cmsg_level = libc::SOL_SOCKET;
            (*c).cmsg_type = libc::SCM_RIGHTS;
            (*c).cmsg_len = libc::CMSG_LEN(size as u32) as _;
            std::ptr::copy_nonoverlapping(fds.as_ptr(), libc::CMSG_DATA(c) as *mut RawFd, fds.len());
        }
    }
    loop {
        let n = unsafe { libc::sendmsg(sock, &msg, 0) };
        if n >= 0 {
            return Ok(n as usize);
        }
        let e = io::Error::last_os_error();
        if e.kind() != ErrorKind::Interrupted {
            return Err(e);
        }
    }
}

fn recv<T: DeserializeOwned>(sock: &UnixStream) -> io::Result<(T, Vec<OwnedFd>)> {
    let (body, fds) = recv_raw(sock)?;
    let msg = serde_json::from_slice(&body).map_err(|e| io::Error::new(ErrorKind::InvalidData, e))?;
    Ok((msg, fds))
}

/// One whole message, not parsed yet.
fn recv_raw(sock: &UnixStream) -> io::Result<(Vec<u8>, Vec<OwnedFd>)> {
    let mut head = [0u8; 4];
    let (n, fds) = recv_with_fds(sock.as_raw_fd(), &mut head)?;
    if n == 0 {
        return Err(ErrorKind::UnexpectedEof.into());
    }
    (&*sock).read_exact(&mut head[n..])?;
    let len = u32::from_le_bytes(head) as usize;
    if len > 1 << 24 {
        return Err(io::Error::new(ErrorKind::InvalidData, "message too long"));
    }
    let mut body = vec![0; len];
    (&*sock).read_exact(&mut body)?;
    Ok((body, fds))
}

fn recv_with_fds(sock: RawFd, buf: &mut [u8]) -> io::Result<(usize, Vec<OwnedFd>)> {
    let space = unsafe { libc::CMSG_SPACE((MAX_FDS * std::mem::size_of::<RawFd>()) as u32) } as usize;
    let mut control = vec![0u64; space.div_ceil(8)];
    let mut iov = libc::iovec { iov_base: buf.as_mut_ptr() as *mut libc::c_void, iov_len: buf.len() };
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1 as _;
    msg.msg_control = control.as_mut_ptr() as *mut libc::c_void;
    msg.msg_controllen = space as _;
    #[cfg(target_os = "linux")]
    let flags = libc::MSG_CMSG_CLOEXEC;
    #[cfg(not(target_os = "linux"))]
    let flags = 0;
    let n = loop {
        let n = unsafe { libc::recvmsg(sock, &mut msg, flags) };
        if n >= 0 {
            break n as usize;
        }
        let e = io::Error::last_os_error();
        if e.kind() != ErrorKind::Interrupted {
            return Err(e);
        }
    };
    let mut fds = vec![];
    unsafe {
        let mut c = libc::CMSG_FIRSTHDR(&msg);
        while !c.is_null() {
            if (*c).cmsg_level == libc::SOL_SOCKET && (*c).cmsg_type == libc::SCM_RIGHTS {
                let data = libc::CMSG_DATA(c) as *const RawFd;
                let count = ((*c).cmsg_len as usize - libc::CMSG_LEN(0) as usize) / std::mem::size_of::<RawFd>();
                for i in 0..count {
                    fds.push(OwnedFd::from_raw_fd(std::ptr::read_unaligned(data.add(i))));
                }
            }
            c = libc::CMSG_NXTHDR(&msg, c);
        }
    }
    #[cfg(not(target_os = "linux"))]
    for fd in &fds {
        unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) };
    }
    if msg.msg_flags & libc::MSG_CTRUNC != 0 {
        return Err(io::Error::other("fds cut off"));
    }
    Ok((n, fds))
}

fn set_nonblocking(fd: RawFd) {
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL, 0);
        libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
    }
}

// ---------------------------------------------------------------------------------------------------------
// the keeper

struct Session {
    tab: u64,
    pid: u32,
    /// None once the session was hung up (closed, quit): it is only waited for, no app takes it again, and with
    /// the app's copy gone the PTY is closed for good (the kernel hangs the terminal up, reads return EIO)
    master: Option<OwnedFd>,
    exit_r: OwnedFd,
    exit_w: UnixStream,
    /// the connection it belongs to; None: orphaned since the Instant
    owner: Option<u64>,
    orphaned: Option<Instant>,
    /// its program is a job's (macOS), not the keeper's child
    job: bool,
}

#[derive(Default)]
struct Keeper {
    sessions: HashMap<u64, Session>,
    next_sid: u64,
    next_conn: u64,
    conns: usize,
}

impl Keeper {
    fn orphan(&mut self, conn: u64) {
        for s in self.sessions.values_mut().filter(|s| s.owner == Some(conn)) {
            s.owner = None;
            s.orphaned = Some(Instant::now());
        }
    }

    /// The session's program ended: the app is told its wait status.
    fn ended(&mut self, sid: u64, status: i32) {
        if let Some(mut s) = self.sessions.remove(&sid) {
            let _ = s.exit_w.write_all(&status.to_le_bytes());
            log(&format!("session {sid} ended ({})", ExitStatus::from_raw(status)));
        }
    }
}

/// Hangs a session up as closing its terminal did when the app held the PTY: SIGHUP to the program and to the
/// terminal's foreground job (the shell's child that is running), which a closed terminal also signals; then
/// lets go of the master.
fn hang_up(s: &mut Session) {
    let fg = s.master.as_ref().map_or(-1, |m| unsafe { libc::tcgetpgrp(m.as_raw_fd()) });
    unsafe { libc::kill(s.pid as libc::pid_t, libc::SIGHUP) };
    if fg > 0 && fg != s.pid as libc::pid_t {
        unsafe { libc::kill(-fg, libc::SIGHUP) };
    }
    s.master = None;
}

fn log(line: &str) {
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(dir().join("ptyd.log")) {
        let _ = writeln!(f, "{} {line}", jiff::ZonedDateTime::now().strftime("%F %T"));
    }
}

/// The keeper's umask, for the programs that don't start as its children.
#[cfg(target_os = "macos")]
static UMASK: OnceLock<u32> = OnceLock::new();

/// `claude-sessions ptyd`. Started by the app (`Client::connect`); returns at once when a keeper already runs.
pub fn run_daemon() {
    let dir = dir();
    if fs::create_dir_all(&dir).is_err() || !private(&dir) {
        return;
    }
    // out of the app's way: not its child (the first process returns at once), in a session of its own
    if std::env::var_os("CSA_PTYD_FOREGROUND").is_none() {
        match unsafe { libc::fork() } {
            -1 => return,
            0 => unsafe {
                libc::setsid();
            },
            _ => return,
        }
    }
    let _ = std::env::set_current_dir("/");
    // only setting it reads it: now, while no other thread can create a file in between
    #[cfg(target_os = "macos")]
    let _ = UMASK.set(unsafe {
        let mask = libc::umask(0o077);
        libc::umask(mask);
        mask as u32
    });
    // one keeper: a second one finds the lock taken and leaves (after a moment: the one holding it may be
    // exiting just now)
    let Ok(lock) = File::create(dir.join("ptyd.lock")) else { return };
    let mut tries = 0;
    while unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        tries += 1;
        if tries > 40 {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    if fs::metadata(dir.join("ptyd.log")).is_ok_and(|m| m.len() > 1 << 20) {
        let _ = fs::remove_file(dir.join("ptyd.log"));
    }
    let path = dir.join("ptyd.sock");
    let _ = fs::remove_file(&path);
    let listener = match UnixListener::bind(&path) {
        Ok(l) => l,
        Err(e) => return log(&format!("bind {}: {e}", path.display())),
    };
    let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
    log(&format!("started, pid {}", std::process::id()));
    // ids no other keeper gave (one started before, or after this one ends): an app that held a session of a
    // keeper gone can't close or claim one of this keeper's by mistake
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    let keeper = Arc::new(Mutex::new(Keeper { next_sid: ms * 1000, ..Default::default() }));
    let (spawned_tx, spawned_rx) = channel::<()>();
    {
        let keeper = keeper.clone();
        std::thread::spawn(move || reap(keeper, spawned_rx));
    }
    {
        let keeper = keeper.clone();
        let path = path.clone();
        std::thread::spawn(move || housekeeping(keeper, path, lock));
    }
    for conn in listener.incoming() {
        let Ok(conn) = conn else { continue };
        let keeper = keeper.clone();
        let spawned = spawned_tx.clone();
        let id = {
            let mut k = keeper.lock().unwrap();
            k.conns += 1;
            k.next_conn += 1;
            k.next_conn
        };
        std::thread::spawn(move || {
            let bye = serve(&keeper, id, &conn, &spawned);
            let mut k = keeper.lock().unwrap();
            if !bye {
                k.orphan(id);
            }
            k.conns -= 1;
        });
    }
}

/// The folder is ours and only ours (another user could have made /tmp/claude-sessions first).
fn private(dir: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(m) = fs::metadata(dir) else { return false };
    if m.uid() != unsafe { libc::getuid() } {
        return false;
    }
    m.mode() & 0o077 == 0 || fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).is_ok()
}

/// Requests of one app connection; true when it said Bye (its sessions are taken care of).
fn serve(keeper: &Arc<Mutex<Keeper>>, conn: u64, sock: &UnixStream, spawned: &Sender<()>) -> bool {
    // an app that stops reading can't hold the keeper up (answers are sent under its lock)
    let _ = sock.set_write_timeout(Some(Duration::from_secs(3)));
    loop {
        let Ok((body, _)) = recv_raw(sock) else { return false };
        let req = match serde_json::from_slice::<Req>(&body) {
            Ok(r) => r,
            // from a newer app: say so and go on
            Err(e) => {
                if send(sock, &Resp::Err { msg: format!("unknown request: {e}") }, &[]).is_err() {
                    return false;
                }
                continue;
            }
        };
        let ok = match req {
            Req::Hello { version } => {
                if version != VERSION {
                    log(&format!("an app of protocol {version} (mine {VERSION})"));
                }
                send(sock, &Resp::Hello { version: VERSION, pid: std::process::id() }, &[])
            }
            Req::Spawn { tab, program, args, cwd, env, cols, rows } => {
                // under the lock: the reaper can't miss a child that exits at once
                let mut k = keeper.lock().unwrap();
                let sid = k.next_sid;
                k.next_sid += 1;
                match spawn_child(sid, Program { program: program.clone(), args, cwd, env, limits: vec![], umask: None }, cols, rows) {
                    Ok(Spawned { pid, master, exit_r, exit_w, job }) => {
                        let fds = [master.as_raw_fd(), exit_r.as_raw_fd()];
                        let r = send(sock, &Resp::Spawned { sid, pid }, &fds);
                        let s = Session { tab, pid, master: Some(master), exit_r, exit_w, owner: Some(conn), orphaned: None, job: job.is_some() };
                        k.sessions.insert(sid, s);
                        let _ = spawned.send(());
                        log(&format!("spawned session {sid} (tab {tab}), pid {pid}: {program}"));
                        // the app gave up waiting (it runs the tab itself) or is gone: kept as an orphan, this one
                        // would be a second claude on the same conversation
                        if let (Err(e), Some(s)) = (&r, k.sessions.get_mut(&sid)) {
                            log(&format!("session {sid}: the app didn't get the answer ({e}), hanging up"));
                            hang_up(s);
                        }
                        #[cfg(target_os = "macos")]
                        if let Some(job) = job {
                            watch_job(keeper.clone(), sid, job);
                        }
                        r
                    }
                    Err(e) => send(sock, &Resp::Err { msg: format!("{program}: {e}") }, &[]),
                }
            }
            Req::Adopt => {
                let mut k = keeper.lock().unwrap();
                let mut r = Ok(());
                for (&sid, s) in k.sessions.iter_mut().filter(|(_, s)| s.owner.is_none()) {
                    let Some(master) = &s.master else { continue };
                    let fds = [master.as_raw_fd(), s.exit_r.as_raw_fd()];
                    r = r.and_then(|_| send(sock, &Resp::Session { sid, tab: s.tab, pid: s.pid }, &fds));
                    if r.is_ok() {
                        s.owner = Some(conn);
                        s.orphaned = None;
                        log(&format!("session {sid} adopted"));
                    }
                }
                r.and_then(|_| send(sock, &Resp::Done, &[]))
            }
            Req::Close { sid } => {
                if let Some(s) = keeper.lock().unwrap().sessions.get_mut(&sid) {
                    hang_up(s);
                }
                send(sock, &Resp::Ok, &[])
            }
            Req::Claim { sids } => {
                let mut k = keeper.lock().unwrap();
                for sid in sids {
                    if let Some(s) = k.sessions.get_mut(&sid).filter(|s| s.master.is_some()) {
                        s.owner = Some(conn);
                        s.orphaned = None;
                        log(&format!("session {sid} claimed again"));
                    }
                }
                send(sock, &Resp::Ok, &[])
            }
            Req::Bye { keep } => {
                let mut k = keeper.lock().unwrap();
                if keep {
                    k.orphan(conn);
                } else {
                    for s in k.sessions.values_mut().filter(|s| s.owner == Some(conn)) {
                        hang_up(s);
                        s.owner = None;
                    }
                }
                log(if keep { "an app left, keeping its sessions" } else { "an app quit" });
                let _ = send(sock, &Resp::Ok, &[]);
                return true;
            }
        };
        if ok.is_err() {
            return false;
        }
    }
}

/// What a tab runs. Sent to the tab's process with the PTY's slave, so fields are only ever added, with
/// `#[serde(default)]`: a keeper starts the binary in place now, which may be a newer build.
#[derive(Serialize, Deserialize)]
struct Program {
    program: String,
    args: Vec<String>,
    cwd: String,
    env: Vec<(String, String)>,
    /// macOS: the keeper's resource limits (soft, hard), by RLIMIT_ number; launchd gives a job its own (256 open files)
    #[serde(default)]
    limits: Vec<(u64, u64)>,
    /// macOS: the keeper's umask; launchd gives a job its own
    #[serde(default)]
    umask: Option<u32>,
}

impl Program {
    /// Starts it on the PTY as alacritty does (its own session, the PTY as controlling terminal, default signal
    /// handlers).
    fn start(self, slave: OwnedFd) -> io::Result<Child> {
        let mut cmd = Command::new(self.program);
        cmd.args(self.args).env_clear().envs(self.env).env_remove("XDG_ACTIVATION_TOKEN").env_remove("DESKTOP_STARTUP_ID");
        cmd.stdin(slave.try_clone()?).stderr(slave.try_clone()?).stdout(slave.try_clone()?);
        let slave_fd = slave.as_raw_fd();
        let cwd = CString::new(self.cwd).ok();
        let limits = self.limits;
        let umask = self.umask;
        unsafe {
            cmd.pre_exec(move || {
                if libc::setsid() == -1 {
                    return Err(io::Error::last_os_error());
                }
                if let Some(cwd) = &cwd {
                    libc::chdir(cwd.as_ptr());
                }
                if libc::ioctl(slave_fd, libc::TIOCSCTTY as _, 0) != 0 {
                    return Err(io::Error::last_os_error());
                }
                if let Some(mask) = umask {
                    libc::umask(mask as libc::mode_t);
                }
                for (resource, &(soft, hard)) in limits.iter().enumerate() {
                    libc::setrlimit(resource as _, &libc::rlimit { rlim_cur: soft as _, rlim_max: hard as _ });
                }
                for sig in [libc::SIGCHLD, libc::SIGHUP, libc::SIGINT, libc::SIGQUIT, libc::SIGTERM, libc::SIGALRM] {
                    libc::signal(sig, libc::SIG_DFL);
                }
                Ok(())
            });
        }
        cmd.spawn()
    }
}

/// A new PTY of that size, UTF-8 input: the master, the slave.
fn open_pty(cols: u16, rows: u16) -> io::Result<(OwnedFd, OwnedFd)> {
    use rustix_openpty::rustix::termios::{self, InputModes, OptionalActions, Winsize};
    let ws = Winsize { ws_row: rows, ws_col: cols, ws_xpixel: 0, ws_ypixel: 0 };
    let pty = rustix_openpty::openpty(None, Some(&ws))?;
    if let Ok(mut t) = termios::tcgetattr(&pty.controller) {
        t.input_modes.set(InputModes::IUTF8, true);
        let _ = termios::tcsetattr(&pty.controller, OptionalActions::Now, &t);
    }
    Ok((pty.controller, pty.user))
}

/// A program the keeper started.
struct Spawned {
    pid: u32,
    master: OwnedFd,
    exit_r: OwnedFd,
    exit_w: UnixStream,
    /// macOS: the connection to the tab's process, which tells of the program's end; None: the keeper's own child
    job: Option<UnixStream>,
}

/// Starts `what` on a new PTY for session `sid`: on macOS in a job of its own, elsewhere (and when launchd takes no
/// job: no login session, launchctl failing) as the keeper's child.
fn spawn_child(sid: u64, what: Program, cols: u16, rows: u16) -> io::Result<Spawned> {
    let (master, slave) = open_pty(cols, rows)?;
    let (pid, job) = start(sid, what, slave)?;
    set_nonblocking(master.as_raw_fd());
    let (exit_w, exit_r) = UnixStream::pair()?;
    Ok(Spawned { pid, master, exit_r: exit_r.into(), exit_w, job })
}

#[cfg(not(target_os = "macos"))]
fn start(_sid: u64, what: Program, slave: OwnedFd) -> io::Result<(u32, Option<UnixStream>)> {
    Ok((what.start(slave)?.id(), None))
}

#[cfg(target_os = "macos")]
fn start(sid: u64, mut what: Program, slave: OwnedFd) -> io::Result<(u32, Option<UnixStream>)> {
    // one deadline for the whole start: the app waits ANSWER_WITHIN for the answer, then runs the tab itself
    let deadline = Instant::now() + job::START_WITHIN;
    let e = match job::connect(sid, deadline) {
        Ok(sock) => {
            what.limits = job::limits();
            what.umask = UMASK.get().copied();
            match send(&sock, &what, &[slave.as_raw_fd()]) {
                Ok(()) => {
                    drop(slave);
                    // on an error the caller drops the PTY's master, which hangs up what the job may have started
                    let pid = job::started(&sock, deadline).inspect_err(|_| job::unload(sid))?;
                    return Ok((pid, Some(sock)));
                }
                // it never got the whole program, so it can't have started it
                Err(e) => {
                    job::unload(sid);
                    e
                }
            }
        }
        Err(e) => e,
    };
    log(&format!("session {sid}: no job of its own ({e}), started in the keeper"));
    Ok((what.start(slave)?.id(), None))
}

/// macOS: a tab's program in a launchd job.
#[cfg(target_os = "macos")]
mod job {
    use super::*;

    /// How long a job may take to start and to start its program (7 ms on an idle Mac mini). The app waits 3 s
    /// for its answer.
    pub const START_WITHIN: Duration = Duration::from_millis(2500);
    /// Where the job finds the keeper's socket.
    const SOCK: &str = "CSA_TAB_SOCK";
    /// What starts `run_tab`: this binary, or the tests' (`tests::job_exe`).
    #[cfg(not(test))]
    const ARGS: &[&str] = &["tab"];
    #[cfg(not(test))]
    use std::env::current_exe as exe;
    #[cfg(test)]
    use super::tests::{JOB_ARGS as ARGS, job_exe as exe};

    /// What the tab's process tells the keeper.
    #[derive(Serialize, Deserialize)]
    #[serde(tag = "t")]
    pub enum Told {
        Started { pid: u32 },
        Failed { msg: String },
        /// the program's wait status
        Ended { status: i32 },
    }

    /// With the keeper's pid: two keepers (a second app beside the first, the tests) may count from the same start.
    fn label(sid: u64) -> String {
        format!("local.claude-sessions.tab.{}.{sid}", std::process::id())
    }

    fn domain() -> String {
        format!("gui/{}", unsafe { libc::getuid() })
    }

    /// Something to read (or an end) on `fd` before `deadline`.
    fn ready(fd: RawFd, deadline: Instant) -> io::Result<()> {
        loop {
            let left = deadline.saturating_duration_since(Instant::now()).as_millis() as libc::c_int;
            let mut p = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
            match unsafe { libc::poll(&mut p, 1, left) } {
                0 => return Err(io::Error::new(ErrorKind::TimedOut, "launchd took too long")),
                n if n > 0 => return Ok(()),
                _ if io::Error::last_os_error().kind() == ErrorKind::Interrupted => {}
                _ => return Err(io::Error::last_os_error()),
            }
        }
    }

    /// Starts the job of session `sid`; the connection to its process.
    pub fn connect(sid: u64, deadline: Instant) -> io::Result<UnixStream> {
        // short names: a socket's path holds at most 103 bytes
        let (path, plist) = (dir().join(format!("t{}", sid % 100_000)), dir().join(format!("t{}.plist", sid % 100_000)));
        let _ = fs::remove_file(&path);
        let r = connect_at(sid, &path, &plist, deadline);
        let _ = fs::remove_file(&path);
        let _ = fs::remove_file(&plist);
        if r.is_err() {
            unload(sid); // it may be loaded, or about to be
        }
        r
    }

    fn connect_at(sid: u64, path: &Path, plist: &Path, deadline: Instant) -> io::Result<UnixStream> {
        let listener = UnixListener::bind(path)?;
        fs::write(plist, job_plist(sid, &exe()?, path))?;
        let mut launchctl = Command::new("launchctl")
            .args(["bootstrap", &domain()])
            .arg(plist)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()?;
        // its exit status goes to the keeper's reaper; what it says is about a failure
        let mut err = launchctl.stderr.take().ok_or(ErrorKind::BrokenPipe)?;
        let mut said = vec![];
        loop {
            ready(err.as_raw_fd(), deadline)?;
            let mut buf = [0u8; 512];
            match err.read(&mut buf)? {
                0 => break,
                n => said.extend_from_slice(&buf[..n]),
            }
        }
        if !said.is_empty() {
            return Err(io::Error::other(String::from_utf8_lossy(&said).trim().to_string()));
        }
        ready(listener.as_raw_fd(), deadline)?;
        let (sock, _) = listener.accept()?;
        sock.set_nonblocking(false)?;
        // what is left of the time (a timeout of zero is an error)
        let left = deadline.saturating_duration_since(Instant::now()).max(Duration::from_millis(1));
        sock.set_read_timeout(Some(left))?;
        sock.set_write_timeout(Some(left))?;
        Ok(sock)
    }

    /// The pid of the program the job was sent, once it says it started it.
    pub fn started(sock: &UnixStream, deadline: Instant) -> io::Result<u32> {
        ready(sock.as_raw_fd(), deadline)?;
        match recv(sock)?.0 {
            Told::Started { pid } => {
                sock.set_read_timeout(None)?; // the next word is the program's end
                Ok(pid)
            }
            Told::Failed { msg } => Err(io::Error::other(msg)),
            Told::Ended { .. } => Err(ErrorKind::InvalidData.into()),
        }
    }

    /// Interactive: launchd slows the CPU and disk of a job of the standard kind. AbandonProcessGroup: what a tab
    /// leaves running in the background goes on after it, as in any terminal.
    fn job_plist(sid: u64, exe: &Path, sock: &Path) -> String {
        let xml = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
        let args: String =
            [&*exe.to_string_lossy()].iter().chain(ARGS).map(|a| format!("<string>{}</string>", xml(a))).collect();
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>Label</key><string>{}</string>
<key>ProgramArguments</key><array>{args}</array>
<key>EnvironmentVariables</key><dict><key>{SOCK}</key><string>{}</string></dict>
<key>RunAtLoad</key><true/>
<key>ProcessType</key><string>Interactive</string>
<key>AbandonProcessGroup</key><true/>
</dict></plist>
"#,
            label(sid),
            xml(&sock.to_string_lossy())
        )
    }

    /// This process's resource limits, by RLIMIT_ number.
    pub fn limits() -> Vec<(u64, u64)> {
        let get = |resource| {
            let mut l = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
            (unsafe { libc::getrlimit(resource, &mut l) } == 0).then_some((l.rlim_cur, l.rlim_max))
        };
        (0..=libc::RLIMIT_NOFILE).map_while(get).collect()
    }

    /// Takes the job of session `sid` out of launchd's list, where it stays after its process was killed.
    pub fn unload(sid: u64) {
        unload_label(&label(sid));
    }

    fn unload_label(label: &str) {
        let _ = Command::new("launchctl")
            .args(["bootout", &format!("{}/{label}", domain())])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn(); // not waited for: the keeper's reaper takes it, or this process is leaving
    }

    /// `claude-sessions tab`: the process of one tab's job. Starts the program the keeper sends, tells it the pid,
    /// waits, tells the wait status, and takes its own job out of launchd's list (launchd names it in
    /// XPC_SERVICE_NAME). Without a keeper it does the same: the program may run on in the app.
    pub fn run_tab() {
        host();
        if let Ok(label) = std::env::var("XPC_SERVICE_NAME") {
            unload_label(&label);
        }
    }

    fn host() {
        let Some(path) = std::env::var_os(SOCK) else { return };
        let Ok(sock) = UnixStream::connect(path) else { return };
        let Ok((what, fds)) = recv::<Program>(&sock) else { return };
        let Some(slave) = fds.into_iter().next() else { return };
        match what.start(slave) {
            Ok(mut child) => {
                let _ = send(&sock, &Told::Started { pid: child.id() }, &[]);
                if let Ok(status) = child.wait() {
                    let _ = send(&sock, &Told::Ended { status: status.into_raw() }, &[]);
                }
            }
            Err(e) => {
                let _ = send(&sock, &Told::Failed { msg: e.to_string() }, &[]);
            }
        }
    }
}

/// `claude-sessions tab`, see `job::run_tab`.
pub fn run_tab() {
    #[cfg(target_os = "macos")]
    job::run_tab();
}

/// Waits for the end of a program in a job of its own, as `reap` does for the keeper's children.
#[cfg(target_os = "macos")]
fn watch_job(keeper: Arc<Mutex<Keeper>>, sid: u64, sock: UnixStream) {
    std::thread::spawn(move || {
        let told = recv::<job::Told>(&sock);
        let mut k = keeper.lock().unwrap();
        if let Ok((job::Told::Ended { status }, _)) = told {
            k.ended(sid, status);
        } else {
            // the tab's process was killed, with its coalition or alone: nobody can wait for the program any more
            if let Some(s) = k.sessions.get_mut(&sid) {
                hang_up(s);
            }
            k.ended(sid, libc::SIGKILL);
            drop(k);
            job::unload(sid); // it couldn't itself
        }
    });
}

/// Reaps the children; for each, its wait status into the exit socket, then the session is gone.
fn reap(keeper: Arc<Mutex<Keeper>>, spawned: Receiver<()>) {
    loop {
        let mut status = 0;
        let pid = unsafe { libc::waitpid(-1, &mut status, 0) };
        if pid > 0 {
            let mut k = keeper.lock().unwrap();
            if let Some(sid) = k.sessions.iter().find(|(_, s)| !s.job && s.pid == pid as u32).map(|(&sid, _)| sid) {
                k.ended(sid, status);
            }
            continue;
        }
        if io::Error::last_os_error().raw_os_error() == Some(libc::ECHILD) {
            // no child yet: wait for a spawn
            let _ = spawned.recv_timeout(Duration::from_secs(5));
        }
    }
}

/// Hangs up orphans past the grace; leaves when nothing is left to keep.
fn housekeeping(keeper: Arc<Mutex<Keeper>>, path: PathBuf, _lock: File) {
    let mut idle_since: Option<Instant> = None;
    loop {
        std::thread::sleep(Duration::from_secs(2));
        let mut k = keeper.lock().unwrap();
        for (sid, s) in k.sessions.iter_mut() {
            if s.master.is_some() && s.orphaned.is_some_and(|t| t.elapsed() > ORPHAN_GRACE) {
                log(&format!("session {sid}: nobody adopted it, hanging up"));
                hang_up(s);
            }
        }
        if k.sessions.is_empty() && k.conns == 0 {
            let since = *idle_since.get_or_insert_with(Instant::now);
            if since.elapsed() > IDLE_EXIT {
                let _ = fs::remove_file(&path);
                log("nothing to keep, exiting");
                std::process::exit(0);
            }
        } else {
            idle_since = None;
        }
    }
}

// ---------------------------------------------------------------------------------------------------------
// the app's side

/// A PTY whose child the keeper started: the app reads, writes and resizes the master, and learns of the
/// child's exit from the exit socket. Dropping it closes the app's copies only: the child goes on (a tab is
/// ended by `Client::close`, a quit by `finish`).
pub struct HeldPty {
    pub pid: u32,
    file: File,
    /// what tells of the child's exit: the exit socket, or (Linux) a pidfd once the keeper is gone
    exit: File,
    keeper_gone: bool,
    poll: Option<Arc<Poller>>,
}

impl HeldPty {
    fn new(pid: u32, master: OwnedFd, exit: OwnedFd) -> Self {
        set_nonblocking(master.as_raw_fd());
        set_nonblocking(exit.as_raw_fd());
        Self { pid, file: File::from(master), exit: File::from(exit), keeper_gone: false, poll: None }
    }

    /// The keeper went away (killed, crashed) while the program may well run on, still drawing in the tab:
    /// watch the program by a pidfd instead. False where there are none (macOS): the tab ends.
    fn watch_without_keeper(&mut self) -> bool {
        #[cfg(target_os = "linux")]
        {
            let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, self.pid as libc::pid_t, 0) };
            let Some(poll) = self.poll.clone() else { return false };
            if fd < 0 {
                return false;
            }
            let pidfd = unsafe { File::from_raw_fd(fd as RawFd) };
            if poll.delete(&self.exit).is_err() || unsafe { poll.add_with_mode(&pidfd, Event::readable(CHILD_EVENT_TOKEN), PollMode::Level) }.is_err() {
                return false;
            }
            self.exit = pidfd;
            self.keeper_gone = true;
            true
        }
        #[cfg(not(target_os = "linux"))]
        false
    }

    /// The program ended (its pidfd is readable).
    fn ended(&self) -> bool {
        let mut p = libc::pollfd { fd: self.exit.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        (unsafe { libc::poll(&mut p, 1, 0) }) > 0
    }

    /// The PTY's size now (rows, columns).
    pub fn size(&self) -> Option<(u16, u16)> {
        let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
        let r = unsafe { libc::ioctl(self.file.as_raw_fd(), libc::TIOCGWINSZ as _, &mut ws) };
        (r == 0 && ws.ws_row > 0 && ws.ws_col > 0).then_some((ws.ws_row, ws.ws_col))
    }

    pub fn set_size(&self, rows: u16, cols: u16) {
        let ws = libc::winsize { ws_row: rows, ws_col: cols, ws_xpixel: 0, ws_ypixel: 0 };
        unsafe { libc::ioctl(self.file.as_raw_fd(), libc::TIOCSWINSZ as _, &ws) };
    }
}

impl EventedReadWrite for HeldPty {
    type Reader = File;
    type Writer = File;

    unsafe fn register(&mut self, poll: &Arc<Poller>, mut interest: Event, mode: PollMode) -> io::Result<()> {
        interest.key = READ_WRITE_TOKEN;
        self.poll = Some(poll.clone());
        unsafe {
            poll.add_with_mode(&self.file, interest, mode)?;
            poll.add_with_mode(&self.exit, Event::readable(CHILD_EVENT_TOKEN), PollMode::Level)
        }
    }

    fn reregister(&mut self, poll: &Arc<Poller>, mut interest: Event, mode: PollMode) -> io::Result<()> {
        interest.key = READ_WRITE_TOKEN;
        poll.modify_with_mode(&self.file, interest, mode)?;
        poll.modify_with_mode(&self.exit, Event::readable(CHILD_EVENT_TOKEN), PollMode::Level)
    }

    fn deregister(&mut self, poll: &Arc<Poller>) -> io::Result<()> {
        self.poll = None;
        poll.delete(&self.file)?;
        poll.delete(&self.exit)
    }

    fn reader(&mut self) -> &mut File {
        &mut self.file
    }

    fn writer(&mut self) -> &mut File {
        &mut self.file
    }
}

impl EventedPty for HeldPty {
    fn next_child_event(&mut self) -> Option<ChildEvent> {
        if self.keeper_gone {
            return self.ended().then_some(ChildEvent::Exited(None));
        }
        let mut b = [0u8; 4];
        match self.exit.read(&mut b) {
            Err(e) if e.kind() == ErrorKind::WouldBlock || e.kind() == ErrorKind::Interrupted => None,
            Ok(4) => Some(ChildEvent::Exited(Some(ExitStatus::from_raw(i32::from_le_bytes(b))))),
            // closed without a status: the keeper went away
            _ if self.watch_without_keeper() => self.ended().then_some(ChildEvent::Exited(None)),
            _ => Some(ChildEvent::Exited(None)),
        }
    }
}

impl OnResize for HeldPty {
    fn on_resize(&mut self, ws: WindowSize) {
        let ws = libc::winsize { ws_row: ws.num_lines, ws_col: ws.num_cols, ws_xpixel: ws.num_cols * ws.cell_width, ws_ypixel: ws.num_lines * ws.cell_height };
        unsafe { libc::ioctl(self.file.as_raw_fd(), libc::TIOCSWINSZ as _, &ws) };
    }
}

/// A session handed over by the keeper at start-up.
pub struct Adopted {
    pub sid: u64,
    pub tab: u64,
    pub pty: HeldPty,
}

/// The app's connection to the keeper. One that broke (the keeper died, was killed) is made again on the next
/// request, starting a new keeper if need be, and the sessions the app holds are claimed on it; a keeper that
/// doesn't answer in time is left alone for a while (the app then runs new tabs itself) instead of freezing the
/// window.
pub struct Client {
    path: PathBuf,
    /// start a keeper when none answers (not in tests: theirs is a test process)
    can_start: bool,
    answer_within: Duration,
    conn: Mutex<Conn>,
    /// the keeper's pid
    pid: AtomicU32,
    /// the sessions this app holds (spawned or adopted, not closed)
    held: Mutex<HashSet<u64>>,
}

#[derive(Default)]
struct Conn {
    sock: Option<UnixStream>,
    /// the keeper's protocol version
    version: u32,
    /// it didn't answer in time: not asked again before then
    quiet_until: Option<Instant>,
}

/// How long the window waits on the keeper at most.
const ANSWER_WITHIN: Duration = Duration::from_secs(3);
/// After it didn't answer, how long the app leaves it alone.
const QUIET_FOR: Duration = Duration::from_secs(60);

static CLIENT: OnceLock<Option<Client>> = OnceLock::new();
/// set by the app before it closes to restart: the sessions are kept and the new binary runs (`finish`)
pub static RESTART: AtomicBool = AtomicBool::new(false);
static EXE: OnceLock<Option<(PathBuf, (u64, i64))>> = OnceLock::new();

/// The keeper, connecting (and starting it) on the first call. None when it can't be had: tabs then run inside
/// the app as before.
pub fn client() -> Option<&'static Client> {
    CLIENT
        .get_or_init(|| {
            let c = Client::new(dir().join("ptyd.sock"), true, ANSWER_WITHIN);
            match c.connect_now(true) {
                Ok(()) => Some(c),
                Err(e) => {
                    eprintln!("claude-sessions: no PTY keeper ({e}); tabs end with the app");
                    None
                }
            }
        })
        .as_ref()
}

/// The keeper only if `client()` already connected.
fn connected() -> Option<&'static Client> {
    CLIENT.get().and_then(Option::as_ref)
}

fn timed_out(e: &io::Error) -> bool {
    matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)
}

fn unexpected(r: Resp) -> io::Error {
    match r {
        Resp::Err { msg } => io::Error::other(msg),
        r => io::Error::other(format!("unexpected {r:?}")),
    }
}

/// Runs `exe ptyd`; its first process forks the keeper and returns at once. On Linux through `scope`
/// (systemd-run), in a scope of the user's systemd: in the login session's own, a logout that ends what the
/// session left running (TRE, logind's KillUserProcesses) took the keeper and every tab. OOMPolicy: by default a
/// process killed for memory takes its whole scope with it, so one tab's would end them all. No systemd there, one
/// before 253, or no answer: in the session, as before, and why is returned.
fn run_keeper(exe: &Path, scope: &str) -> io::Result<Option<String>> {
    let spawn = |mut cmd: Command| {
        cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
        cmd.spawn()
    };
    let mut why = None;
    if cfg!(target_os = "linux") {
        let mut cmd = Command::new(scope);
        cmd.args(["--user", "--scope", "--quiet", "--collect", "--description=claude-sessions PTY keeper", "-p", "OOMPolicy=continue", "--"]);
        cmd.arg(exe).arg("ptyd");
        why = match spawn(cmd).and_then(|child| wait_within(child, Duration::from_secs(2))) {
            Ok(s) if s.success() => return Ok(None),
            Ok(s) => Some(s.to_string()),
            Err(e) => Some(e.to_string()),
        };
    }
    let mut cmd = Command::new(exe);
    cmd.arg("ptyd");
    spawn(cmd)?.wait()?;
    Ok(why)
}

/// Waits for `child` to end, at most `d`; then it is killed.
fn wait_within(mut child: Child, d: Duration) -> io::Result<ExitStatus> {
    let deadline = Instant::now() + d;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(ErrorKind::TimedOut.into());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

impl Client {
    fn new(path: PathBuf, can_start: bool, answer_within: Duration) -> Self {
        Client { path, can_start, answer_within, conn: Mutex::default(), pid: AtomicU32::new(0), held: Mutex::default() }
    }

    /// The keeper's pid (0 before it answered).
    pub fn pid(&self) -> u32 {
        self.pid.load(Ordering::Relaxed)
    }

    /// A connection that said Hello: (socket, the keeper's version, its pid).
    fn open(&self, start: bool) -> io::Result<(UnixStream, u32, u32)> {
        let sock = match UnixStream::connect(&self.path) {
            Ok(s) => s,
            Err(e) if !(start && self.can_start) => return Err(e),
            Err(_) => {
                // the binary this app started from: after an update the new one, never the "(deleted)" old path
                let exe = EXE.get().and_then(Option::as_ref).map(|(p, _)| p.clone()).map_or_else(std::env::current_exe, Ok)?;
                if let Some(why) = run_keeper(&exe, "systemd-run")? {
                    log(&format!("no systemd scope ({why}): the keeper stays in the login session and may end with it"));
                }
                let deadline = Instant::now() + Duration::from_secs(3);
                loop {
                    match UnixStream::connect(&self.path) {
                        Ok(s) => break s,
                        Err(e) if Instant::now() > deadline => return Err(e),
                        Err(_) => std::thread::sleep(Duration::from_millis(20)),
                    }
                }
            }
        };
        sock.set_read_timeout(Some(self.answer_within))?;
        sock.set_write_timeout(Some(self.answer_within))?;
        send(&sock, &Req::Hello { version: VERSION }, &[])?;
        match recv(&sock)? {
            (Resp::Hello { version, pid }, _) => Ok((sock, version, pid)),
            (r, _) => Err(unexpected(r)),
        }
    }

    /// Sends `req` and reads its answer with `read`, connecting first if there's no connection (starting a keeper
    /// when `start`). A connection that turns out broken is made once more and the request sent again.
    /// Connects now if there's no connection yet (the Hello is part of it).
    fn connect_now(&self, start: bool) -> io::Result<()> {
        let mut c = self.conn.lock().unwrap();
        self.ensure(&mut c, start)
    }

    /// A connection in `c`: the one there, or a new one (with the app's sessions claimed on it). Not while the
    /// keeper is left alone for not answering.
    fn ensure(&self, c: &mut Conn, start: bool) -> io::Result<()> {
        if c.quiet_until.is_some_and(|t| Instant::now() < t) {
            return Err(io::Error::new(ErrorKind::TimedOut, "the PTY keeper didn't answer a moment ago"));
        }
        c.quiet_until = None;
        if c.sock.is_some() {
            return Ok(());
        }
        let (sock, version, pid) = match self.open(start) {
            Ok(o) => o,
            Err(e) => {
                if timed_out(&e) {
                    c.quiet_until = Some(Instant::now() + QUIET_FOR);
                }
                return Err(e);
            }
        };
        // the sessions this app held on a connection that broke stay its own (if this keeper has them)
        let held: Vec<u64> = self.held.lock().unwrap().iter().copied().collect();
        if !held.is_empty() && version >= 2 {
            send(&sock, &Req::Claim { sids: held }, &[]).and_then(|_| recv::<Resp>(&sock))?;
        }
        if self.pid() != 0 && self.pid() != pid {
            eprintln!("claude-sessions: connected to a new PTY keeper (pid {pid})");
        }
        self.pid.store(pid, Ordering::Relaxed);
        c.version = version;
        c.sock = Some(sock);
        Ok(())
    }

    fn exchange<R>(&self, req: &Req, start: bool, mut read: impl FnMut(&UnixStream) -> io::Result<R>) -> io::Result<R> {
        let mut c = self.conn.lock().unwrap();
        let mut tries = 0;
        loop {
            tries += 1;
            self.ensure(&mut c, start)?;
            let sock = c.sock.as_ref().unwrap();
            match send(sock, req, &[]).and_then(|_| read(sock)) {
                Ok(r) => return Ok(r),
                Err(e) => {
                    // an answer still on its way must not be read as the next request's
                    c.sock = None;
                    if timed_out(&e) {
                        eprintln!("claude-sessions: the PTY keeper didn't answer; new tabs run in the app for a while");
                        c.quiet_until = Some(Instant::now() + QUIET_FOR);
                        return Err(e);
                    }
                    if tries == 2 {
                        return Err(e);
                    }
                }
            }
        }
    }

    fn request(&self, req: &Req, start: bool) -> io::Result<(Resp, Vec<OwnedFd>)> {
        self.exchange(req, start, recv)
    }

    /// Starts `program` in a new session; returns its id and its PTY. `env`: the whole environment.
    pub fn spawn(&self, tab: u64, program: &str, args: &[String], cwd: &str, env: Vec<(String, String)>, size: (u16, u16)) -> io::Result<(u64, HeldPty)> {
        let req = Req::Spawn { tab, program: program.into(), args: args.to_vec(), cwd: cwd.into(), env, cols: size.0, rows: size.1 };
        match self.request(&req, true)? {
            (Resp::Spawned { sid, pid }, fds) => {
                let [master, exit]: [OwnedFd; 2] = fds.try_into().map_err(|_| io::Error::other("fds missing"))?;
                self.held.lock().unwrap().insert(sid);
                Ok((sid, HeldPty::new(pid, master, exit)))
            }
            (r, _) => Err(unexpected(r)),
        }
    }

    /// The sessions a previous app left (a restart, a crash), now this app's.
    pub fn adopt(&self) -> io::Result<Vec<Adopted>> {
        let out = self.exchange(&Req::Adopt, true, |sock| {
            let mut out = vec![];
            loop {
                match recv(sock)? {
                    (Resp::Session { sid, tab, pid }, fds) => {
                        if let Ok([master, exit]) = <[OwnedFd; 2]>::try_from(fds) {
                            out.push(Adopted { sid, tab, pty: HeldPty::new(pid, master, exit) });
                        }
                    }
                    (Resp::Done, _) => return Ok(out),
                    (r, _) => return Err(unexpected(r)),
                }
            }
        })?;
        self.held.lock().unwrap().extend(out.iter().map(|a| a.sid));
        Ok(out)
    }

    /// Hangs up one session (its tab closed). With its keeper gone there's nothing to do: the app's copy of the
    /// PTY was the last, and closing it hangs the terminal up.
    pub fn close(&self, sid: u64) {
        self.held.lock().unwrap().remove(&sid);
        let _ = self.request(&Req::Close { sid }, false);
    }

    fn bye(&self, keep: bool) {
        let _ = self.request(&Req::Bye { keep }, false);
    }
}

/// Remembers the binary at start, to tell when a new build replaced it (`exe_changed`) and what to run then.
pub fn remember_exe() {
    EXE.get_or_init(|| {
        let path = std::env::current_exe().ok()?;
        Some((path.clone(), stamp(&path)?))
    });
}

fn stamp(path: &Path) -> Option<(u64, i64)> {
    use std::os::unix::fs::MetadataExt;
    let m = fs::metadata(path).ok()?;
    Some((m.ino(), m.mtime()))
}

/// A new build is in place of the running binary.
pub fn exe_changed() -> bool {
    let settled = |path: &Path| fs::metadata(path).and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|d| d > Duration::from_secs(2)));
    EXE.get().and_then(Option::as_ref).is_some_and(|(path, at)| stamp(path).is_some_and(|now| now != *at) && settled(path))
}

/// After the window closed: a quit hangs up the sessions; a restart keeps them and runs the new binary. `lost`:
/// the window ended by an error, its display gone (logged out, the compositor crashed). Nobody quit, so they are
/// kept for the next start.
pub fn finish(lost: bool) {
    let restart = RESTART.load(Ordering::Relaxed);
    if let Some(c) = connected() {
        c.bye(restart || lost);
    }
    if let Some((path, _)) = restart.then(|| EXE.get().and_then(Option::as_ref)).flatten() {
        let e = Command::new(path).args(std::env::args_os().skip(1)).exec();
        eprintln!("claude-sessions: couldn't restart: {e}");
    }
}

// ---------------------------------------------------------------------------------------------------------
// screen snapshots across a restart

/// What a tab was showing and doing, saved by the app that restarts and read back by the new one.
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Snapshot {
    pub cols: usize,
    pub lines: usize,
    pub title: String,
    /// the app's own state of the tab (Running, Waiting…, its background work), as JSON
    pub tab: serde_json::Value,
}

fn snap_dir() -> PathBuf {
    dir().join("snap")
}

pub fn save_snapshot(sid: u64, snap: &Snapshot, screen: &[u8]) {
    let d = snap_dir();
    let _ = fs::create_dir_all(&d);
    if let Ok(json) = serde_json::to_vec(snap) {
        let _ = fs::write(d.join(format!("{sid}.json")), json);
        let _ = fs::write(d.join(format!("{sid}.ansi")), screen);
    }
}

/// The snapshot of session `sid`, if the app before saved one.
pub fn load_snapshot(sid: u64) -> Option<(Snapshot, Vec<u8>)> {
    let d = snap_dir();
    let snap = serde_json::from_slice(&fs::read(d.join(format!("{sid}.json"))).ok()?).ok()?;
    Some((snap, fs::read(d.join(format!("{sid}.ansi"))).ok()?))
}

/// Once the sessions are adopted: the snapshots served their purpose.
pub fn clear_snapshots() {
    let _ = fs::remove_dir_all(snap_dir());
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use alacritty_terminal::event::{Event as TermEvent, EventListener};
    use alacritty_terminal::event_loop::EventLoop;
    use alacritty_terminal::sync::FairMutex;
    use alacritty_terminal::term::{Config, Term};

    #[test]
    fn fds_travel_with_their_message() {
        let (a, b) = UnixStream::pair().unwrap();
        let (mut w, r) = UnixStream::pair().unwrap();
        send(&a, &Resp::Spawned { sid: 7, pid: 42 }, &[r.as_raw_fd()]).unwrap();
        send(&a, &Resp::Done, &[]).unwrap();
        let (msg, fds) = recv::<Resp>(&b).unwrap();
        assert!(matches!(msg, Resp::Spawned { sid: 7, pid: 42 }));
        assert_eq!(fds.len(), 1);
        w.write_all(b"hi").unwrap();
        let mut got = [0u8; 2];
        File::from(fds.into_iter().next().unwrap()).read_exact(&mut got).unwrap();
        assert_eq!(&got, b"hi", "the fd received is the socket sent");
        let (msg, fds) = recv::<Resp>(&b).unwrap();
        assert!(matches!(msg, Resp::Done) && fds.is_empty());
    }

    #[derive(Clone)]
    struct Events(std::sync::mpsc::Sender<TermEvent>);
    impl EventListener for Events {
        fn send_event(&self, e: TermEvent) {
            let _ = self.0.send(e);
        }
    }

    /// Not a test: the keeper process of `held_pty_reports_output_and_exit`, run by it as
    /// `<test binary> --exact ptyd::tests::keeper_process --ignored` (a keeper inside the test process would reap
    /// the other tests' children).
    #[test]
    #[ignore]
    fn keeper_process() {
        if std::env::var_os("CSA_PTYD_DIR").is_some() {
            run_daemon();
        }
    }

    /// Not a test either: the process of a tab's job when the keeper is a test's.
    #[test]
    #[ignore]
    fn tab_process() {
        run_tab();
    }

    #[cfg(target_os = "macos")]
    pub(crate) const JOB_ARGS: &[&str] = &["--exact", "ptyd::tests::tab_process", "--ignored", "--nocapture"];

    /// The test binary, copied out of the clone for the tabs' jobs. A job is an app of its own to macOS: started from
    /// a clone in ~/Desktop or ~/Documents, it put "would like to access files in your Desktop folder" on the
    /// screen of whoever ran the tests, for every build, and waited for the answer.
    #[cfg(target_os = "macos")]
    pub(crate) fn job_exe() -> io::Result<PathBuf> {
        use std::os::unix::fs::MetadataExt;
        let exe = std::env::current_exe()?;
        let m = fs::metadata(&exe)?;
        let d = std::env::temp_dir().join("csa-ptyd-exe");
        let copy = d.join(format!("tab-{}-{}", m.ino(), m.mtime()));
        if !copy.exists() {
            fs::create_dir_all(&d)?;
            for old in fs::read_dir(&d)?.flatten() {
                // an earlier build's; another test's copy in the making is seconds old
                if old.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|e| e > Duration::from_secs(600))) {
                    let _ = fs::remove_file(old.path());
                }
            }
            let mine = d.join(format!("new-{}", std::process::id()));
            fs::copy(&exe, &mine)?; // a clone on APFS: no space, no time
            fs::rename(&mine, &copy)?;
        }
        Ok(copy)
    }

    /// A keeper in a folder of its own, in a process of its own.
    /// A test's keeper process, killed when the test ends, passed or not (else it would outlive the run).
    pub(crate) struct TestKeeper(std::process::Child);

    impl TestKeeper {
        pub(crate) fn kill(&mut self) -> io::Result<()> {
            self.0.kill()
        }
        pub(crate) fn wait(&mut self) -> io::Result<ExitStatus> {
            self.0.wait()
        }
        fn id(&self) -> u32 {
            self.0.id()
        }
    }

    impl Drop for TestKeeper {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    pub(crate) fn start_keeper(tag: &str) -> (PathBuf, TestKeeper) {
        let d = std::env::temp_dir().join(format!("csa-ptyd-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let child = keeper_in(&d);
        (d, child)
    }

    fn keeper_in(d: &Path) -> TestKeeper {
        keeper_with(d, &[])
    }

    fn keeper_with(d: &Path, env: &[(&str, &str)]) -> TestKeeper {
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        // a umask of its own: launchd's is 022, what a job's program would get by itself
        unsafe {
            cmd.pre_exec(|| {
                libc::umask(0o027);
                Ok(())
            });
        }
        let child = cmd
            .args(["--exact", "ptyd::tests::keeper_process", "--ignored", "--nocapture"])
            .envs(env.iter().copied())
            .env("CSA_PTYD_DIR", d)
            .env("CSA_PTYD_FOREGROUND", "1")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        TestKeeper(child)
    }

    pub(crate) fn connect(d: &Path) -> Client {
        connect_within(d, Duration::from_secs(3))
    }

    fn connect_within(d: &Path, answer_within: Duration) -> Client {
        let c = Client::new(d.join("ptyd.sock"), false, answer_within);
        for _ in 0..500 {
            if c.connect_now(false).is_ok() {
                return c;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("no keeper at {}", d.display());
    }

    struct Size(usize, usize);
    impl alacritty_terminal::grid::Dimensions for Size {
        fn total_lines(&self) -> usize {
            self.1
        }
        fn screen_lines(&self) -> usize {
            self.1
        }
        fn columns(&self) -> usize {
            self.0
        }
    }

    fn screen(term: &FairMutex<Term<Events>>) -> String {
        use alacritty_terminal::grid::Dimensions;
        use alacritty_terminal::index::{Column, Line};
        let t = term.lock();
        let g = t.grid();
        (0..g.screen_lines()).map(|l| (0..g.columns()).map(|c| g[Line(l as i32)][Column(c)].c).collect::<String>() + "\n").collect()
    }

    fn sleeper(c: &Client) -> (u64, HeldPty) {
        let env: Vec<(String, String)> = std::env::vars().collect();
        c.spawn(1, "/bin/sleep", &["600".into()], "/", env, (80, 24)).unwrap()
    }

    /// The keeper killed: the next request finds the connection broken, connects to the keeper there now (a
    /// new one) and goes through. Its session ids are its own.
    #[test]
    fn a_dead_keepers_successor_is_used() {
        let (d, mut first) = start_keeper("successor");
        let app = connect(&d);
        let (sid1, _pty1) = sleeper(&app);
        first.kill().unwrap();
        first.wait().unwrap();
        let mut second = keeper_in(&d);
        std::thread::sleep(Duration::from_millis(300)); // it binds the socket
        let (sid2, _pty2) = sleeper(&app);
        assert_ne!(sid1, sid2);
        assert_eq!(app.pid(), second.id(), "the app knows the new keeper");
        app.bye(false);
        let _ = second.kill();
        let _ = second.wait();
        let _ = fs::remove_dir_all(&d);
    }

    /// A connection that broke while the keeper lives (it orphaned the app's sessions) is made again and the
    /// sessions claimed back: nobody else can adopt them, and they aren't hung up as orphans.
    #[test]
    fn a_new_connection_claims_the_apps_sessions() {
        let (d, mut keeper) = start_keeper("claim");
        let app = connect(&d);
        let (sid, _pty) = sleeper(&app);
        let _ = app.conn.lock().unwrap().sock.as_ref().unwrap().shutdown(std::net::Shutdown::Both);
        std::thread::sleep(Duration::from_millis(100)); // the keeper sees the connection end
        assert!(matches!(app.request(&Req::Hello { version: VERSION }, false), Ok((Resp::Hello { .. }, _))));
        let other = connect(&d);
        assert!(other.adopt().unwrap().is_empty(), "session {sid} wasn't claimed back");
        app.bye(false);
        let _ = keeper.kill();
        let _ = keeper.wait();
        let _ = fs::remove_dir_all(&d);
    }

    /// Connecting says Hello once, and asks nothing else.
    #[test]
    fn connecting_says_hello_once() {
        let d = std::env::temp_dir().join(format!("csa-ptyd-hello-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let listener = UnixListener::bind(d.join("ptyd.sock")).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let (sock, _) = listener.accept().unwrap();
            while let Ok((req, _)) = recv::<Req>(&sock) {
                let _ = tx.send(format!("{req:?}"));
                let _ = send(&sock, &Resp::Hello { version: VERSION, pid: 7 }, &[]);
            }
        });
        let app = Client::new(d.join("ptyd.sock"), false, Duration::from_secs(3));
        app.connect_now(false).unwrap();
        app.connect_now(false).unwrap(); // connected already: nothing sent
        std::thread::sleep(Duration::from_millis(100));
        let sent: Vec<String> = rx.try_iter().collect();
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert!(sent[0].starts_with("Hello"), "{sent:?}");
        assert_eq!(app.pid(), 7);
        let _ = fs::remove_dir_all(&d);
    }

    /// A keeper that doesn't answer costs the window one short wait, then nothing for a while.
    #[test]
    fn a_silent_keeper_is_left_alone() {
        let d = std::env::temp_dir().join(format!("csa-ptyd-silent-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let listener = UnixListener::bind(d.join("ptyd.sock")).unwrap();
        std::thread::spawn(move || {
            let held: Vec<UnixStream> = listener.incoming().filter_map(Result::ok).collect(); // accepts, never answers
            drop(held);
        });
        let app = Client::new(d.join("ptyd.sock"), false, Duration::from_millis(200));
        let t = Instant::now();
        let e = app.request(&Req::Hello { version: VERSION }, false).unwrap_err();
        assert!(timed_out(&e) && t.elapsed() < Duration::from_secs(2), "{e:?} after {:?}", t.elapsed());
        let t = Instant::now();
        assert!(app.request(&Req::Adopt, false).is_err());
        assert!(t.elapsed() < Duration::from_millis(50), "asked the silent keeper again");
        let _ = fs::remove_dir_all(&d);
    }

    /// A request from a newer app gets Err, and the connection goes on.
    #[test]
    fn an_unknown_request_is_answered_not_fatal() {
        let (d, mut keeper) = start_keeper("unknown");
        let app = connect(&d);
        let (sid, _pty) = sleeper(&app);
        let c = app.conn.lock().unwrap();
        let sock = c.sock.as_ref().unwrap();
        send(sock, &serde_json::json!({ "t": "FromTheFuture", "x": 1 }), &[]).unwrap();
        assert!(matches!(recv::<Resp>(sock).unwrap().0, Resp::Err { .. }));
        send(sock, &Req::Hello { version: VERSION }, &[]).unwrap();
        assert!(matches!(recv::<Resp>(sock).unwrap().0, Resp::Hello { .. }));
        drop(c);
        let other = connect(&d);
        assert!(other.adopt().unwrap().is_empty(), "session {sid} was orphaned by the unknown request");
        app.bye(false);
        let _ = keeper.kill();
        let _ = keeper.wait();
        let _ = fs::remove_dir_all(&d);
    }

    /// The app gave up on a Spawn (no answer in time: it runs the tab itself) or died before the answer: the
    /// program the keeper started is hung up, not kept for the next app. The app's end stops reading before it
    /// asks, so the answer fails however fast the keeper is.
    #[test]
    fn a_spawn_nobody_waits_for_is_hung_up() {
        let (d, keeper) = start_keeper("gone");
        let other = connect(&d);
        let sock = UnixStream::connect(d.join("ptyd.sock")).unwrap();
        sock.shutdown(std::net::Shutdown::Read).unwrap();
        let env: Vec<(String, String)> = std::env::vars().collect();
        let req = Req::Spawn { tab: 1, program: "/bin/sleep".into(), args: vec!["600".into()], cwd: "/".into(), env, cols: 80, rows: 24 };
        send(&sock, &req, &[]).unwrap();
        drop(sock);
        let deadline = Instant::now() + Duration::from_secs(10);
        let log = loop {
            let log = fs::read_to_string(d.join("ptyd.log")).unwrap_or_default();
            if log.contains(" ended (") {
                break log;
            }
            assert!(Instant::now() < deadline, "the program goes on: {log}");
            std::thread::sleep(Duration::from_millis(10));
        };
        assert!(log.contains("didn't get the answer") && log.contains("SIGHUP"), "{log}");
        assert!(other.adopt().unwrap().is_empty(), "left to be adopted");
        drop(keeper); // or it writes its log into the folder being removed
        let _ = fs::remove_dir_all(&d);
    }

    /// The umask sent with a program is the one it runs with (macOS: a job's would be launchd's).
    #[test]
    fn a_program_starts_with_the_umask_sent() {
        let (_master, slave) = open_pty(80, 24).unwrap();
        let out = std::env::temp_dir().join(format!("csa-ptyd-umask-{}", std::process::id()));
        let script = format!("umask > '{}'", out.display());
        let what = Program {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), script],
            cwd: "/".into(),
            env: vec![],
            limits: vec![],
            umask: Some(0o027),
        };
        assert!(what.start(slave).unwrap().wait().unwrap().success());
        let got = fs::read_to_string(&out).unwrap();
        let _ = fs::remove_file(&out);
        assert_eq!(u32::from_str_radix(got.trim(), 8), Ok(0o027), "{got:?}");
    }

    /// Logging out took the window's display, and the app then hung every tab up as if the person had quit.
    #[test]
    fn a_lost_display_keeps_the_sessions() {
        let (d, keeper) = start_keeper("lost");
        let app = connect(&d);
        let env: Vec<(String, String)> = std::env::vars().collect();
        let (sid, _pty) = app.spawn(1, "/bin/sh", &["-c".into(), "sleep 60".into()], "/", env, (80, 24)).unwrap();
        assert!(CLIENT.set(Some(app)).is_ok(), "only this test has a keeper for the whole process");
        finish(true);
        let next = connect(&d);
        assert_eq!(next.adopt().unwrap().iter().map(|a| a.sid).collect::<Vec<_>>(), [sid]);
        next.bye(false);
        drop(keeper); // or it writes its log into the folder being removed
        let _ = fs::remove_dir_all(&d);
    }

    /// In the login session's scope the keeper ended with the session. Where systemd-run can't make a scope, or
    /// doesn't answer, the keeper starts all the same.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_keeper_runs_outside_the_login_session() {
        let d = std::env::temp_dir().join(format!("csa-ptyd-scope-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let script = |name: &str, body: &str| {
            let p = d.join(name);
            fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
            fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
            p
        };
        let exe = script("keeper", "echo \"$1\" >\"${0%/*}/ran\"; cat /proc/self/cgroup >>\"${0%/*}/ran\"");
        let hung = script("hung", "exec sleep 60");
        let ran_by = |scope: &str| {
            let _ = fs::remove_file(d.join("ran"));
            let why = run_keeper(&exe, scope).unwrap();
            (fs::read_to_string(d.join("ran")).unwrap(), why)
        };
        let here = format!("ptyd\n{}", fs::read_to_string("/proc/self/cgroup").unwrap());
        for scope in ["false", "/no/such/systemd-run", hung.to_str().unwrap()] {
            let (ran, why) = ran_by(scope);
            assert!(ran == here && why.is_some(), "{scope}: {ran} {why:?}");
        }
        // a machine without a user's systemd (a container, CI) has no scope to give
        if Command::new("systemd-run").args(["--user", "--scope", "--quiet", "true"]).status().is_ok_and(|s| s.success()) {
            let (ran, why) = ran_by("systemd-run");
            assert!(ran.starts_with("ptyd\n") && ran.trim_end().ends_with(".scope") && ran != here && why.is_none(), "{ran} {why:?}");
        }
        let _ = fs::remove_dir_all(&d);
    }

    /// A normal quit (Bye without keep) hangs the sessions up, as closing the window always did.
    #[test]
    fn a_quit_hangs_up_the_sessions() {
        let (d, mut keeper) = start_keeper("quit");
        let app = connect(&d);
        let env: Vec<(String, String)> = std::env::vars().collect();
        // an interactive shell running a job that ignores the shell's own hangup (it gets one from the terminal)
        let pidfile = d.join("job.pid");
        let script = format!("sh -c 'echo $$ > {}; trap \"\" TERM; exec sleep 600'", pidfile.display());
        let (_, pty) = app.spawn(1, "/bin/sh", &["-i".into(), "-c".into(), script], "/", env, (80, 24)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !pidfile.exists() {
            assert!(Instant::now() < deadline, "the job didn't start");
            std::thread::sleep(Duration::from_millis(10));
        }
        std::thread::sleep(Duration::from_millis(50));
        let job: libc::pid_t = fs::read_to_string(&pidfile).unwrap().trim().parse().unwrap();
        let alive = |pid: libc::pid_t| unsafe { libc::kill(pid, 0) } == 0;
        let shell = pty.pid as libc::pid_t;
        assert!(alive(shell) && alive(job));
        app.bye(false);
        let deadline = Instant::now() + Duration::from_secs(5);
        while alive(shell) || alive(job) {
            assert!(Instant::now() < deadline, "still running after the quit: shell {} job {}", alive(shell), alive(job));
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = keeper.kill();
        let _ = keeper.wait();
        let _ = fs::remove_dir_all(&d);
    }

    /// The keeper killed under a running tab: the tab goes on (reads, writes) and still learns of the exit.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_dead_keeper_ends_no_tab() {
        let (d, mut keeper) = start_keeper("dead");
        let env: Vec<(String, String)> = std::env::vars().collect();
        let app = connect(&d);
        let (_, pty) = app.spawn(1, "/bin/sh", &["-c".into(), "printf ready; read x; printf \"got $x\"; exit 5".into()], "/", env, (80, 24)).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let term = Arc::new(FairMutex::new(Term::new(Config::default(), &Size(80, 24), Events(tx.clone()))));
        let ev = EventLoop::new(term.clone(), Events(tx), pty, true, false).unwrap();
        let sender = ev.channel();
        ev.spawn();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !screen(&term).contains("ready") {
            assert!(Instant::now() < deadline, "no output: {:?}", screen(&term));
            std::thread::sleep(Duration::from_millis(10));
        }
        keeper.kill().unwrap();
        keeper.wait().unwrap();
        std::thread::sleep(Duration::from_millis(100));
        assert!(!rx.try_iter().any(|e| matches!(e, TermEvent::Exit | TermEvent::ChildExit(_))), "the keeper's death ended the tab");
        let _ = sender.send(alacritty_terminal::event_loop::Msg::Input(b"hello\r".to_vec().into()));
        let exited = std::iter::from_fn(|| rx.recv_timeout(Duration::from_secs(5)).ok()).any(|e| matches!(e, TermEvent::Exit));
        assert!(exited, "the program's exit wasn't seen");
        assert!(screen(&term).contains("got hello"), "{:?}", screen(&term));
        let _ = fs::remove_dir_all(&d);
    }

    /// The coalition a process is in (macOS). The Dock's Force Quit ends the whole coalition of the app it is
    /// asked for, so what shares one dies together.
    #[cfg(target_os = "macos")]
    fn coalition(pid: u32) -> u64 {
        const PROC_PIDCOALITIONINFO: libc::c_int = 20; // proc_info_private.h: two ids (resource, jetsam) + reserved
        let mut info = [0u64; 5];
        let size = std::mem::size_of_val(&info) as libc::c_int;
        let n = unsafe { libc::proc_pidinfo(pid as libc::c_int, PROC_PIDCOALITIONINFO, 0, info.as_mut_ptr().cast(), size) };
        assert!(n > 0 && info[0] != 0, "no coalition of {pid}: {}", io::Error::last_os_error());
        info[0]
    }

    #[cfg(target_os = "macos")]
    fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !done() {
            assert!(Instant::now() < deadline, "{what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[cfg(target_os = "macos")]
    fn alive(pid: u32) -> bool {
        unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
    }

    #[cfg(target_os = "macos")]
    fn job_loaded(keeper: &TestKeeper, sid: u64) -> bool {
        let list = Command::new("launchctl").arg("list").output().unwrap();
        String::from_utf8_lossy(&list.stdout).contains(&format!("local.claude-sessions.tab.{}.{sid}", keeper.id()))
    }

    /// A program with a window started in one tab and force quit in the Dock took every tab, the keeper and what
    /// they ran with it (27-12-2026: a hung qlmanage).
    #[cfg(target_os = "macos")]
    #[test]
    fn each_tab_has_a_coalition_of_its_own() {
        let (d, keeper) = start_keeper("coalition");
        let app = connect(&d);
        let (_, one) = sleeper(&app);
        let (_, two) = sleeper(&app);
        let (k, a, b) = (coalition(keeper.id()), coalition(one.pid), coalition(two.pid));
        assert!(a != b && a != k && b != k, "keeper {k}, tabs {a} and {b}");
        app.bye(false);
        drop(keeper); // or it writes its log into the folder being removed
        let _ = fs::remove_dir_all(&d);
    }

    /// Everything of one tab's coalition killed: that tab ends and its job is gone, the other tab goes on.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_killed_coalition_ends_only_its_tab() {
        let (d, keeper) = start_keeper("killed");
        let app = connect(&d);
        let (sid, one) = sleeper(&app);
        let (_, two) = sleeper(&app);
        assert!(job_loaded(&keeper, sid));
        let mine = coalition(one.pid);
        // never the coalition this test runs in: it may hold the user's own sessions
        assert_ne!(mine, coalition(std::process::id()));
        let out = Command::new("ps").args(["-axo", "pid="]).output().unwrap();
        let pids = String::from_utf8_lossy(&out.stdout).lines().filter_map(|l| l.trim().parse::<libc::pid_t>().ok()).collect::<Vec<_>>();
        let of_tab: Vec<_> = pids
            .into_iter()
            .filter(|&p| {
                let mut info = [0u64; 5];
                (unsafe { libc::proc_pidinfo(p, 20, 0, info.as_mut_ptr().cast(), std::mem::size_of_val(&info) as libc::c_int) }) > 0 && info[0] == mine
            })
            .collect();
        assert!(of_tab.contains(&(one.pid as libc::pid_t)) && !of_tab.contains(&(two.pid as libc::pid_t)), "{of_tab:?}");
        for p in of_tab {
            unsafe { libc::kill(p, libc::SIGKILL) };
        }
        let mut status = vec![];
        one.exit.try_clone().unwrap().read_to_end(&mut status).or_else(|e| if e.kind() == ErrorKind::WouldBlock { Ok(0) } else { Err(e) }).unwrap();
        wait_until("the tab's end was not told", || {
            let _ = (&one.exit).read_to_end(&mut status);
            status.len() == 4
        });
        assert!(ExitStatus::from_raw(i32::from_le_bytes(status[..4].try_into().unwrap())).signal().is_some());
        wait_until("the killed tab's job is still loaded", || !job_loaded(&keeper, sid));
        assert!(alive(two.pid), "the other tab died too");
        app.bye(false);
        drop(keeper); // or it writes its log into the folder being removed
        let _ = fs::remove_dir_all(&d);
    }

    /// The keeper killed: the tab's job doesn't stay in launchd's list once its program ended.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_dead_keeper_leaves_no_job() {
        let (d, mut keeper) = start_keeper("nokeeper");
        let app = connect(&d);
        let (sid, pty) = sleeper(&app);
        assert!(job_loaded(&keeper, sid));
        keeper.kill().unwrap();
        keeper.wait().unwrap();
        unsafe { libc::kill(pty.pid as libc::pid_t, libc::SIGKILL) };
        wait_until("the job is still loaded", || !job_loaded(&keeper, sid));
        let _ = fs::remove_dir_all(&d);
    }

    /// What a tab's program starts with is what the app sent: folder, environment (nothing of the job's), limits;
    /// and what it leaves running in the background outlives it, as before. Its job goes with it.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_tab_in_a_job_runs_as_it_did() {
        let (d, keeper) = start_keeper("same");
        let d = d.canonicalize().unwrap();
        let app = connect(&d);
        // HUP is ignored before the fork (nohup does it after: on a busy machine the shell ended first, and took it along)
        let script = "pwd > out; env | cut -d= -f1 | sort | tr '\\n' ' ' >> out; echo >> out; ulimit -n >> out; umask >> out; tty >> out; trap '' HUP; sleep 600 >/dev/null 2>&1 & echo $! > bg.tmp; trap - HUP; mv bg.tmp bg; exit 3";
        let env = vec![("PATH".to_string(), "/usr/bin:/bin".to_string()), ("ONLY".to_string(), "this".to_string())];
        let (sid, pty) = app.spawn(1, "/bin/sh", &["-c".into(), script.into()], d.to_str().unwrap(), env, (80, 24)).unwrap();
        wait_until("the script didn't finish", || d.join("bg").exists() && !alive(pty.pid));
        let out = fs::read_to_string(d.join("out")).unwrap();
        let line: Vec<&str> = out.lines().collect();
        assert_eq!(line[0], d.to_str().unwrap());
        assert_eq!(line[1].split_whitespace().collect::<Vec<_>>(), ["ONLY", "PATH", "PWD", "SHLVL", "_"], "{out}");
        let mut lim = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut lim) };
        let here = if lim.rlim_cur == libc::RLIM_INFINITY { "unlimited".into() } else { lim.rlim_cur.to_string() };
        assert_eq!(line[2], here, "the limit on open files is the keeper's");
        assert_eq!(u32::from_str_radix(line[3], 8), Ok(0o027), "the umask is the keeper's: {out}");
        assert!(line[4].starts_with("/dev/ttys"), "{out}");
        let bg: u32 = fs::read_to_string(d.join("bg")).unwrap().trim().parse().unwrap();
        wait_until("the tab's job is still loaded after its program ended", || !job_loaded(&keeper, sid));
        std::thread::sleep(Duration::from_millis(200));
        assert!(alive(bg), "the program it left in the background died with the tab");
        unsafe { libc::kill(bg as libc::pid_t, libc::SIGKILL) };
        app.bye(false);
        drop(keeper); // or it writes its log into the folder being removed
        let _ = fs::remove_dir_all(&d);
    }

    /// Where launchd takes no job (no login session, launchctl failing) a tab still starts, as the keeper's child.
    #[cfg(target_os = "macos")]
    #[test]
    fn without_launchd_a_tab_starts_in_the_keeper() {
        let d = std::env::temp_dir().join(format!("csa-ptyd-nojob-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let fake = d.join("launchctl");
        fs::write(&fake, "#!/bin/sh\necho 'Bootstrap failed: 5: Input/output error' >&2\nexit 5\n").unwrap();
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
        let keeper = keeper_with(&d, &[("PATH", d.to_str().unwrap())]);
        let app = connect(&d);
        let t = Instant::now();
        let (_, pty) = sleeper(&app);
        assert!(t.elapsed() < Duration::from_secs(1), "waited {:?} for a job that had failed", t.elapsed());
        assert_eq!(coalition(pty.pid), coalition(keeper.id()));
        app.bye(false);
        wait_until("the tab outlived the quit", || !alive(pty.pid));
        drop(keeper); // or it writes its log into the folder being removed
        let _ = fs::remove_dir_all(&d);
    }

    /// The whole path: a keeper spawns, the app leaves without Bye (a crash), a second app adopts the session,
    /// reads what was written before through alacritty's event loop, writes to it, and gets the exit.
    #[test]
    fn held_pty_reports_output_and_exit() {
        let (d, mut keeper) = start_keeper("e2e");
        let env: Vec<(String, String)> = std::env::vars().collect();
        let first = connect(&d);
        let (sid, pty) = first
            .spawn(3, "/bin/sh", &["-c".into(), "printf ready; read x; printf \"got $x\"; exit 5".into()], "/", env, (80, 24))
            .unwrap();
        assert_eq!(pty.size(), Some((24, 80)));
        drop(pty);
        drop(first); // no Bye: a crash

        let second = connect(&d);
        let mut adopted = vec![];
        for _ in 0..200 {
            adopted = second.adopt().unwrap();
            if !adopted.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10)); // the keeper sees the first app leave
        }
        assert_eq!(adopted.len(), 1);
        let Adopted { sid: got, tab, pty } = adopted.into_iter().next().unwrap();
        assert_eq!((got, tab), (sid, 3));
        let (tx, rx) = std::sync::mpsc::channel();
        let term = Arc::new(FairMutex::new(Term::new(Config::default(), &Size(80, 24), Events(tx.clone()))));
        let ev = EventLoop::new(term.clone(), Events(tx), pty, true, false).unwrap();
        let sender = ev.channel();
        ev.spawn();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !screen(&term).contains("ready") {
            assert!(Instant::now() < deadline, "output from before the crash: {:?}", screen(&term));
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = sender.send(alacritty_terminal::event_loop::Msg::Input(b"hello\r".to_vec().into()));
        let mut status = None;
        // ChildExit comes before the event loop reads the program's last output, Exit after it
        while let Ok(e) = rx.recv_timeout(Duration::from_secs(5)) {
            match e {
                TermEvent::ChildExit(s) => status = Some(s),
                TermEvent::Exit => break,
                _ => {}
            }
        }
        assert_eq!(status.and_then(|s| s.code()), Some(5), "the exit, with its status, through the exit socket");
        assert!(screen(&term).contains("got hello"), "input written by the adopter: {:?}", screen(&term));
        second.bye(false);
        let _ = keeper.kill();
        let _ = keeper.wait();
        let _ = fs::remove_dir_all(&d);
    }
}
