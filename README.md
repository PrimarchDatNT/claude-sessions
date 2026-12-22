# Claude Sessions

Every Claude Code session on this machine, in one place. Two programs share one session index
(`cs/src/lib.rs`: scans `~/.claude/projects/*/<id>.jsonl` incrementally, cache `~/.cache/cs/index.json`):

- **`claude-sessions`** (GUI, this crate): vertical tabs, each tab a terminal running the session. Details below.
- **`cs`** (TUI, `cs/`): list every session, Enter opens it in a new terminal window. See [cs/README.md](cs/README.md).

```sh
./scripts/install.sh   # cargo build --release, ~/.local/bin symlinks, icon, launcher entry, Claude Code hook
./scripts/install.sh --no-build   # the same with the binaries already in target/release
./scripts/deploy.sh mac desktop hp   # from the Mac: this clone's master (pushed) on each machine named, see its --help
```

Linux/Wayland (written for the TRE session, works on any compositor); needs Rust 1.85+, `rsvg-convert` for the icon,
fish with a `cl` function (or set `claude` as the command, see `claude_cmd`), Papirus for session icons (optional).

### macOS

```sh
./scripts/install-macos.sh   # cargo build --release, "Claude Sessions.app" in /Applications, ~/.local/bin symlinks, hook
```

Same app, with these differences (Rust 1.85+):
- A tab runs `$SHELL -l -c "CMD; exec $SHELL -l -i"`: a login shell (PATH from .zshenv/.zprofile, also when started
  from Finder) runs claude, then the tab stays an interactive shell in that dir. CMD = $CSA_CLAUDE, else what an
  `alias cl=` in ~/.zshrc (or .bashrc) stands for, else `claude`.
- Terminal look and font from the Ghostty config (~/.config/ghostty/config: background, foreground, palette, font-family,
  font-style, font-size) when there is no Konsole profile; fonts found through Homebrew's fc-match.
- The terminal's own colors and font size, over that look (Ghostty and Konsole stay as they are):
  ~/.config/claude-sessions/terminal.toml with `foreground = "#A9B7C6"`, `background = "#080808"` (`#RRGGBBAA` works
  too, alpha ignored) and/or `font-size = 18` (points, as in Ghostty); read at start and again when it changes.
- Keys: ⌘ in place of Ctrl+Shift (⌘T new · ⌘W close · ⌘K search · ⌘J next waiting · ⌘B tree) and of Alt (⌘1–9);
  ⌘⇧[ / ⌘⇧] prev/next tab. ⌘C copies the selection (Ctrl+C is the interrupt), ⌘V pastes (an image → ^V for Claude),
  ⌘←/→ line start/end, ⌘⌫ delete to line start. Ctrl+Shift shortcuts keep working.
- ⌥ as Meta (ESC + key: ⌥B/⌥F by word, ⌥D, ⌥.): the ⌥ named by Ghostty's `macos-option-as-alt` (left, right, true =
  both, false = none), the left one when it isn't set; the other ⌥ still types ∫ ƒ é….
- Native traffic lights over the tree header (no title bar); "Folder" / "Show in Finder" opens Finder.
- Notifications are the app's own (macOS asks once to allow them): a click brings you to that tab. The Dock icon
  bounces once and carries the number of tabs waiting for you. Run outside the .app (no bundle), they go through
  `osascript` and a click doesn't reach the app. On Linux they go through `notify-send`, which waits for the click;
  after an hour it stops waiting (KDE keeps an old notification in its history without ever closing it), so a click
  on one older than that does nothing.
- Hook events in ~/Library/Caches/claude-sessions/events.jsonl; claude processes found through libproc (no /proc).
- `cs` opens sessions in a new Ghostty window (its own instance, `open -na`), or Terminal.app without Ghostty or with
  `CS_TERMINAL=terminal`.
- macOS asks once for access to Desktop/Documents/Downloads (sessions run there). The install script signs the app with
  a self-signed identity it makes on first run, in a keychain of its own
  (~/Library/Keychains/claude-sessions-signing.keychain-db, not in the search list), so the grant survives rebuilds;
  `security delete-keychain` on it removes it (the next install makes a new one, and macOS asks once more).
- ⌘+click opens a link in the terminal (http, https, file; OSC 8 links too); holding ⌘ underlines the one under the mouse.

## claude-sessions

Claude Code sessions as vertical tabs, each tab a terminal. egui/eframe 0.37 with the file manager's look
(~/Desktop/DE/file-manager: palette, style), Google Sans Medium for the UI, the Konsole profile's RobotoMono Nerd
Font for the terminal, alacritty_terminal (the emulator Zed's terminal uses) for the terminal itself.

- Tree: OPEN (open terminals: status Running as a green pill / Waiting as a yellow one / nothing when idle, ctx, Alt+N)
  Background work after a turn, from the Stop hook's `background_tasks`: Claude waiting for its own subagents or
  workflows (or a scheduled wakeup) is a blue "Background · N" (no notification: it carries on by itself); jobs that
  outlive the turn, like a dev server or a training run (shells, monitors), add a blue "1 job" chip to "Waiting", and
  the notification says what still runs. Claude Code's watches on the claude.ai artifacts a session published
  ("live updates for artifact …", one per page, re-armed on every resume) don't count: they run nothing here and
  only wait for comments on the page, and Claude's own task list leaves them out too. A turn no prompt started (a task finished, a wakeup fired) shows as
  Running from Claude Code's own busy status (~/.claude/sessions/<pid>.json). Hover a tab for its background list;
  the selected tab's details show it too. and RECENT (every other session,
  from the `cs` index; ● = open in a claude outside the app). A recent session's trash button (on hover, or right-click → Delete session…), and an open tab's
  Delete (or right-click → Close and delete session…, which closes the tab and waits for its claude to quit), delete it
  after asking (Cancel holds the focus: Enter keeps it). Deleted means moved to the app's trash
  (~/.local/share/claude-sessions/trash, src: cs/src/trash.rs): its transcript in every project folder, the folder
  beside it (subagents, tool results), its `~/.claude/file-history` and `session-env`, and its background jobs that
  are over (~/.claude/jobs). Undo shows for 10 s; Clean up… → Trash restores it for 7 days, then the app's next start
  removes it for good. Refused while a claude has it open (`claude -p --resume` too) or a background job of Claude
  Code's still runs it or waits for an answer. A recent session over 50 MB shows its size on its second line.
  Clean up… (on the RECENT header): every recent session with its size and age, oldest or largest first, picked one by
  one or with Unused 30+ days / Unused 7+ days / 0–1 request / Over 50 MB, deleted at once (one Undo for all); its
  Trash tab restores or empties for good. Screenshots: `CSA_ASK=delete|close-delete`, `CSA_CLEANUP=sessions|trash`,
  `CSA_UNDO=1`. Flutter-style connector lines. The selected tab shows its
  details inline: model, prompts, start, size, ctx bar, id/pid, buttons /compact · Log · New session · Folder · Close.
  Log shows the session's log in place of its terminal, read from its transcript (no model call, no tokens): each
  request with its number, time and a status dot (running, agents working, answered, interrupted), the first line of
  Claude's last reply under it, the messages typed mid-turn (+) and the `! commands` run (!); View more shows the
  whole request and reply in a popup over it. It follows the session while it runs (reads only what was appended,
  every second). Close or Esc (the popup's first), or a click on any tab, brings the terminal back.
  The ctx bar and the ctx colors (here and in `cs`) measure against the session's auto-compact window, as Claude
  Code resolves it: CLAUDE_CODE_AUTO_COMPACT_WINDOW, else `autoCompactWindow` (per model in `modelSettings`, or
  for all) in the managed, project and user settings, else the window Claude Code tuned for the model when you took
  its lower window (or "auto"), else the full 1M. Right after a compaction (/compact or auto) the bar drops to the
  compacted size, Claude Code's postTokens plus what the system prompt and tools added after the session's previous
  compaction (else a typical 55k), until the next reply gives the real figure.
- Sub tasks under a tab: the work its Claude started beside the turn, as Claude Code's /tasks lists it (subagents,
  background shells, monitors, workflows), read from the session's transcript (src/subtasks.rs, cs/src/tasks.rs; no
  hook, no model call). Under the tab's row, a line says how many run and how many are done, then one row per task
  (status mark, kind, description, how long it ran); an agent started by an agent sits under that one. Listed: the
  tasks running now and those of the latest request, the running ones first, then newest first; unfolded while one
  runs (a click on the line folds or unfolds them); "N earlier" lists 20 more of the earlier requests' tasks a click,
  in the same order. A task begins at its tool
  call (or, for a command that ran past its timeout, when it went to the background) and ends at its
  <task-notification>, at Claude's TaskStop, or for a foreground agent at its result; SendMessage starts an agent
  again. One still running when its claude went away (exited, restarted: a task begun before the claude now running
  the session started) shows as ended with its claude. One thread reads every open tab's transcript, what was
  appended once a second, and only while the tree (or a task) is on screen; the first read of a 1.5 GB transcript
  takes ~0.3 s warm. A click on a task shows it in place of the terminal, as the log does, following it: an agent's
  steps from its own transcript (`<session>/subagents/agent-<id>.jsonl`: what it was asked, each tool call with what
  it was given and the first line of what came back, what it said; View more shows a step whole), a shell's or a
  monitor's output from the file Claude Code writes it to (its last 192 KB, colors dropped, a line rewritten with \r
  as it ended; macOS clears those files in /tmp at restart). Close or Esc (the popup's first), or a click on any tab,
  brings the terminal back. Screenshots: `CSA_TASK=N [CSA_TASK_OPEN=1]` (made-up tasks with files of their own),
  `CSA_TASKS=real` (the demo tabs' real tasks), `CSA_SUB_MORE=N`; a real transcript's tasks and the time to read them:
  `CS_TASKS_FILE=<session>.jsonl cargo test --release -p cs real_transcript -- --ignored --nocapture`.
- New session (the + button, Ctrl+Shift+T): type a folder, with suggestions under the field. A path completes from the disk
  (`~/Pro` lists `~/Projects/`; Tab or a click goes inside it and lists its folders, hidden ones once you type a
  `.`), a word matches recent session folders and the folders in home; ↑↓ pick a row, Enter opens it (or the typed
  folder), a click on a recent folder opens it. Browse… opens the system's folder picker (macOS `choose folder`;
  elsewhere tre-filemanager's `--pick-folder` when it's installed, else the desktop portal's, else kdialog or zenity) for a folder no suggestion reaches; the folder picked opens. The field keeps the
  focus throughout (↑↓ and Tab are its own, a click on a row doesn't take the focus) and the list keeps one height.
- MACHINE, above OPEN: CPU (load, temperature), RAM and swap (used/total GB, counted as Activity Monitor / `free`
  count them), GPU (load; temperature or video memory where the GPU has its own), a bar each going yellow at 60 %
  and red at 85 % (temperatures at 80 / 90 °C). Folded, it's one line: "CPU 23% · RAM 78%". Sampled by sysinfo on a
  thread of its own every 2 s (sensors every 6 s) and only while the tree is on screen. CPU temperature: Intel's
  package, AMD's Tctl, the hottest SoC die sensor on Apple silicon. An Intel GPU's load (i915/xe, which sysinfo lacks)
  is the busiest engine's time from the DRM fdinfo of your processes, as intel_gpu_top reads it.
  `CSA_MACHINE=folded` folds it in a screenshot run.
  Clicking CPU or RAM lists the 6 processes using the most of it (CPU as % of one core as top counts it, smoothed
  over two readings so the order doesn't flip on every spike) in a list of fixed height, each in a card of its own,
  held still ("paused") while the pointer is over it or its menu is open. Each shows
  whose it is: "this app", a tab's shell, "Claude · tab “X”", "from tab “X”" (something started in that tab, like a
  dev server), "Claude · “session”" / "from Claude · …" for claudes outside the app. Its arguments follow; the
  tooltip has the rest. Kill (on hover, or right-click: Kill…, Force kill…, Go to its tab, Copy command / pid) asks
  first, then sends SIGTERM; if it's still running 3 s later the app offers a force kill (SIGKILL). Only your own
  processes, never this app, and only if the pid still is the process listed (same start time). The processes are
  read only while the list is open (~5 ms a time on the Mac, ~17 ms with 2000 processes on Linux, every 2 s).
  Screenshots: `CSA_PROCS=cpu|mem`, `CSA_ASK=kill|force`.
- While a tab's claude starts (a long session takes seconds), the terminal shows a spinner line, as a Node CLI
  does: what it resumes, the folder, the session's tokens and the seconds so far; it goes at claude's first output.
  Screenshot of it: `CSA_LOADING=1 CSA_SCREENSHOT=out.png claude-sessions`.
- Drawing the terminal: each screen row's shapes are kept, keyed by the row's cells, so a frame lays out only the rows
  that changed (rows that only scrolled up are reused). Backgrounds go first and text over them, so a glyph reaching
  into the next cell isn't cut off. Cost per frame, without a window:
  `cargo test --release paint_bench -- --ignored --nocapture` (`BENCH_SIZE=1900x1300`, `BENCH_FRAMES=3000`).
- A tab runs `fish -C "cl --resume ID"` in the session's dir (`cl` = claude --dangerously-skip-permissions);
  `exit` in the shell closes the tab. Closing the app sends SIGHUP to every tab (claude exits; sessions stay resumable).
- Tabs outlive the app (as in iTerm2): a small keeper process, `claude-sessions ptyd` (src/ptyd.rs), starts each tab's
  program and holds its PTY; the app gets the PTY's fd over a Unix socket and reads and writes it directly, so no byte
  goes through the keeper. When a new build replaces the binary, the status bar offers "New build · Restart": every tab
  keeps running (Claude mid-turn included) and comes back with its screen, scrollback and state. After a crash the next
  start takes the tabs back too (the program redraws its screen; the scrollback from before is lost); tabs nobody takes
  back within 15 min are hung up. The keeper leaves when no tab is left. Its log: $XDG_RUNTIME_DIR/claude-sessions/ptyd.log.
  Design notes: docs/live-update.md.
- Closing the window keeps the app running in the panel's tray, like Slack or Telegram (Linux, when a tray shows icons:
  KDE, TRE's bar; src/tray.rs). The tabs go on, hook events are read and notifications sent; the icon gets an amber
  dot and a tooltip line while tabs wait for you. Clicking it (or a notification, or starting the app again) brings
  the window back at once: the app was never stopped. Its menu's Quit (or Ctrl+Shift+Q) quits for real, asking first
  while Claude is working. Without a tray, closing the window quits as before. While closed the app draws nothing
  (0 % CPU); Wayland can't hide a window, so it is closed and made anew, its GPU memory freed meanwhile.
- One app at a time (D-Bus name io.github.ClaudeSessions): a second start shows the first one's window and leaves.
- Memory (Linux, Intel UHD 730, 3 tabs): ~55 MB RSS, ~18 MB of it the app's own, and ~80 MB of GPU memory, half of it
  the window's swapchain images. On an integrated GPU that is system RAM too, and RSS doesn't show it: the DRM fdinfo
  does (`drm-total-system0` in /proc/PID/fdinfo/N of the app's /dev/dri fds). What keeps it there: wgpu's GPU memory
  in small blocks (`MemoryHints::MemoryUsage`; its default, made for games, held ~260 MB), Vulkan alone (OpenGL only
  where Vulkan can't draw the window: bringing both up loaded Mesa's GL driver and LLVM, 40 MB, for nothing), font
  files mapped rather than read, sysinfo's PCI ID table dropped once the GPU is named, and glibc's malloc limited to
  two arenas with its free pages given back each minute and when the window goes (src/mem.rs). Heap profile:
  `cargo build --release --features dhat-heap` (into its own `CARGO_TARGET_DIR`), run with `CSA_DHAT_SECS=60`, open
  dhat-heap.json in dh_view.
- Status from Claude Code hooks: `claude-sessions install-hooks` registers `claude-sessions hook` for UserPromptSubmit,
  Stop, Notification, SessionStart, SessionEnd. The hook only acts in this app's tabs (env CLAUDE_SESSIONS_TAB), writes a
  line to $XDG_RUNTIME_DIR/claude-sessions/events.jsonl, prints nothing. Desktop notification (notify-send) once per
  turn when a tab you can't see finishes or needs permission; the tab's stub blinks. Clicking the notification brings
  you to that tab; the taskbar entry asks for attention and shows how many tabs wait for you (the Unity launcher count,
  which KDE's task manager and Dash to Dock read).
- The session list is rescanned every 3 s on a thread of its own; the `cs` index is written only when a file changed.
- Open tabs are saved to ~/.local/state/claude-sessions/tabs.json and reopened on start.
- Files dropped on the terminal are pasted as quoted paths; "Folder" / right-click opens the dir in `tre-filemanager`
  (or the older `file-manager`) when installed, else with `xdg-open`.
- Selecting in the terminal: drag (double-click a word, triple-click a line); it is copied when the mouse is released.
  Dragged past the top or bottom, the view scrolls through the scrollback and the selection follows, faster the
  farther the pointer is, also while it stays there.
  Claude's full-screen view (the alternate screen, with drag reports on: Claude's default mouse mode) has no
  scrollback here: its conversation scrolls inside Claude. There the left button goes to Claude (press, drag,
  release; past the top or bottom reported as the first or last row), which selects, keeps scrolling the
  conversation while the drag stays at the top or bottom, and copies on release by itself (its "Copy on select"
  setting). Shift+drag still selects here; Ctrl+click still opens links. The right-click menu's Copy copies the
  selection here, else what Claude copied of its own (OSC 52), until the next click or key on the terminal.
  A plain click (no drag, no Shift) also goes to a program that asked for mouse reports, so Claude's "Jump to bottom"
  pill and its other clickable parts work. Check against the real Claude Code (resumes a session, sends nothing):
  `CSA_CLICK_SESSION=<id> CSA_CLICK_CWD=<its dir> cargo test --release claude_click -- --ignored --nocapture`.
- Keys: Ctrl+Shift+T new · Ctrl+Shift+W close · Ctrl+Shift+Q quit · Ctrl+Shift+K search · Ctrl+Shift+J next waiting tab · Alt+1–9 tab ·
  Ctrl+PgUp/PgDn prev/next · Shift+PgUp/PgDn scrollback · Ctrl+Shift+C/V copy/paste · Ctrl+V with an image → ^V for Claude.
  In the terminal Shift+Enter sends ESC CR (newline in Claude's prompt), Shift+Tab ESC[Z.
- No title bar in TRE (`XDG_CURRENT_DESKTOP=TRE`): drag the window by the tree header; other desktops (KDE, GNOME…)
  give it their own title bar and resize edges. Ctrl+Shift+B (or « / ») folds the tree into a 56 px icon rail.
- Asks before stopping Claude mid-turn or background work: closing the window (or ⌘Q, the Dock's Quit, logout on
  macOS) while a tab is Running or has background work left, or closing such a tab (Close, Ctrl+Shift+W). The dialog
  lists what would stop. Enter confirms, Esc cancels; Waiting and idle tabs close at once.
- Window size, position (where the system allows it: not on Wayland) and the tree's width come back on the next start
  (~/.local/state/claude-sessions/window.ron); screenshot and test runs (CSA_SCREENSHOT/SIZE/DEMO/OPEN) leave it alone.
- Icons: Papirus, loaded from the installed theme. Every clue about a session is a candidate and the strongest wins:
  an icon pinned to the session (right-click → Change icon…, saved in ~/.local/state/claude-sessions/icon-pins.json) →
  a [[topic]] rule on its title (whole words or phrases, no diacritics needed, "TVRound11" read as "tv round 11"), then
  an installed app's name in it ("KDE", "Slack", no rule needed; common words such as "code" or "zoom" never count) →
  a pin on another session of the same project (git root or project folder; icon-pin-dirs.json): pin one, the rest
  follow → a [[topic]] rule or app name on the folder's name (~/StudioProjects/password-manager → password) → the
  [[project]] type, from marker files up to the git root → a `general = true` topic ("repo", "rust", "claude") →
  [[place]] by location → default. Change icon… shows the session's candidates with why (hover), and an All icons tab:
  every installed icon (one per picture, its other names on hover; by category; folder colors hidden unless asked),
  filtered as you type, drawn only once scrolled into view. Rules: ~/.config/claude-sessions/icons.toml (written with
  the defaults on first run; saved edits are picked up within ~2 s; a file that doesn't parse keeps the old rules; a
  file still holding the first defaults gets the new ones, the old kept as icons.toml.v1).

Build: `cargo build --release` (~/.local/bin/claude-sessions is a symlink). Tests: `cargo test --release`.
Screenshot check without touching real sessions: `CSA_SCREENSHOT=out.png CSA_SIZE=1440x900 claude-sessions` (demo tabs;
`CSA_ASK=quit`, `close`, `delete` or `close-delete` draws the confirmation; `CSA_LOG=1 [CSA_LOG_OPEN=1]` the selected demo tab's log (`CSA_SEL`) [and its last row's
View more], inside the main window).
Trying the keeper beside the running app: a separate `XDG_RUNTIME_DIR` (or `CSA_PTYD_DIR`) and `HOME` give a separate
keeper and tab list; `CSA_CLAUDE=cmd` replaces claude; `CSA_RESTART_FILE=path` restarts (tabs kept) when that file appears.

License: GPL-3.0-or-later (`LICENSE`).
