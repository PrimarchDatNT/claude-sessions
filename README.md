# cs: Claude Code sessions, every project dir

`cs` lists every Claude Code session on this machine (~/.claude/projects) and resumes the chosen one in its own directory.

- Columns: last activity, dir, title (/rename → Claude's auto title → last prompt), git branch, last-turn context size
  (yellow ≥200k, red ≥400k: resuming re-sends all of it every turn), ● = open in another claude process now.
- Keys: Enter resume · t new Konsole tab (same window) · n new session in that dir · o cd only · / filter (diacritics optional)
  · g group by dir · r reload · q quit. A running session needs Enter twice.
- Index: reads only new bytes of each JSONL, cache ~/.cache/cs/index.json (cold ~0.8 s for 1.8 GB, then ~5 ms).
- Hidden: `claude -p` (sdk-cli) sessions, empty sessions, subagent transcripts; duplicates from symlinked project folders.

Pieces outside this repo:
- `~/.config/fish/functions/cs.fish`: runs `cs --emit FILE`, then cd + `cl --resume ID` in the shell (so you stay in the dir).
- `~/.config/fish/conf.d/cs-pending.fish`: a tab opened with `t` runs the queued command from ~/.cache/cs/pending.tsv
  (Konsole blocks D-Bus runCommand unless its security-sensitive API is enabled).
- `~/.local/share/applications/claude-sessions.desktop`: "Claude sessions" in the TRE launcher.

Env: `CS_CLAUDE` (claude command, fish function sets `cl`), `CS_TERMINAL` (outside Konsole, default `konsole`).
Build: `cargo build --release` (binary symlinked to ~/.local/bin/cs).
