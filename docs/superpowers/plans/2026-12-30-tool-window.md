# Tool window (Terminal, Git) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Each session tab gets a tool window at the bottom with its own shells (tabs, splits) and Android Studio's Git window (log, diff, local changes, commit, push).

**Architecture:** Shells are `term::Terminal`s in a layout tree held by the `Tab` (Model), started through the PTY keeper with ids from `next_id`. Git is read by one `cs::Blocking` thread that is told what is on screen (`Git::want`) and sends back parsed data (`Git::poll`), as `subtasks::Watch` does; commit and push run on a thread of their own. The Git window's drawing is free functions over `&git::Data` and a `GitView` kept in the View; what changes anything is an `Act`.

**Tech Stack:** Rust 2024, egui 0.37, alacritty_terminal 0.26, the `git` CLI. No new dependency.

**Spec:** docs/superpowers/specs/2026-12-30-tool-window-design.md

## Global Constraints

- CLAUDE.md of the repo: every rule there, and its tests stay green (`drawing_only_records_acts`, `the_model_changes_only_through_mut`, `every_act_has_a_test`, `sources_follow_the_rules`).
- `GIT_OPTIONAL_LOCKS=0` on every git read. Nothing but Commit and Push writes to a repo.
- ptyd `VERSION` stays 2; no Req/Resp changes.
- New fields of `Saved` have `#[serde(default)]`.
- UI text in English; action buttons `cta()`, others `plain()`; both macOS and Linux build.
- No commit or push of this repo without the user's word: the "Commit" step of each task is a green `ck --workspace` instead.
- Baseline before the work: 175 passed, 1 failed (`claude_spinner_is_drawn_as_braille`).

## Review Focus

1. Paths with spaces, quotes, non-ASCII letters (`Tiến độ.md`), a leading `-` or a `:` : listed, diffed and committed as they are (Task 5, 9: `-z`, `--literal-pathspecs`, `--`).
2. A repo with no commit yet, a detached HEAD, a branch without upstream, a worktree (`.git` is a file): each shows, none panics (Task 5).
3. A staged change to a file that isn't ticked: still staged and uncommitted after Commit (Task 9).
4. A tab closed, a shell that exits, or a repo deleted while its data is being read or drawn (Tasks 2, 6).
5. A file with no newline at its end, CRLF, tabs, a 1 MB single line (Task 7).

---

### Task 1: The layout of shells

**Files:** Create `src/shells.rs`; `mod shells;` in `src/main.rs`. Tests in the file.

**Interfaces — produces:**
- `struct Shells<P> { pub groups: Vec<Group<P>>, pub sel: usize }` (Default: empty), `struct Group<P> { pub root: Node<P>, pub focus: u64 }`, `enum Node<P> { Pane(P), Split(Box<Split<P>>) }`, `struct Split<P> { pub down: bool, pub at: f32, pub a: Node<P>, pub b: Node<P> }`, `trait HasId { fn id(&self) -> u64 }`.
- `Shells::{is_empty, panes() -> Vec<&P>, panes_mut() -> Vec<&mut P>, get(u64) -> Option<&P>, get_mut, shown() -> Option<&Group<P>>, focused() -> Option<&P>, add(P), split(at: u64, down: bool, P) -> Result<(), P>, remove(u64) -> Option<P>, focus(u64)}`: `remove` gives the closed pane's space to its sibling and the focus to the nearest pane; `focus` selects the pane's group too.
- `fn rects(root: &Node<P>, area: Rect) -> (Vec<(u64, Rect)>, Vec<Bar>)`, `struct Bar { pub path: Vec<bool>, pub rect: Rect, pub down: bool, pub area: Rect }`, `Node::set_at(&[bool], f32)`; 1 px bars, `at` kept in 0.1..=0.9.
- `enum Saved { Pane{sid, cwd}, Split{down, at, a, b} }` (serde), `SavedShells { groups: Vec<(Saved, u64 focus index)>, sel }`, `Shells::saved(&self, f: impl Fn(&P) -> Option<(u64, String)>)`, `Shells::restore(SavedShells, impl FnMut(u64, String) -> Option<P>)`: a pane that doesn't come back is left out as `remove` would.

- [ ] Tests first: `splits_nest_and_closing_gives_the_space_back`, `the_focus_moves_to_the_neighbour`, `rects_fill_the_area` (sum of areas + bars = area; three panes), `a_layout_comes_back_without_the_shells_that_ended`, `the_last_pane_gone_leaves_nothing`.
- [ ] Implement; `ck -- shells`.

### Task 2: Shells in a tab

**Files:** Modify `src/app.rs` (Tab, Saved, Act, Outside, App, tick, take_back, restart, whose), `src/term.rs` (`Terminal::job(&self) -> Option<String>`: the name of the program running in the shell).

**Interfaces — produces:**
- `Tab { shells: Shells<Pane>, tool: Option<Tool>, tool_max: bool, … }`, `struct Pane { id: u64, sid: Option<u64>, cwd: String, term: Terminal, job: Option<String> }`, `enum Tool { Terminal, Git }` (serde).
- Acts: `Tool(u64 tab, Option<Tool>)`, `ToolMax(u64)`, `ShellNew(u64)`, `ShellSplit(u64 tab, u64 pane, bool down)`, `ShellClose(u64 pane)` (asks when `job`), `ShellCloseNow(u64 pane)`, `ShellSel(u64 tab, usize group)`, `ShellBar(u64 tab, Vec<bool>, f32)`.
- `Outside::shell_program(&mut self) -> (String, Vec<String>)`; `App::spawn(ctx, id, cwd, program, env)` shared by `spawn_tab` and the shells (a shell's env has no `ENV_TAB`).
- `Saved.shells: SavedShells`, `Saved.tool`, `Saved.tool_max`.

- [ ] Tests first (act_tests): `act_tool` (opening Terminal on a tab with no shell starts one in the session's folder; again: hidden, the shell kept), `act_tool_max`, `act_shell_new`, `act_shell_split`, `act_shell_close` (with a job: asked), `act_shell_close_now` (last pane: the window hides), `act_shell_sel`, `act_shell_bar`; `a_shell_that_exits_leaves_the_layout`; `a_shell_does_not_report_to_the_tab` (env); `closing_a_tab_counts_its_shells_jobs` (`at_stake`); `tabs_json_keeps_the_shells`; `shells_outlive_a_restart` with `ptyd::tests::start_keeper` (spawn, snapshot, adopt through `Saved`).
- [ ] Implement. `at_stake` adds `terminal: NAME` for each pane's job (`job` read once a second in `tick`).

### Task 3: The tool window drawn

**Files:** Modify `src/app.rs`; create `src/toolwin.rs` (header, switches, icons, pane frames).

- Panel `tool` at the bottom of the central area: height `UiPrefs.tool_h` (default 300, 120..=area − 120), maximized: all of it. Header 32 px. The upper area keeps log / task / Claude.
- `App::shells_panel(&mut self, ui, …)` draws the panes (as `term_panel`, lent the terminals); the focused pane has a 1 px accent line on top when there are two or more.
- `View.shell_focus: Option<u64>`: the pane with the keyboard at the end of the last frame; `hit(W)` closes it instead of the session, `hit(D)` splits it.
- Keys: Ctrl+` Terminal, `hit(G)` Git, `hit(D)` right, down ⌘⇧D (consumed before `hit(D)`) or Ctrl+Shift+E.
- Demo: `CSA_TOOL=terminal|git`, `CSA_TOOL_MAX=1`, `CSA_SPLIT=N`.

- [ ] Tests first: `cmd_w_in_a_shell_closes_the_shell`, `ctrl_backtick_toggles_the_terminal`, `the_tool_window_leaves_claude_its_place` (Claude's terminal gets fewer lines; maximized: not drawn, `covered`).
- [ ] Implement, screenshot, compare with the mockup.

### Task 4: Where a session worked

**Files:** Create `cs/src/worked.rs`.

- `#[derive(Default, Clone)] pub struct Worked { pub dirs: Vec<String>, offset: u64 }` newest first; `update(&mut self, &Blocking, &Path) -> io::Result<bool>`: the `cwd` of every line, the folder of each `Edit`/`Write`/`MultiEdit`/`NotebookEdit` `file_path`/`notebook_path`.
- `pub fn repo_of(dir: &Path) -> Option<PathBuf>`: the nearest parent (itself included) with a `.git` (folder or file).

- [ ] Tests: `folders_newest_first`, `follows_a_growing_transcript`, `a_text_that_quotes_a_path_is_not_an_edit`, `a_worktree_is_a_repo`.

### Task 5: Reading git

**Files:** Create `src/git.rs`. Tests on temp repos made with the `git` CLI (own config through `GIT_CONFIG_GLOBAL=/dev/null`).

- `git(root, args) -> Command` (env: `GIT_OPTIONAL_LOCKS=0`, `GIT_TERMINAL_PROMPT=0`, `LC_ALL=C`, `--literal-pathspecs`, `-c core.quotepath=off`, stdin null). A git that changes the repo passes neither `LC_ALL` nor `--literal-pathspecs`: its hooks would inherit them (paths go as `:(literal)…`).
- `struct Commit { hash, parents: Vec<String>, author, email, time: i64, subject, body }`, `enum RefKind { Local, Remote, Tag }`, `struct Ref { kind, name, hash, upstream: Option<String>, ahead: u32, behind: u32, gone: bool }`, `struct Log { head: Option<String>, branch: Option<String>, refs, commits, more: bool }`.
- `enum Change { Added, Modified, Deleted, Untracked, Conflict }`, `struct File { path, old: Option<String>, change, added: Option<u32>, deleted: Option<u32> }` (None: binary).
- `log(b, root) -> Result<Log, String>` (`--topo-order`, 5000 + 1), `commit_files(b, root, hash)` (against the first parent, the empty tree for a root commit), `local(b, root) -> Result<Local, String>` (`struct Local { files: Vec<File>, merging: bool }`), `patch(b, root, &DiffOf) -> Result<Patch, String>` with `enum DiffOf { Commit{hash, path, old}, Local{path, old, untracked} }`, `enum Patch { Text(String), Binary, Large }`.

- [ ] Tests: `reads_a_log_with_branches_and_a_merge`, `an_empty_repo_and_a_detached_head`, `ahead_and_behind`, `odd_file_names`, `local_changes_of_every_kind` (staged, unstaged, untracked, deleted, renamed, conflict), `patches` (root commit, merge, untracked, binary, large), `reading_takes_no_lock` (a held `index.lock` doesn't fail `local`).

### Task 6: The reader

**Files:** `src/git.rs` (`Git`), `src/app.rs` (Model.git, tick).

- `struct Want { tab: u64, transcript: Option<String>, cwd: String, others: Vec<String>, pick: Option<String>, commit: Option<String>, diff: Option<DiffOf>, path: String }`.
- `struct Data { repos: Vec<String>, others: Vec<String>, root: Option<String>, log: Option<Log>, local: Option<Local>, files: Option<(String, Vec<File>)>, patch: Option<(DiffOf, Patch)>, paths: Option<(String, HashSet<String>)>, err: Option<String> }`; `Git::{new(ctx, run), want(Option<Want>), poll() -> bool, refresh(), data: Data}`. Model field `git: Git`; its `&self` methods listed in the rule test.
- The thread reads again every 2 s and sends only what changed (compared by value).

- [ ] Tests: `the_reader_follows_a_repo` (a commit made outside shows up), `nothing_is_read_while_hidden`, `another_repo_starts_afresh`, `a_repo_that_goes_away_says_so`.

### Task 7: The diff's model

**Files:** Create `src/diff.rs`.

- `parse(patch: &str) -> Diff`; `struct Diff { left: Vec<Line>, right: Vec<Line>, blocks: Vec<Block>, segs: Vec<(usize, usize)>, rows: Vec<[usize; 3]> }`, `struct Line { no: Option<u32>, text: String, kind: Kind, mark: Option<Range<usize>> }`, `enum Kind { Same, Added, Deleted, Modified, Gap }`; `Diff::at(v: f32) -> (f32, f32)`; `fn colours(text: &str) -> Vec<(Range<usize>, Tint)>` with `enum Tint { Comment, Text, Number, Keyword, Call }`. Tabs become 4 spaces, a trailing CR goes, a line is cut at 2000 characters.

- [ ] Tests: `pairs_changes_and_folds_the_rest`, `marks_the_changed_part_on_char_borders` (Vietnamese), `both_sides_end_together`, `colours_cover_no_byte_twice`, `odd_lines` (no newline at end, CRLF, 1 MB line).

### Task 8: The Git window drawn

**Files:** Create `src/graph.rs` (lanes), `src/gitui.rs`; modify `src/app.rs`.

- `graph::lanes(&[&Commit]) -> Vec<Row>` with `struct Row { at, colour, before: Vec<Option<(…)>>, to: Vec<(usize, usize)>, width }` as in the mockup's `layout`; `graph::reach(&Log, from) -> HashSet<usize>`.
- `gitui::GitView` per repo root (`View.git: HashMap<String, GitView>`): sub tab, filters, selection, folds, column widths, ticks, message. `gitui::window(ui, &Data, &mut GitView, &Palette, …) -> Vec<Ask>`; `gitui::DiffView { of: DiffOf, … }` in `View.diff_view`, `gitui::diff(ui, …)`.
- `Act::GitRepo(u64 tab, Option<String>)`. Selecting a commit or file is the View's (no Act).
- Esc closes the diff through `esc_release`; the tab strip `Claude | file` shows only while a diff is open.

- [ ] Tests: graph `lanes_of_a_merge`, `a_lane_is_reused`; gitui (drawn on a headless context) `a_click_on_a_file_opens_its_diff`, `esc_closes_the_diff`, `filters`, `the_list_draws_only_its_visible_rows`; `act_git_repo`.
- [ ] Screenshots against the mockup: log, filter, diff, max.

### Task 9: Commit and push

**Files:** `src/git.rs`, `src/gitui.rs`, `src/app.rs`.

- `commit(b, root, files: &[File], message, merging) -> Result<String, String>`: `add -A` then `commit --only` with `--pathspec-from-file=- --pathspec-file-nul`; merging: all, no pathspec, refused with conflicts. `push_plan(b, root) -> Result<Push, String>` (`struct Push { branch, to: String, remote: String, new_branch: bool, commits: Vec<String> }`), `push(b, root, &Push)`.
- Run with the login shell's PATH (`login_path()`, read once), `GIT_EDITOR=true`.
- Acts: `Commit(String root, Vec<File>, String message, bool push)`, `PushAsk(String root)`, `PushNow(String root)`; `Outside::git` (tests: the real git, in the test's own repo). One at a time (`Model.git_job: Owned<…>`); the message is cleared only when the commit succeeded.

- [ ] Tests in git.rs: `commits_only_the_ticked_files`, `commits_a_deletion_and_a_new_file`, `a_failing_hook_says_why_and_commits_nothing`, `a_merge_commits_everything`, `pushes_to_the_upstream_and_a_new_branch_to_origin`, `a_refused_push_says_why`; act_tests `act_commit`, `act_push_ask`, `act_push_now`.

### Task 10: Docs, whole check, review

- [ ] README.md, docs/guide.md (tool window, keys), CLAUDE.md (rules that gained files), docs/live-update.md (shells kept).
- [ ] `ck --workspace`, `rust-lint`, a cargo check for Linux if a target is there, screenshots of every state, a fresh reviewer on the whole diff.
