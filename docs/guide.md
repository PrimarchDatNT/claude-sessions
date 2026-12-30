# Guide

Every feature in detail, and where things are kept. The overview is in the [README](../README.md).

- [Tabs and statuses](#tabs-and-statuses) · [Recent sessions, delete, clean up](#recent-sessions-delete-clean-up) · [Log](#log) · [Context bar](#context-bar) · [Sub tasks](#sub-tasks)
- [New session](#new-session) · [Accounts](#accounts) · [Machine](#machine) · [Icons](#icons)
- [Terminal](#terminal) · [Keys](#keys) · [Window, tray, restart](#window-tray-restart) · [Notifications and the hook](#notifications-and-the-hook)
- [macOS](#macos) · [Drawing and memory](#drawing-and-memory) · [Build, tests, screenshots](#build-tests-screenshots)

## Tabs and statuses

OPEN lists the open terminals: Running is a green pill, Waiting a yellow one, nothing when idle; then the context size and
Alt+N. The selected tab shows its details inline: model, requests, start, size, context bar, id/pid, and the buttons
/compact · Log · New session · Folder · Close · Delete.

Background work after a turn, from the Stop hook's `background_tasks`:
- Claude waiting for its own subagents or workflows (or a scheduled wakeup) is a blue "Background · N", with no
  notification: it carries on by itself.
- Jobs that outlive the turn, like a dev server or a training run (shells, monitors), add a blue "1 job" chip to
  "Waiting", and the notification says what still runs.
- Claude Code's watches on the claude.ai artifacts a session published ("live updates for artifact …") don't count: they
  run nothing here and only wait for comments on the page.

Claude Code's own status (~/.claude/sessions/<pid>.json, read every 3 s) tells what no hook does: a turn no prompt started
(a task finished, a wakeup fired) shows as Running, and one you stop with Esc goes from Running to Waiting. Hover a tab for
its background list; the selected tab's details show it too.

The app asks before stopping Claude mid-turn or background work: closing the window for good (Quit, ⌘Q, the Dock's Quit,
logout on macOS) while a tab is Running or has background work left, or closing such a tab. The dialog lists what would
stop. Enter confirms, Esc cancels; Waiting and idle tabs close at once.

## Recent sessions, delete, clean up

RECENT is every other session, from the `cs` index; ● = open in a claude outside the app. The list is rescanned every 3 s
on a thread of its own; the index (~/.cache/cs/index.json) is written only when a file changed. A session over 50 MB shows
its size.

Delete (a recent session's trash button or its right-click menu; an open tab's Delete, which closes the tab and waits for
its claude to quit) asks first; Cancel holds the focus, so Enter keeps the session. Deleted means moved to the app's trash
(~/.local/share/claude-sessions/trash, cs/src/trash.rs): its transcript in every project folder, the folder beside it
(subagents, tool results), its `~/.claude/file-history` and `session-env`, and its background jobs that are over
(~/.claude/jobs). Undo shows for 10 s; Clean up… → Trash restores it for 7 days, then the app's next start removes it for
good. Refused while a claude has it open (`claude -p --resume` too) or a background job of Claude Code's still runs it or
waits for an answer.

Clean up… (on the RECENT header) lists every recent session with its size and age, oldest or largest first, picked one by
one or with Unused 30+ days / Unused 7+ days / 0–1 request / Over 50 MB, and deletes them at once (one Undo for all). Its
Trash tab restores, or empties for good.

## Log

Log shows the session's log in place of its terminal, read from its transcript (no model call, no tokens): each request with
its number, time and a status dot (running, agents working, answered, interrupted), the first line of Claude's last reply
under it, the messages typed mid-turn (+) and the `! commands` run (!). View more shows the whole request and reply in a
popup over it, the reply as markdown (Copy reply: as Claude wrote it). It follows the session while it runs (reads only what was appended, every second). Close or Esc (the popup's
first), or a click on any tab, brings the terminal back.

## Context bar

The bar and the context colors (here and in `cs`) measure against the session's auto-compact window, as Claude Code resolves
it: CLAUDE_CODE_AUTO_COMPACT_WINDOW, else `autoCompactWindow` (per model in `modelSettings`, or for all) in the managed,
project and user settings, else the window Claude Code tuned for the model when you took its lower window (or "auto"), else
the full 1M. Right after a compaction (/compact or auto) the bar drops to the compacted size, Claude Code's postTokens plus
what the system prompt and tools added after the session's previous compaction (else a typical 55k), until the next reply
gives the real figure.

## Sub tasks

Under a tab: the work its Claude started beside the turn, as Claude Code's /tasks lists it (subagents, background shells,
monitors, workflows), read from the session's transcript (src/subtasks.rs, cs/src/tasks.rs; no hook, no model call).

- A line says how many run and how many are done, then one row per task (status mark, kind, description, an agent's tokens,
  how long it ran); an agent started by an agent sits under that one. Listed: the tasks running now and those of the latest
  request, the running ones first, then newest first; unfolded while one runs (a click on the line folds or unfolds them). "N
  earlier" lists 20 more of the earlier requests' tasks a click.
- A task begins at its tool call (or, for a command that ran past its timeout, when it went to the background) and ends at
  its <task-notification>, at Claude's TaskStop, or for a foreground agent at its result; SendMessage starts an agent again.
  One still running when its claude went away shows as ended with its claude. A skill that runs as an agent of its own
  (/code-review) is a task too.
- An agent's tokens are those of its last call, its context and its answer, read from the end of its transcript every 3 s:
  the count Claude Code gives when it finishes, not a sum of its calls.
- One thread reads every open tab's transcript, what was appended once a second, and only while the tree (or a task) is on
  screen; the first read of a 1.5 GB transcript takes ~0.3 s warm.
- A click on a task shows it in place of the terminal, as the log does, following it: an agent's steps from its own
  transcript (`<session>/subagents/agent-<id>.jsonl`: what it was asked, each tool call with what it was given and the first
  line of what came back, what it said; View more shows a step whole), a shell's or a monitor's output from the file Claude
  Code writes it to (its last 192 KB, colors dropped, a line rewritten with \r as it ended; macOS clears those files in /tmp
  at restart).

## New session

The + button or Ctrl+Shift+T: type a folder, with suggestions under the field. A path completes from the disk (`~/Pro` lists
`~/Projects/`; Tab or a click goes inside it and lists its folders, hidden ones once you type a `.`), a word matches recent
session folders and the folders in home. ↑↓ pick a row, Enter opens it (or the typed folder), a click on a recent folder
opens it. Browse… opens the system's folder picker (macOS `choose folder`; elsewhere tre-filemanager's `--pick-folder` when
it's installed, else the desktop portal's, else kdialog or zenity); the folder picked opens.

## Accounts

The lock in the status bar shows the account the whole machine's Claude Code runs on: the /login one, or a saved token
(`env.CLAUDE_CODE_OAUTH_TOKEN` in Claude's settings.json). Its menu switches it and adds tokens made by `claude setup-token`.
A tab's Token menu runs that tab alone on another account (`claude --settings FILE`), reopening its session. A tab still on
the machine's previous token says "old token" until it is reopened.

Tokens are kept where the `claude-switch` script keeps them (`~/.config/claude-switch/tokens/NAME.json`), so the two agree
and the app needs no script. The app shows a token's name and its last 6 characters only (src/tokens.rs).

## Machine

MACHINE, above OPEN: CPU (load, temperature), RAM and swap (used/total GB, counted as Activity Monitor / `free` count them),
GPU (load; temperature or video memory where the GPU has its own), a bar each going yellow at 60 % and red at 85 %
(temperatures at 80 / 90 °C). Folded, it's one line. Sampled by sysinfo on a thread of its own every 2 s (sensors every 6 s)
and only while the tree is on screen. CPU temperature: Intel's package, AMD's Tctl, the hottest SoC die sensor on Apple
silicon. An Intel GPU's load (i915/xe, which sysinfo lacks) is the busiest engine's time from the DRM fdinfo of your
processes, as intel_gpu_top reads it.

A click on CPU or RAM lists the 6 processes using the most of it (CPU as % of one core as top counts it, smoothed over two
readings), held still ("paused") while the pointer is over the list or its menu is open. Each shows whose it is: "this app", a
tab's shell, "Claude · tab “X”", "from tab “X”" (something started in that tab, like a dev server), "Claude · “session”" /
"from Claude · …" for claudes outside the app. Kill (on hover, or right-click: Kill…, Force kill…, Go to its tab, Copy
command / pid) asks first, then sends SIGTERM; if it's still running 3 s later the app offers a force kill (SIGKILL). Only
your own processes, never this app, and only if the pid still is the process listed (same start time).

## Icons

Papirus, loaded from the installed theme. Every clue about a session is a candidate and the strongest wins:

1. an icon pinned to the session (right-click → Change icon…, ~/.local/state/claude-sessions/icon-pins.json)
2. a [[topic]] rule on its title (whole words or phrases, no diacritics needed, "TVRound11" read as "tv round 11"), then an
   installed app's name in it ("KDE", "Slack", no rule needed; common words such as "code" or "zoom" never count)
3. a pin on another session of the same project (git root or project folder; icon-pin-dirs.json): pin one, the rest follow
4. a [[topic]] rule or app name on the folder's name (~/StudioProjects/password-manager → password)
5. the [[project]] type, from marker files up to the git root
6. a `general = true` topic ("repo", "rust", "claude"), then a [[place]] by location, then the default

Change icon… shows the session's candidates with why (hover), and an All icons tab: every installed icon, by category,
filtered as you type. Rules: ~/.config/claude-sessions/icons.toml (written with the defaults on first run; saved edits are
picked up within ~2 s; a file that doesn't parse keeps the old rules; a file still holding the first defaults gets the new
ones, the old kept as icons.toml.v1).

## Terminal

- **A tab** runs `fish -C "cl --resume ID"` in the session's folder for a fish user, else the same through `$SHELL`. `cl` is
  your own function or alias when there is one, else `claude`; `$CSA_CLAUDE` replaces it. `exit` in the shell closes the tab.
  While claude starts (a long session takes seconds) a spinner line shows what it resumes, its tokens and the seconds so far.
- **Look**: the Konsole profile's colors and font, else Ghostty's, else RobotoMono Nerd Font.
  ~/.config/claude-sessions/terminal.toml goes over that: `foreground = "#A9B7C6"`, `background = "#080808"` (`#RRGGBBAA`
  works too, alpha ignored) and/or `font-size = 18` (points); read at start and again when it changes.
- **Selecting**: drag (double-click a word, triple-click a line); it is copied when the mouse is released. Dragged past the
  top or bottom, the view scrolls through the scrollback and the selection follows, faster the farther the pointer is.
- **The wheel**: a mouse's notch is three lines, a few more when turned fast on macOS (which says how fast rather than
  counting the notches); a program that takes the wheel, as Claude does, gets three steps a notch whatever the speed and
  speeds up by itself. A trackpad moves the text with the finger. The text slides to its place in about 0.1 s, in
  Claude's view too, where the rows that moved are found by comparing the screens (`src/glide.rs`); output doesn't slide.
- **Claude's full-screen view** (the alternate screen, with drag reports on: Claude's default mouse mode) has no scrollback
  here: its conversation scrolls inside Claude. There the left button goes to Claude (press, drag, release; past the top or
  bottom reported as the first or last row), which selects, keeps scrolling the conversation while the drag stays at the top
  or bottom, and copies on release by itself (its "Copy on select" setting). Shift+drag still selects here. The right-click
  menu's Copy copies the selection here, else what Claude copied of its own (OSC 52), until the next key or plain click on the
  terminal. A plain click also goes to a program that asked for mouse reports, so Claude's "Jump to bottom" pill works.
- **Links**: Ctrl+click (⌘+click on macOS) opens one (http, https, file; OSC 8 links too); holding the key underlines the one
  under the mouse.
- **A .md file** named in the terminal opens the same way, as it reads, in a tab over Claude's terminal (Esc closes it; it
  follows the file as it changes). It is looked for in the shell's folder, the session's, and the repos Claude worked in;
  a name alone is found anywhere in those repos, the one changed last if there are several, but not when git ignores it.
  **Open** hands it to the program your system opens .md files with.
- **Files** dropped on the terminal are pasted as quoted paths. "Folder" opens the session's folder in `tre-filemanager` (or
  the older `file-manager`) when installed, else with `xdg-open`; in Finder on macOS.

## Terminal and Git windows

Each session has two tool windows in a column at the right of its terminal: **Git**, and **Terminal** under it. Each opens
and hides on its own, from the right of the status bar (beside the branch and the account) or with Ctrl+Shift+G (⌘G) and
Ctrl+`; one alone has the whole column. What is open belongs to the tab and comes back after a restart; the sizes are every
tab's. The lines at their left and between them drag, ⤢ gives one all the room, – hides it.

**Terminal**: login shells of that session, started in the repo Claude is working in, else in the session's folder.

- `+` opens another; Ctrl+Shift+D (⌘D) splits right, Ctrl+Shift+E (⌘⇧D) down; the line between two drags. A tab is named by
  the program running in it, else by its folder.
- Ctrl+Shift+W (⌘W) closes the shell typed in, not the session (in the Git window: hides it); one with a program running
  asks first. The last one closed hides the Terminal. Closing the session, or quitting, names what still runs in its shells.
- They live in the keeper as Claude's terminal does: "New build · Restart" keeps them, splits and all. A `claude` started
  in one is a session of its own and doesn't report to this one.

**Git** shows the repo Claude worked in last, whatever folder the session started in: from the files it edited and the
folders it changed to. It stays on that one while it is open; the list at the right has the session's other repos, then the
other sessions'. Everything is read with `git` itself, again every 2 s, and never takes a lock Claude's git may want.

- **Log**: branches at the left (a click: only its commits), the graph, a commit's files and details under it. Where the
  window is narrow the branches are in the Branch filter only; where it is wide (⤢) the files are at the right. Filter by
  text or hash, branch, user, date, and path (Enter). ↑/↓ move, Enter or a double click opens the first file. A right click
  on a file: "Show history". The newest 5000 commits are listed.
- **The branch in the status bar** is that of the repo Claude works in (while Git is open: of the repo shown). A click lists
  its branches, the one checked out first, with ↑ commits to push and ↓ to pull; type to search. A click on one, or Enter
  for the first that matches, shows its commits in the Log. It checks nothing out.
- **Diff**: a click on a file opens it over Claude's terminal, in a tab beside it. F7 / ⇧F7 go to the next / previous
  difference, ‹ › to the file before / after, the wheel sideways moves long lines, Esc closes it. A .md file has
  **Preview**: the file as it reads, with the repo's own pictures (those of the web aren't fetched).
- **Local Changes**: tick the files, write the message, Commit (⌘Enter, Ctrl+Enter). The ticked files are committed as they
  are on disk, whatever is staged; the rest is left alone, staged or not. New files start unticked. Hooks run, with your
  shell's PATH; when one refuses, what it said is shown, the message stays and the index is as it was. A merge is
  committed whole, once its conflicts are resolved. A file taken out of git but kept on disk (`git rm --cached`) is
  committed as gone, never as it is on disk; that takes everything staged being ticked. A message begun is kept over a
  restart, each repo's its own.
- **Push** (the ↑, or Commit and Push…) first shows the commits and where they go, and sends those: a commit made meanwhile, and
  it is shown again. Never a force push. A branch that follows none, or one of another name, goes to a branch of its own
  name.
- **Create Patch…** makes one `.patch` file of a set of commits: ⌘ click (Ctrl elsewhere) or ⇧ click picks several in the
  Log, then a right click on them, or the button beside Push. They go in oldest first, with authors and messages: `git am`
  makes the same commits elsewhere, `git apply` or an IDE takes the changes alone. A merge has no patch of its own: pick
  its commits. In Local Changes it takes the ticked files as they are on disk, new ones too, and leaves the index alone.
  It is saved where you say (Downloads at first, then the folder used last), never over a file that is there; or it is
  copied to the clipboard.
- Rollback, reset, checkout and rebase aren't here on purpose: Claude edits the same files. The Terminal beside it has them.

## Keys

Ctrl+Shift+T new · Ctrl+Shift+W close · Ctrl+Shift+Q quit · Ctrl+Shift+K search · Ctrl+Shift+J next waiting tab · Alt+1–9 tab ·
Ctrl+PgUp/PgDn prev/next · Ctrl+Shift+B tree · Ctrl+` Terminal · Ctrl+Shift+G Git · Ctrl+Shift+D/E split right/down · Shift+PgUp/PgDn scrollback · Ctrl+Shift+C/V copy/paste · Ctrl+V with an image →
^V for Claude. In the terminal Shift+Enter sends ESC CR (newline in Claude's prompt), Shift+Tab ESC[Z. macOS: see below.

## Window, tray, restart

- **Tabs outlive the app** (as in iTerm2): a small keeper process, `claude-sessions ptyd` (src/ptyd.rs), starts each tab's
  program and holds its PTY; the app gets the PTY's fd over a Unix socket and reads and writes it directly. When a new build
  replaces the binary, the status bar offers "New build · Restart": every tab keeps running (Claude mid-turn included) and
  comes back with its screen, scrollback and state. After a crash the next start takes the tabs back too (the program redraws
  its screen; the scrollback from before is lost), and so does the first start after logging out and in again (Linux, with
  `loginctl enable-linger` if it was the last session); tabs nobody takes back within 15 min are hung up (a tab the keeper didn't answer for in time runs inside the app, and the keeper hangs
  up what it had started). The keeper leaves when no tab is left. On Linux it runs in a systemd scope of the user
  (`systemctl --user list-units --type=scope`), outside the login session, so a desktop that ends what a session left at
  logout (TRE does) spares it. On macOS each tab runs in a launchd job of its own (`claude-sessions tab`, listed by `launchctl list` as
  `local.claude-sessions.tab.…` while it runs), so Force Quit in the Dock on something a tab started ends that tab at most.
  A keeper started by an older build keeps running after "New build · Restart" and does as that build did until it exits
  (10 s after the last tab and app are gone): until then a logout (Linux) or Force Quit (macOS) can still end all the tabs.
  Its log: $XDG_RUNTIME_DIR/claude-sessions/ptyd.log. Design notes: [live-update.md](live-update.md).
- **Closing the window** keeps the app in the panel's tray (Linux, when a tray shows icons: KDE, TRE's bar; src/tray.rs). The
  tabs go on, hook events are read and notifications sent; the icon gets an amber dot while tabs wait for you. Clicking it (or
  a notification, or starting the app again) brings the window back. Its menu's Quit (or Ctrl+Shift+Q) quits for real: every
  tab gets SIGHUP and the sessions stay resumable. Without a tray, closing the window quits. While closed the app draws
  nothing (0 % CPU).
- **One app at a time** (D-Bus name io.github.ClaudeSessions): a second start shows the first one's window and leaves.
- **What comes back** on the next start: the open tabs (~/.local/state/claude-sessions/tabs.json), the window's size, position
  (not on Wayland) and the tree's width (window.ron beside it).
- **No title bar in TRE** (`XDG_CURRENT_DESKTOP=TRE`): drag the window by the tree header. Other desktops give it their own.

## Notifications and the hook

`claude-sessions install-hooks` (the install scripts run it) registers `claude-sessions hook` in ~/.claude/settings.json for
UserPromptSubmit, Stop, StopFailure, Notification, SessionStart and SessionEnd, and keeps the hooks already there. The hook
only acts in this app's tabs (env CLAUDE_SESSIONS_TAB), writes a line to $XDG_RUNTIME_DIR/claude-sessions/events.jsonl and
prints nothing.

One notification per turn when a tab you can't see finishes or needs permission, and one with the error when an API error ends
the turn (a rate limit, an overload); the tab's stub blinks. Clicking it brings you to that tab. The taskbar
entry asks for attention and shows how many tabs wait for you (the Unity launcher count, which KDE's task manager and Dash to
Dock read). On Linux they go through `notify-send`, which waits for the click for an hour: a click on an older one does nothing.

## macOS

`./scripts/install-macos.sh` builds "Claude Sessions.app" into /Applications, with the ~/.local/bin symlinks and the hook. The
same app, with these differences:

- A tab runs `$SHELL -l -c "CMD; exec $SHELL -l -i"`: a login shell (PATH from .zshenv/.zprofile, also when started from
  Finder) runs claude, then the tab stays an interactive shell in that folder. CMD = $CSA_CLAUDE, else what an `alias cl=` in
  ~/.zshrc (or .bashrc) stands for, else `claude`.
- Terminal look and font from the Ghostty config (~/.config/ghostty/config) when there is no Konsole profile; fonts found
  through Homebrew's fc-match.
- Keys: ⌘ in place of Ctrl+Shift (⌘T new · ⌘W close · ⌘K search · ⌘J next waiting · ⌘B tree · ⌘G Git · ⌘D/⌘⇧D split right/down) and of Alt (⌘1–9); ⌘⇧[ / ⌘⇧]
  prev/next tab. ⌘C copies the selection (Ctrl+C is the interrupt), ⌘V pastes (an image → ^V for Claude), ⌘←/→ line
  start/end, ⌘⌫ delete to line start. Ctrl+Shift shortcuts keep working.
- ⌥ as Meta (ESC + key: ⌥B/⌥F by word, ⌥D, ⌥.): the ⌥ named by Ghostty's `macos-option-as-alt` (left, right, true = both,
  false = none), the left one when it isn't set; the other ⌥ still types ∫ ƒ é….
- Native traffic lights over the tree header (no title bar).
- Notifications are the app's own (macOS asks once to allow them). The Dock icon bounces once and carries the number of tabs
  waiting for you. Run outside the .app, they go through `osascript` and a click doesn't reach the app.
- Hook events in ~/Library/Caches/claude-sessions/events.jsonl; claude processes found through libproc (no /proc).
- `cs` opens sessions in a new Ghostty window (its own instance, `open -na`), or Terminal.app without Ghostty or with
  `CS_TERMINAL=terminal`.
- macOS asks once for access to Desktop/Documents/Downloads (sessions run there). The install script signs the app with a
  self-signed identity it makes on first run, in a keychain of its own
  (~/Library/Keychains/claude-sessions-signing.keychain-db, not in the search list), so the grant survives rebuilds;
  `security delete-keychain` on it removes it (the next install makes a new one, and macOS asks once more).

## Drawing and memory

- Each screen row's shapes are kept, keyed by the row's cells, so a frame lays out only the rows that changed (rows that only
  scrolled up are reused). Backgrounds go first and text over them, so a glyph reaching into the next cell isn't cut off.
- Linux draws with OpenGL; where only software GL is there, with wgpu (Vulkan, then its OpenGL). `renderer` in src/main.rs says
  why, with the measurements. macOS draws with wgpu.
- On an integrated GPU, GPU memory is system RAM, and RSS doesn't show it: the DRM fdinfo does (`drm-total-system0` in
  /proc/PID/fdinfo/N of the app's /dev/dri fds). What keeps memory down: font files mapped rather than read, sysinfo's PCI ID
  table dropped once the GPU is named, glibc's malloc limited to two arenas with its free pages given back each minute and when
  the window goes (src/mem.rs), and with wgpu its GPU memory in small blocks (`MemoryHints::MemoryUsage`).

## Build, tests, screenshots

`cargo build --release` is the install once the symlinks are there (~/.local/bin/claude-sessions points into target/release);
`./scripts/install.sh --no-build` installs the binaries already built. `./scripts/deploy.sh mac desktop hp` puts this clone's
master on each machine named (see its `--help`).

| | |
|---|---|
| tests | `cargo test --release --workspace` |
| drawing cost per frame | `cargo test --release paint_bench -- --ignored --nocapture` (`BENCH_SIZE=1900x1300`, `BENCH_FRAMES=3000`) |
| clicks against the real Claude Code (resumes a session, sends nothing) | `CSA_CLICK_SESSION=<id> CSA_CLICK_CWD=<its dir> cargo test --release claude_click -- --ignored --nocapture` |
| a real transcript's tasks, and the time to read them | `CS_TASKS_FILE=<session>.jsonl cargo test --release -p cs real_transcript -- --ignored --nocapture` |
| heap profile | `cargo build --release --features dhat-heap` (into its own `CARGO_TARGET_DIR`), run with `CSA_DHAT_SECS=60`, open dhat-heap.json in dh_view |

**Screenshots**: `CSA_SCREENSHOT=out.png CSA_SIZE=1440x900 claude-sessions` draws demo tabs and closes. Its session list is
the real one of `$HOME`: for a picture to publish, run it with a `HOME` of made-up transcripts.

| | |
|---|---|
| `CSA_SEL=N` | the demo tab selected, from 0 |
| `CSA_ASK=quit\|close\|delete\|close-delete\|kill\|force` | a confirmation |
| `CSA_LOG=1 [CSA_LOG_OPEN=1]` | the selected tab's log [and its last row's View more] |
| `CSA_TASK=N [CSA_TASK_OPEN=1]` · `CSA_TASKS=real` · `CSA_SUB_MORE=N` | a sub task · the demo tabs' real tasks · N earlier ones listed |
| `CSA_PAGE=docs/guide.md` | a .md file clicked in the selected tab's terminal |
| `CSA_CLEANUP=sessions\|trash` · `CSA_UNDO=1` | the Clean up dialog · the Undo after a delete |
| `CSA_NEW="~/Pro" [CSA_NEW_SEL=N]` | the New session dialog, that typed |
| `CSA_PICK="query" [CSA_PICK_TAB=all [CSA_PICK_CAT=apps]]` | the Change icon dialog |
| `CSA_PROCS=cpu\|mem` · `CSA_MACHINE=folded` · `CSA_LOADING=1` | the process list · MACHINE folded · a tab starting |

**A second app beside the running one**: a separate `XDG_RUNTIME_DIR` (or `CSA_PTYD_DIR`) and `HOME` give a separate keeper and
tab list; `CSA_CLAUDE=cmd` replaces claude; `CSA_RESTART_FILE=path` restarts (tabs kept) when that file appears.
