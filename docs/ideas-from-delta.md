# Ideas from Delta for claude-sessions

Status: notes, nothing built. Written 2026-12-10 from Delta's docs (https://delta.dev/docs/agents/threads and the
pages it links: core concepts, Claude Agent, Claude Code plugin, Agent Blame, privacy, data storage).

Delta (by Zed, 0.32 on 2026-12-09) is an agent workspace: a thread is a conversation plus its own copy of the repo,
threads fork into child threads, and everything syncs through Zed's servers. It can run Claude Code inside it (ACP,
with a Claude subscription). Not something to install here: its telemetry and crash reports (memory dumps that can
hold thread content) can't be turned off, every repo it opens is uploaded with its git history (Cloudflare R2),
sign-in is required and it checks for updates on every start. The ideas below are the ones that fit an app that
only reads Claude Code's own files on this machine.

## Already here, or Claude Code has it

- Rewinding the conversation and the files to an earlier point: Claude Code's `/rewind`.
- Queueing a message while Claude works, editing a sent message: Claude Code.
- Fork at the end of a session: `claude --resume ID --fork-session` (new session id, same history).
- Next waiting thread: Ctrl+Shift+J. Background activity on a row: "Background · N", the job chip.
- Thread list with state, per-thread log without the model: the tree, the Log view.

## Ideas, most useful first

### 1. Fork, and forks under their parent in the tree

Delta: `/fork` copies the conversation (and files) into a child thread; "Fork Conversation from this point" on any
message; the sidebar shows children nested under the parent, Ctrl+J browses the whole family as a tree; the child
shows a "Forked from" row linking back.

Here:
- v1, at the end: a "Fork" button in the selected tab's details (beside New session) opens a new tab running
  `cl --resume ID --fork-session` in the same dir. Nothing to write into transcripts.
- Record the family ourselves: no transcript marks a fork (searched every `.jsonl` under ~/.claude/projects for
  "forkedFrom": none). The new session's id arrives with the tab's SessionStart hook event (`src/hooks.rs`): when the
  tab was opened as a fork, store `{child: {parent, at, ts}}` in ~/.local/state/claude-sessions/forks.json and draw
  the child under its parent in OPEN/RECENT with the existing connector lines.
- v2, from a request: right-click a Log row → "Fork from here": write a copy of the transcript cut after that
  request's last reply, with a new session id, then resume it in a new tab. Check first, on a throwaway session:
  which fields must change in the copy (`sessionId` on every line, uuid/parentUuid chain, summary and
  file-history-snapshot lines), and whether `claude --resume` accepts it. The copy is a whole-transcript read: on a
  `cs::Blocking` thread (CLAUDE.md rule).
- The files: Delta forks them too. Here a fork shares the folder with its parent unless the user starts it in a git
  worktree; `claude --resume` looks the session up by the current folder's project dir, so resuming in another
  folder needs checking before offering "Fork into worktree".

Needs: `cs::log::Row` to carry the request line's `uuid` (it has n, ts, text, reply, not the uuid).

### 2. Marks: highlight a request, add a note

Delta: highlight a passage, add a note, an amber mark on the turn rail, a Highlights panel to jump back;
Cmd+click a turn marker bookmarks the turn; a note can become a comment sent to the agent ("Turn Into Comment").

Here:
- Right-click a Log row → Mark / Edit note / Remove. Stored in ~/.local/state/claude-sessions/marks.json as
  `{session_id: {request_uuid: {note, ts}}}`: keyed by uuid, not by number, so a compaction or a rewind doesn't
  move it (same need for `Row.uuid` as in 1).
- Marked rows get an amber mark in the Log (`log_row`, src/app/log.rs); a "Marks" list (a section in the tree or a
  popup like View more) lists every marked request across sessions, newest first; a click opens that session's
  tab with its Log scrolled to the row.
- "Send note to Claude": paste the note into the tab's prompt (`Terminal::paste`, src/term/mod.rs), never pressing
  Enter for the person.

Small and self-contained: start here if one evening is all there is.

### 3. Send to another tab

Delta: an agent sends its findings to another thread (`@thread`); the receiver gets a "Received Agent Message" and
acts on it. Here the person stays the one who sends:
- In the View more popup (and on a Log row's right-click): "Send to tab…" lists the open tabs; picking one pastes
  `From “<title>”, request N:` and the reply (or the request) into that tab's prompt with `Terminal::paste`
  (bracketed paste, no Enter). Moves findings between sessions without copy, switch, paste.

### 4. Session blame: which session wrote this line

Delta's Agent Blame: on any line, the thread, agent, person and commit that wrote it, and a link into the
conversation where it was written. Nothing else does this; Claude Code's transcripts hold enough to do it here.

- `cs blame FILE[:LINE]` (CLI first, a GUI view later): take the line's text; look through the transcripts of the
  sessions whose cwd holds FILE (the cs index has each session's cwd) for Edit / MultiEdit `new_string` and Write
  `content` tool calls on that path that contain it; the latest one before `git blame`'s commit time (any, when
  the line isn't committed) wins. Print the session title, request number and time, the commit, and the request's
  first line; `--open` resumes it.
- Blind spots to state in its output: edits made through Bash (sed, scripts), files the person edited by hand,
  lines changed again later by a formatter.
- Cost: a whole-transcript read per candidate session; a per-file index of edits (file → session, request, ts)
  added to ~/.cache/cs/index.json makes repeat queries instant, as the index does for the list.

### 5. Search with filters

Delta's thread finder takes `repo:`, `from:`, `after:`, `created:last week`, matches word forms (deadlock finds
deadlocks), and shows filters as chips.
- cs's `/` filter and the GUI's Ctrl+Shift+K search match plain words (`refilter`, cs/src/main.rs). Add tokens
  parsed in one place in the cs crate and used by both: `dir:`, `branch:`, `model:`, `after:` / `before:`
  (dates, `7d`), `ctx>200k`, `open` (open now). Words without a key keep matching as today.
- Full text of requests and replies is what `cc-recall` (agent-tools, BM25 over every session) already does; it
  prints text only. A `--json` there would let the GUI show its hits and open them.

### 6. A session's subagents in its Log

Delta lists subagents nested under their thread and shows their activity on the parent's row.
- Claude Code keeps them beside the session: `<project dir>/<session id>/subagents/agent-<id>.jsonl`, with
  `agent-<id>.meta.json` holding `agentType`, `description`, `model` and `toolUseId` (the parent's Task call).
- In the Log, a request whose turn ran agents could list them (type, description, status, the first line of their
  last reply) and open one's own log in the same view. `cs` hides subagent transcripts from the session list
  already; this only reads them under their parent.

### 7. Review session (lower)

Delta opens a review thread on a thread's work and posts Approve / Request changes back to it. Here: a "Review"
button that opens a new tab in the same dir with a prompt naming the session and asking for a review of its
uncommitted changes, left in the prompt for the person to send.

## Not worth taking

Cloud sync, sharing a thread with teammates, the web app, cloud runners (a server Delta runs: not this app's job);
color tags and grouping by owner (one person here); the in-app browser; Conductor import; `@Delta` help.
