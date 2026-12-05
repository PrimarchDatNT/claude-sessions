# Claude Sessions

Every Claude Code session on this machine, in one place. Two programs share one session index
(`cs/src/lib.rs`: scans `~/.claude/projects/*/<id>.jsonl` incrementally, cache `~/.cache/cs/index.json`):

- **`claude-sessions`** (GUI, this crate): vertical tabs, each tab a terminal running the session. Details below.
- **`cs`** (TUI, `cs/`): list every session, Enter opens it in a new terminal window. See [cs/README.md](cs/README.md).

```sh
./scripts/install.sh   # cargo build --release, ~/.local/bin symlinks, icon, launcher entry, Claude Code hook
```

Linux/Wayland (written for the TRE session, works on any compositor); needs Rust 1.85+, `rsvg-convert` for the icon,
fish with a `cl` function (or set `claude` as the command, see `claude_cmd`), Papirus for session icons (optional).

### macOS

```sh
./scripts/install-macos.sh   # cargo build --release, "Claude Sessions.app" in /Applications, ~/.local/bin symlinks, hook
```

Same app, with these differences (Rust 1.85+, `brew install librsvg` for the icon):
- A tab runs `$SHELL -l -c "CMD; exec $SHELL -l -i"`: a login shell (PATH from .zshenv/.zprofile, also when started
  from Finder) runs claude, then the tab stays an interactive shell in that dir. CMD = $CSA_CLAUDE, else what an
  `alias cl=` in ~/.zshrc (or .bashrc) stands for, else `claude`.
- Terminal look and font from the Ghostty config (~/.config/ghostty/config: background, foreground, palette, font-family,
  font-style, font-size) when there is no Konsole profile; fonts found through Homebrew's fc-match.
- Keys: ⌘ in place of Ctrl+Shift (⌘T new · ⌘W close · ⌘K search · ⌘J next waiting · ⌘B tree) and of Alt (⌘1–9);
  ⌘⇧[ / ⌘⇧] prev/next tab. ⌘C copies the selection (Ctrl+C is the interrupt), ⌘V pastes (an image → ^V for Claude),
  ⌘←/→ line start/end, ⌘⌫ delete to line start. Ctrl+Shift shortcuts keep working.
- ⌥ as Meta (ESC + key: ⌥B/⌥F by word, ⌥D, ⌥.): the ⌥ named by Ghostty's `macos-option-as-alt` (left, right, true =
  both, false = none), the left one when it isn't set; the other ⌥ still types ∫ ƒ é….
- Native traffic lights over the tree header (no title bar); "Folder" / "Show in Finder" opens Finder.
- Notifications are the app's own (macOS asks once to allow them): a click brings you to that tab. The Dock icon
  bounces once and carries the number of tabs waiting for you. Run outside the .app (no bundle), they go through
  `osascript` and a click doesn't reach the app.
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

- Tree: OPEN (open terminals: status Running as a green pill / Waiting as a yellow one / nothing when idle, ctx, Alt+N) and RECENT (every other session,
  from the `cs` index; ● = open in a claude outside the app). Flutter-style connector lines. The selected tab shows its
  details inline: model, prompts, start, size, ctx bar, id/pid, buttons /compact · New session · Folder · Close.
- A tab runs `fish -C "cl --resume ID"` in the session's dir (`cl` = claude --dangerously-skip-permissions);
  `exit` in the shell closes the tab. Closing the app sends SIGHUP to every tab (claude exits; sessions stay resumable).
- Status from Claude Code hooks: `claude-sessions install-hooks` registers `claude-sessions hook` for UserPromptSubmit,
  Stop, Notification, SessionStart, SessionEnd. The hook only acts in this app's tabs (env CLAUDE_SESSIONS_TAB), writes a
  line to $XDG_RUNTIME_DIR/claude-sessions/events.jsonl, prints nothing. Desktop notification (notify-send) once per
  turn when a tab you can't see finishes or needs permission; the tab's stub blinks. Clicking the notification brings
  you to that tab; the taskbar entry asks for attention and shows how many tabs wait for you (the Unity launcher count,
  which KDE's task manager and Dash to Dock read).
- The session list is rescanned every 3 s on a thread of its own; the `cs` index is written only when a file changed.
- Open tabs are saved to ~/.local/state/claude-sessions/tabs.json and reopened on start.
- Files dropped on the terminal are pasted as quoted paths; "Folder" / right-click opens the dir in `file-manager`.
- Keys: Ctrl+Shift+T new · Ctrl+Shift+W close · Ctrl+Shift+K search · Ctrl+Shift+J next waiting tab · Alt+1–9 tab ·
  Ctrl+PgUp/PgDn prev/next · Shift+PgUp/PgDn scrollback · Ctrl+Shift+C/V copy/paste · Ctrl+V with an image → ^V for Claude.
  In the terminal Shift+Enter sends ESC CR (newline in Claude's prompt), Shift+Tab ESC[Z.
- No title bar: drag the window by the tree header. Ctrl+Shift+B (or « / ») folds the tree into a 56 px icon rail.
- Asks before stopping Claude mid-turn: closing the window (or ⌘Q, the Dock's Quit, logout on macOS) while a tab is
  Running, or closing such a tab (Close, Ctrl+Shift+W). Enter confirms, Esc cancels; Waiting and idle tabs close at once.
- Window size, position (where the system allows it: not on Wayland) and the tree's width come back on the next start
  (~/.local/state/claude-sessions/window.ron); screenshot and test runs (CSA_SCREENSHOT/SIZE/DEMO/OPEN) leave it alone.
- Icons: Papirus, loaded from the installed theme. Order: icon pinned to the session (right-click → Change icon…, saved in
  ~/.local/state/claude-sessions/icon-pins.json) → [[project]] files in its dir → [[topic]] words in its title (whole words,
  no diacritics needed) → [[place]] by location → default. Rules: ~/.config/claude-sessions/icons.toml (written with the
  defaults on first run; saved edits are picked up within ~2 s; a file that doesn't parse keeps the old rules).

Build: `cargo build --release` (~/.local/bin/claude-sessions is a symlink). Tests: `cargo test --release`.
Screenshot check without touching real sessions: `CSA_SCREENSHOT=out.png CSA_SIZE=1440x900 claude-sessions` (demo tabs;
`CSA_ASK=quit` or `close` draws the confirmation).
