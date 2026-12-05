# cs: Claude Code sessions, every project dir

`cs` lists every Claude Code session on this machine (~/.claude/projects). Enter opens the chosen one in a **new
terminal window**, in the session's own directory, running `cl --resume <id>`; then cs quits.

- Columns: last activity, dir, title (/rename → Claude's auto title → last prompt), git branch, last-turn context size
  (yellow ≥200k, red ≥400k: resuming re-sends all of it every turn), ● = open in another claude process now.
- Keys: Enter open (resume) · n new session in that dir · / filter (diacritics optional) · g group by dir · r reload · q quit.
  A session that is already open needs Enter twice.
- Window: `setsid -f <terminal> --workdir DIR -e fish -C "cl --resume ID"` for a fish user, else
  `-e $SHELL -l -c "'$SHELL' -i -c 'cl --resume ID'; exec $SHELL -l -i"`, detached from cs. After claude exits the window
  stays a shell in that dir. Terminal = $CS_TERMINAL, else `terminal =` in ~/.config/tre/config (konsole-zed), else konsole.
  macOS: a new Ghostty window (or Terminal.app).
- Claude command = $CS_CLAUDE, else `cl` (a fish function, or an alias/function in ~/.zshrc or ~/.bashrc: claude
  --dangerously-skip-permissions) if it exists, else `claude`.
- Index: reads only new bytes of each JSONL, cache ~/.cache/cs/index.json (cold ~0.8 s for 1.8 GB, then ~5 ms).
- Hidden: `claude -p` (sdk-cli) sessions, empty sessions, subagent transcripts; duplicates from symlinked project folders.
- Launcher: `~/.local/share/applications/claude-sessions.desktop` ("Claude sessions" in TRE) runs cs in its own window,
  which closes when cs quits.

Build: `cargo build --release` (binary symlinked to ~/.local/bin/cs). `cs --list` prints the list without the TUI.
