# Updating the app without losing running sessions

Status: option A3 (below) is implemented: `src/ptyd.rs`, wired in `src/term/mod.rs` and `src/app/` (`tabs.rs`, `quit.rs`). The other options
are kept as the reasoning behind the choice. Written 2026-12-07.

## What was built (A3)

- **Keeper** (`claude-sessions ptyd`, started by the app on first use, detached with `setsid`, one per user via a
  lock file): spawns each tab's program on a new PTY (`setsid`, controlling terminal, IUTF8, the app's environment),
  is its parent and reaps it, and keeps the PTY's master open. Socket `ptyd.sock` (0600, in a 0700 folder: the
  folder of `events.jsonl`, or `CSA_PTYD_DIR`). Log `ptyd.log` beside it. It leaves 10 s after the last tab and app.
- **A job per tab (macOS, 2026-12-27)**: the Dock's Force Quit ends every process in the *coalition* of the app it is
  asked for, and only launchd makes coalitions: one per job, inherited by all that the job starts. With the tabs
  started by the keeper they all shared one, so force quitting a hung `qlmanage` that one tab had started ended
  80 processes: the keeper and all 7 tabs (the window, restarted since, was in another coalition and stayed, empty).
  Now the keeper has launchd start `claude-sessions tab` for each (`launchctl bootstrap gui/UID` of a plist written for
  the moment, ~10 ms) and hands it the program, its environment (never in the plist: it holds tokens), the keeper's
  resource limits and the PTY's slave over a socket named in the job's environment. That process is the program's
  parent: it tells the pid, then the wait status, and unloads its job. It is the app's own binary and stays the
  parent, so macOS's privacy grants to the app hold for what the tab runs. Killed (Force Quit), its closed socket
  ends the session. The job has 2.5 s in all to connect and start the program (the app waits 3 s). launchctl failing,
  no connection in time, or the program not sent: the job is unloaded, the program starts in the keeper as before, and
  ptyd.log says so. No word of the start after the program was sent: the job is unloaded, the PTY closed (hanging up
  what may have started) and the app runs the tab itself. The job's program gets the keeper's umask, read at start.
  The keeper is still in the coalition of the app that started it: force quitting the app itself ends it, and the
  tabs with it.
- **A scope of its own (Linux, 2026-12-28)**: started by the app, the keeper sat in the login session's scope
  (`session-N.scope`). TRE since 0.71 ends what is left there at logout, as logind's `KillUserProcesses=yes` does, and
  with it the keeper and every tab. The app now starts it through `systemd-run --user --scope` (~15 ms), under the
  user's systemd, which goes on while the person lingers (`loginctl enable-linger`) or has another session. The scope has
  `OOMPolicy=continue`: by default systemd stops a whole scope once the kernel kills one of its processes for memory. No
  systemd (or before 253), or no answer within 2 s: the keeper starts in the session as before, and ptyd.log says so. A
  window that ends by an error (its display went away) says Bye {keep}: it used to hang the tabs up like a quit. A
  keeper an older build started stays where it is, in that login's session, until its last tab closes.
- **Protocol**: 4-byte length + JSON, fds sent with `SCM_RIGHTS`. Hello (version, keeper pid) · Spawn → sid, pid +
  the master fd and the read end of the session's exit socket · Adopt → every orphaned session (sid, tab id, pid +
  fds) · Close sid → hang up · Bye {keep} → the app is leaving: keep its sessions (restart) or hang them up (quit).
  An app that disconnects without Bye (a crash) leaves its sessions orphaned; orphans not adopted within 15 min are
  hung up. Claim sids (version 2) → these sessions are this connection's again (after the app's connection broke).
  A Spawn whose answer can't be sent (the app gave up waiting, or is gone) is hung up at once, never left to be
  adopted: the app runs that tab itself.
  Session ids start at the keeper's start time in ms × 1000, so a keeper never reuses another's.
- **Compatibility rule**: requests and answers are only ever added (new fields `#[serde(default)]`), never changed
  or removed; `VERSION` goes up by one per added request, and the app sends a request only to a keeper whose
  version has it. A keeper answers an unknown request with Err and keeps the connection. So any app can take its
  sessions back from any keeper across an update (checked: the 15:38 build with its version 1 keeper restarted
  into the version 2 build, both tabs taken back). Breaking it would leave sessions running unseen while the new
  app resumes them: two Claudes on one conversation.
- **The connection**: every call waits at most 3 s; a keeper that doesn't answer is left alone for 60 s (new tabs
  run inside the app meanwhile) instead of freezing the window. A broken connection (the keeper died) is made again
  on the next request, starting a new keeper for a new tab, and the sessions the app holds are claimed on it.
- **Hook events across a restart or crash**: the app keeps its read position in `events.jsonl` in `events.pos`;
  after taking sessions back it reads on from there (for the taken tabs only), so a Stop or prompt that happened
  while no app was running isn't missed. Hanging up = SIGHUP to the program and to the terminal's foreground process group, then the keeper drops
  its master, so with the app's copy gone the kernel hangs the terminal up, as when the app held the PTY itself.
- **Exits**: the reaper thread `waitpid`s and writes the 4-byte wait status into the session's exit socket; the app
  polls that socket as alacritty's child-event fd (`HeldPty`, an own `EventedPty` over the received fds). If the
  keeper dies (EOF on the socket) the tab goes on: on Linux the program is then watched by a pidfd (exit status
  unknown); elsewhere the tab ends.
- **Shells** (the Terminal window, 2026-12-30): each is a keeper session like a tab's, with an id of its own and no
  `CLAUDE_SESSIONS_TAB`; `tabs.json` keeps which tab and which split it is in (`window`). The next app puts it back there,
  also when that tab's claude had to be started again; one whose tab didn't come back is closed. Nothing in the protocol
  changed: a keeper from an older build holds them too.
- **App**: tabs are spawned through the keeper (`Terminal::spawn_kept`); without one (it can't start, or demo / test
  runs) they run inside the app as before. `tabs.json` also records each tab's id and keeper session. On start the
  app adopts the orphans: saved tabs whose session is kept get it back (`Terminal::adopt`), the rest are resumed
  with `--resume` as before, adopted sessions not in the file (opened just before a crash) are appended.
- **Restart**: the binary's (inode, mtime) is checked every 3 s; a new build (settled for 2 s) shows "New build ·
  Restart" in the status bar. Restart stops every tab's PTY reader (`Terminal::stop_reading`: what comes after waits
  in the kernel's buffer), saves each screen as ANSI (`ansi_snapshot`: scrollback and screen with colors and
  attributes, cursor, modes, alternate screen) and the tab's state (hooks status, background tasks) to
  `snap/<sid>.{ansi,json}`, closes the window, says Bye {keep}, and `exec`s the new binary. The new app replays the
  snapshot into a fresh `Term` before reading on, so no byte is lost or doubled
  (`term::restart_tests::a_restart_keeps_the_screen_and_every_byte`). After a crash there is no snapshot: the PTY
  is made one row shorter, so the first frame's real size reaches the program as a SIGWINCH and it redraws.
- **Limits**: the keeper itself can't be updated without ending sessions; it is small and rarely changes, and a
  keeper speaking another protocol `VERSION` is not used (tabs then run inside the app), so bump `VERSION` only when
  the messages change. A restart that lands in the middle of an escape sequence loses that one sequence (the parser
  state isn't saved). Charsets, scroll region, saved cursor and kitty keyboard flags beyond the top of the stack
  aren't in the snapshot; Claude redraws on the resize anyway.

## Today

One process does everything. Each tab is an alacritty_terminal `Term` (the parsed screen and scrollback)
fed by an `EventLoop` thread that reads the tab's PTY (`term/mod.rs`, `Terminal::spawn` → `tty::new`). The UI
draws straight from the `Term` under its mutex. Hooks are already decoupled: `claude-sessions hook` appends
to `$XDG_RUNTIME_DIR/claude-sessions/events.jsonl` and the app tails that file, so they survive a restart.

Restarting (a new build, a crash) ends every tab: alacritty's `Pty` sends SIGHUP to its child on drop, and
the master fd closes with the process anyway. Tabs come back from `tabs.json` as `claude --resume ID`, so the
conversation is kept, but a Claude that was mid-turn is interrupted (its work in flight, background tasks,
running tools) and the scrollback is gone.

## Option A: a background service, the UI only draws (the idea in the request)

`claude-sessionsd` owns the PTYs and the parsers; the window connects over a Unix socket.

- A1. The service forwards raw PTY bytes; the UI keeps its own `Term` copy and parses again. On connect the
  service sends a snapshot (alacritty's `Grid` is serde-serializable with the default `serde` feature) plus
  the terminal modes.
- A2. The service keeps the only `Term` and sends changed rows (tmux / WezTerm mux client style); selection,
  scrolling and search move into the service or the protocol.

Gains: a UI crash or update never touches the sessions; several frontends could attach (the `cs` TUI, a
second window); sessions could keep running with no window open.

Costs:
- A1: every output chunk is copied over a socket and parsed twice; scrollback is held twice. A full tab's
  scrollback is up to 10 000 lines × ~150 columns × 24 bytes per cell ≈ 36 MB, doubled. Parsing itself is
  cheap at Claude's output rate (a few KB/s), the memory is the real price.
- A2: no double memory, but every frame waits on the service (an extra hop per frame, ~tens of µs locally),
  and selection, scrolling, search and the row cache (`RowCache`) have to be rebuilt around a protocol.
- Both: a protocol to version (UI and service built from different commits), a second process to start and
  supervise, and the service itself still cannot be updated without ending the sessions, unless it uses
  option B.

→ Slower and much more code. Not worth it just for updates; reconsider only if crash isolation or several
frontends become goals of their own.

- A3. The service only keeps the PTYs: it spawns each `claude` (so it is their parent and reaps them) and
  hands the PTY master fd to the app over its Unix socket (`SCM_RIGHTS`). The app reads and writes that fd
  itself, exactly as now, so no byte goes through the service and nothing is parsed twice. After an update
  or a crash the new app asks for the fds again. Output written while no app reads waits in the kernel's PTY
  buffer (a long burst just blocks Claude until the app is back). Needs the same own-`EventedPty` type as
  option B and the same screen snapshot on update; after a crash the screen is redrawn by Claude on the
  resize, the older scrollback is lost. Child exits come from the service (or a pidfd / kqueue on the PID).
  This is how iTerm2's session restoration works (a small iTermServer process holds each session's PTY and
  passes its fd to the app). Gains over B: sessions also survive a UI crash. Cost: one small extra process,
  which itself can't be updated without ending sessions (it rarely needs to).

A3's performance, piece by piece (reasoned, not measured): the hot path (PTY read → parse → draw, keys and
pastes written to the master, resizes by `TIOCSWINSZ` on the master, which the kernel turns into SIGWINCH)
is the app's own, as today. Added: the service's idle footprint (a few MB, asleep in its accept/poll), one
socket round trip with fd passing when a tab is spawned (~0.1 ms next to Claude's start-up), one message
when a child exits, and the snapshot written only on an update (tens of ms for a big tab). Rules that keep
it that way: the service never reads a PTY (it would steal output from the app and become A1), and no
periodic snapshots for crash recovery.

Who does what, for reference: VS Code keeps terminals in a separate "pty host" that parses everything a
second time with a headless xterm.js to revive them after a window reload (A1); tmux, GNU screen and Zellij
are server/client (an updated tmux binary can't talk to the old server: "protocol version mismatch", and
tmux-resurrect only restores layout and reruns commands, like C); WezTerm's mux server and Neovim's UI
protocol send grid rows to the GUI (A2); shpool, dtach and abduco only keep the shell alive; systemd
(`daemon-reexec`), nginx's binary upgrade and HAProxy / Envoy hot restart are B-style handoffs (state
serialized, fds inherited or passed), seen in servers rather than terminal apps.

## Option B (recommended): restart in place with `exec`

The process replaces its own binary with `execve` and keeps the PTYs open across it.

- `execve` keeps the PID, so every `claude` stays our child (`waitpid` keeps working), and open file
  descriptors survive unless they are close-on-exec. The other threads vanish without running destructors,
  so the old `Pty`'s SIGHUP-on-drop never runs.
- Before exec: stop the `EventLoop`s from reading (output meanwhile waits in the kernel's PTY buffer; a
  writer that fills it just blocks for a moment), clear `FD_CLOEXEC` on each master fd, write a snapshot to
  a memfd or `$XDG_RUNTIME_DIR/claude-sessions/handoff`: per tab the master fd number, child PID, session
  ID, cwd, title, size, the `Grid` (serde), cursor, and the `TermMode` bits; plus which tab is selected and
  the scroll positions. Then `exec /proc/self/exe --handoff <file>`.
- After exec: rebuild each tab from the snapshot instead of spawning. alacritty only builds a `Pty` by
  spawning (`tty::new` / `tty::from_fd` both start a child), so we need our own type implementing
  `EventedPty` over an existing master fd + child PID (~100 lines modeled on `tty/unix.rs`: nonblocking fd,
  SIGCHLD pipe, `waitpid(pid)`), and it must not send SIGHUP on drop either. Restore the modes by feeding
  their escape sequences into the new `Term` (bracketed paste, focus events, mouse modes, app cursor keys…),
  then resize once: the SIGWINCH makes Claude Code's UI redraw itself, which covers anything not restored.
- What triggers it: the binary on disk changed (`/proc/self/exe` no longer the same inode as
  `~/.local/bin/claude-sessions`'s target) → an "Update ready · restart" button; on macOS the same flow
  (`execv` of the bundle binary).

Costs: nothing while running (same threads, same drawing path). The update itself freezes the window
for about 0.3–1 s (snapshot, exec, eframe start-up) and the window is created anew (eframe already saves its
size and position). Risks: modes or state not carried over (kitty keyboard flags stack, saved cursor,
charsets, scroll region) for full-screen apps like vim or htop in a tab (Claude itself redraws); a snapshot
from an older build → keep a format version, and fall back to today's `--resume` path when it doesn't
match or anything fails.

## Option C (small, possible first step): restart when idle

Same "Update ready" detection; the restart waits until no tab is Running (Waiting and idle tabs are safe to
reopen with `--resume`), or runs now if asked. A few dozen lines, no runtime cost; only the scrollback is lost.

## Not doing

Hot-reloading UI code (subsecond, hot-lib-reloader): a development aid, fragile with eframe's state, and it
would not help shipped builds.

## Summary

| | runtime cost | keeps running work | keeps scrollback | code |
|---|---|---|---|---|
| A1 service + UI parses again | double scrollback memory, extra copy | yes | yes | large |
| A2 service sends rows | extra hop per frame | yes | yes | very large |
| A3 service hands over PTY fds (iTerm2) | none (one idle extra process) | yes, also across UI crashes | on update (snapshot), not after a crash | medium+ |
| B exec in place | none | yes | yes (snapshot) | medium |
| C restart when idle | none | waits for it | no | small |

Chosen: A3 (it covers B's update path and also survives UI crashes, at no runtime cost). A1 / A2 not worth their
cost here.
