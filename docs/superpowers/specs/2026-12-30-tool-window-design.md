# Tool window: Terminal and Git, as in Android Studio

Design, 30-12-2026. Approved from a clickable mockup ("ok làm đi, có cả commit trong app").

## What and why

A session's work goes on beside Claude: a shell to try things, the commits and the diff of what Claude did. Today that
means another terminal app and another git client. Each session tab gets a tool window at the bottom, laid out as
Android Studio's: **Terminal** (shells of that session, in tabs and splits) and **Git** (Log, Local Changes, Commit,
Push). Claude stays above it.

## Goals

- A shell inside the session, one key away, that survives "New build · Restart" as Claude's terminal does.
- Android Studio's Git window: branch tree, commit graph, changed files, commit details, side-by-side diff.
- Commit and push without leaving the app.
- The repo shown is the one Claude is working in, also when the session was started elsewhere (37 of 57 sessions of the
  last 3 weeks started outside a repo; 14 edited files in two or more).

## Not goals

- Rollback, reset, checkout, rebase, amend, force push, stash, branch editing: a misclick there loses work while Claude
  edits the same tree. The shell beside it does them.
- A merge tool, blame, a file editor.
- Syntax colouring that needs a grammar per language: the diff colours strings, numbers, comments and common keywords.
- Markdown rendering and the app lock: designs of their own, after this.

It has failed if: a click in the Git window changes files or history other than through Commit and Push; a shell or a
running dev server dies on "New build · Restart"; the UI thread waits for git; ⌘W in a shell closes the Claude session.

## Approaches

Changed on 30-12-2026, after use: the user asked for the tools in a column at the right, both at once, Git over the
Terminal, their buttons at the right of the status bar. So it is 2 now, and a log in a narrow column is stacked: the commits over the commit's files and message, the branches left to
the Branch filter under 600 px. From 860 px (maximized, or dragged) it is side by side as drawn below.

1. **A tool window at the bottom, both tools in it, the diff in the upper area** (picked first, from the mockup). The commit
   list and the diff are visible together, and it is the layout asked for. The terminal gets shorter while it is open.
2. A side pane right of Claude: keeps Claude's height, but a log with graph, author and date needs the width.
3. The Git window in place of the terminal, as the session log is: simplest, but Claude is hidden while you read a diff.

Git is read with the `git` CLI (5–32 ms per call on the largest repos here), not libgit2: it honours the user's config,
hooks, credentials and signing, and adds no dependency.

## Behaviour

**Tool windows.** Per session tab: which of the two are open, and whether one fills the area, belongs to that tab and is
kept across restarts; the column's width and Git's share of it are the same for every tab. Switches: `Terminal` and `Git`
at the right of the status bar (a click on an open one hides it), Ctrl+` for Terminal, ⌘G for Git (Ctrl+Shift+G on Linux).
Each has a header: its own tabs, then maximize and hide. The line between it and Claude drags. It stays under the
session log, a sub task or a diff when one of those is shown above.

**Terminal.** Opening it on a session with no shell starts one: the login shell, in the repo Claude is working in, else
the session's folder. `+` opens another tab; ⌘D splits right, ⌘⇧D down (Linux: Ctrl+Shift+D, Ctrl+Shift+E), any depth;
the line between two panes drags. A tab is named by the program running in its focused pane, else the shell's name.
`exit` or ⌘W closes a pane, asking first when a program runs in it; the last pane closed hides the window. Shells run in
the PTY keeper: they outlive a restart of the app, layout included. They don't carry `CLAUDE_SESSIONS_TAB`: a claude
started in one doesn't report to the session. Closing the session closes its shells; a program running in one counts
in the "Close this terminal?" and "Quit?" questions. A quit ends them, and they aren't started again.

**Git: which repo.** The repos the session worked in, newest first, from its transcript (files edited, folders changed
to) and its own folder; the selector at the right of the header picks another (these, then the other sessions' repos),
and the pick stays for that tab. None found: says so, with the selector.

**Git: Log.** Left: HEAD, Local, Remote, Tags, grouped by the prefix before `/`, the current branch amber, ↑ahead
↓behind; a click shows only that branch's commits (again: all). Middle: the filters (text or hash, branch, user, date,
path) and the commits: graph with one colour per line, subject, ref labels, author, date, hash; merges grey; with a
filter other than branch, dots in place of the graph. Right: the changed files as a tree (blue modified, green added,
grey deleted, +/− counts) over the commit's message, author, parents and the branches it is in. Up/Down move the
selection. The newest 5000 commits of all branches are listed; the list says so when there are more.

**Git: diff.** A click on a file opens it above, in a tab beside `Claude`: old left, new right, line numbers in the
middle, changes joined by ribbons, both sides scrolled together, the changed part of a changed line marked, unchanged
stretches folded. Buttons for the previous/next difference and file. Esc or ✕ closes it; a click on `Claude` keeps it.
Binary and very large files (over 1 MB of patch) say so instead.

**Git: Local Changes.** The uncommitted files as a tree with checkboxes (untracked ones apart, not ticked; conflicts
apart, not tickable), the message, `Commit` and `Commit and Push…`. Commit takes the ticked files as they are on disk,
whatever is staged, and leaves the rest alone. During a merge everything goes in one commit; it waits until no conflict
is left. Hooks run; what git says on failure is shown and nothing typed is lost. Push asks first, listing the commits
and where they go; a branch with no upstream goes to `origin` under its name. Never a force push. `Push N` shows while
commits wait to be pushed.

Everything refreshes by itself every 2 s while the Git window is on screen, and at once after Commit or Push.

## Constraints

- The repo's rules (CLAUDE.md): git and transcripts are read on `cs::Blocking` threads; drawing records Acts; one test
  per Act; one window; Esc through `app::esc_release`; model changes through `&mut` only.
- `GIT_OPTIONAL_LOCKS=0` on every read, so a refresh never takes `index.lock` from Claude's git.
- The keeper's protocol is unchanged (VERSION stays 2): a running keeper from the installed build serves the new one.
- Old tabs.json files load; an older build ignores the new fields.
- English UI text; action buttons with `cta()`, others `plain()`.
- macOS and Linux.

## Left to the builder

Module split, caches, exact sizes, demo variables for screenshots.
