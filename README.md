<img src="assets/app-icon-128.png" width="72" align="right" alt="">

# Claude Sessions

Every [Claude Code](https://code.claude.com) session on this machine in one window: vertical tabs, each one a real
terminal running its session. Rust, egui and `alacritty_terminal`; Linux (Wayland, X11) and macOS.

![The session tree beside a tab's terminal](docs/images/main.png)

- **What each session is doing**: Running, Waiting for you, or working in the background, with a notification when a
  tab you can't see finishes or needs permission.
- **Every past session** below the open ones, searchable; a click resumes it in its folder.
- **How full the context is**, against the session's own auto-compact window.
- **Sub tasks**: the agents, shells, monitors and workflows a session started, live, one click from their output.
- **A Terminal and a Git window in each session**, laid out as Android Studio's: shells in tabs and splits, the commit
  graph, side-by-side diffs, commit, push and patch files, on the repo Claude is working in.
- **Markdown as it reads**: Claude's replies in the log and in a sub task, and .md files: a repo's, or one clicked in a terminal.
- **Tabs survive a restart**: install a new build, or crash, and Claude goes on mid-turn.
- **Accounts**: the whole machine, or a single tab, on another saved token.
- **`cs`**, the same list in a terminal ([cs/README.md](cs/README.md)).

| The session's log: each request and its answer | A sub task, followed while it runs |
|---|---|
| ![The session log](docs/images/log.png) | ![An agent's steps](docs/images/task.png) |

The log and the sub tasks are read from the files Claude Code writes: no model call, no tokens.

## Install

**macOS, Apple Silicon**: [download the .dmg](https://github.com/PrimarchDatNT/claude-sessions/releases/download/v0.1.0/Claude-Sessions-0.1.0-macos-arm64.dmg)
(0.1.0, macOS 11+) and drag the app into Applications. It isn't notarized, so macOS blocks the first launch: the
[release page](https://github.com/PrimarchDatNT/claude-sessions/releases/latest) says how to open it and add the Claude Code hook.

**From source** (Linux, any Mac, and the `cs` picker): Rust 1.96+ and Claude Code.

```sh
git clone https://github.com/PrimarchDatNT/claude-sessions && cd claude-sessions
./scripts/install.sh         # Linux: ~/.local/bin, launcher entry, Claude Code hook
./scripts/install-macos.sh   # macOS: "Claude Sessions.app" in /Applications, the same hook
```

The Linux script needs `rsvg-convert` for the icon; the Papirus icon theme gives sessions their icons (optional). A tab
runs `cl` when your shell defines it, else `claude`.

## Keys

| Linux | macOS | |
|---|---|---|
| Ctrl+Shift+T / W | ⌘T / ⌘W | new session / close the tab |
| Ctrl+Shift+K | ⌘K | search |
| Ctrl+Shift+J | ⌘J | next tab waiting for you |
| Alt+1–9 | ⌘1–9 | go to a tab |
| Ctrl+PgUp / PgDn | ⌘⇧[ / ⌘⇧] | previous / next tab |
| Ctrl+Shift+B | ⌘B | fold the tree into icons |
| Ctrl+` | Ctrl+` | the session's Terminal (again: hide it) |
| Ctrl+Shift+G | ⌘G | its Git window |
| Ctrl+Shift+D / E | ⌘D / ⌘⇧D | split the shell right / down |
| Shift+Enter | Shift+Enter | a new line in Claude's prompt |

## Architecture

```mermaid
flowchart TB
  keeper["<b>Keeper</b><br/>claude-sessions ptyd"]
  claude["<b>shell + claude</b><br/>one per tab"]
  events[("events.jsonl")]
  files[("transcripts<br/>~/.claude/projects")]
  subgraph app["claude-sessions, the window"]
    term["<b>Terminals</b><br/>alacritty_terminal"]
    readers["<b>Reader threads</b><br/>sessions, log, sub tasks, git"]
    model["<b>Model</b><br/>tabs, sessions, settings"]
    draw["<b>Draw</b><br/>tree, terminal, dialogs"]
  end

  keeper -.->|the PTY's fd| term
  keeper -->|starts it, holds its PTY| claude
  claude <-->|bytes| term
  claude -->|its hook: prompt, stop, permission| events
  claude -->|writes| files
  model ---|follows it| events
  files --> readers
  readers --> model
  term --> draw
  model <-->|"shown / Act"| draw
```

- **The keeper** starts each tab's program and holds its PTY, then hands the PTY's file descriptor to the window. Output
  never goes through it, and a window that goes away leaves the sessions running for the next one
  ([docs/live-update.md](docs/live-update.md)).
- **Status comes from Claude Code's hooks.** The hook adds a line to a file and prints nothing, so it can't change what
  Claude does; the window follows that file.
- **Everything else comes from the transcripts**, read by the `cs` library that both programs share: only the bytes
  added since the last read, never on the thread that draws.
- **Drawing changes nothing.** It records what you did as an `Act`, applied to the `Model` once the frame is drawn.

| | |
|---|---|
| `src/app/` | the window: what it knows (`model`, `tab`), what is on screen (`view`), what you can do (`act`), what does it (`tabs`, `accounts`, `git_jobs`, `trash`, `quit`), what goes on by itself (`tick`) |
| `src/app/ui/` | its drawing, `impl Draw`: the tree, the status bar, the dialogs |
| `src/gitui/` · `git.rs` · `diff.rs` · `graph.rs` | the Git window · git itself · a patch as two sides · the commit graph |
| `src/page.rs` · `md.rs` · `beside.rs` | a Markdown file as it reads · Markdown · what opens beside Claude |
| `src/toolwin.rs` · `shells.rs` · `widgets.rs` | the tool windows' frame · how their shells are laid out · parts the views share |
| `src/term/` | the terminal: its program (`mod`), pointer and keyboard (`input`, `keys`), drawing (`paint`), colours and font (`look`), links, the screen kept over a restart (`snapshot`) |
| `src/ptyd.rs` | the keeper and its protocol |
| `src/hooks.rs` | the Claude Code hook and the file it writes |
| `src/subtasks.rs`, `src/reader.rs` | sub tasks, and files followed on a thread |
| `src/tokens.rs` · `sysmon.rs` · `icons.rs` · `tray.rs` · `notify.rs` | accounts · machine load · session icons · tray · notifications |
| `cs/` | the session index, log and task parsers, the trash; the `cs` program |

## More

- [docs/guide.md](docs/guide.md): every feature in detail, macOS, configuration files, tests and screenshots
- [CLAUDE.md](CLAUDE.md): the rules the code keeps, and the test that checks each

License: GPL-3.0-or-later ([LICENSE](LICENSE)).
