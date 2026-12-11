# Rules for agents in this repo

Each rule is paired with what enforces it. A rule broken again with nothing enforcing it gets a check, not more text.

| Rule | Enforced by |
|---|---|
| Only `cs::log::user_row` decides what the person typed on a transcript line, either a request or a `! command`. The session list reads it through `cs::log::typed`. The two never keep separate lists of tags, flags or line types. | `cargo test -p cs prompt_tests` |
| Reads of every transcript or of a whole one run on a thread from `cs::Blocking::spawn`, never on a window's UI thread. A lock the UI thread takes is held only for a copy, never through a wait (the log's reader held its slot through its one-second sleep: one frame a second). | the compiler: `load_sessions`, `scan`, `Log::update` and the `update`s of `cs::tasks` (`Tasks`, `Trace`, `Output`) take `&cs::Blocking`; `cargo test sources_follow_the_rules` (no `Blocking::no_window` in the GUI); `cargo test the_reader_never_holds_the_slot_while_it_waits` |
| A claude started from here inherits neither Claude Code's markers nor a tab's `CLAUDE_SESSIONS_TAB`, and the hooks of a claude started by a tab's claude don't report to the tab. | `cargo test parent_claude_markers_are_recognized`, `cargo test nested_tests` |
| The app has one window: the session log, a sub task's view and their popups are drawn inside it (TRE shows one window of a desk at a time, and the main one hidden stood still). Esc goes to the topmost popup first, and closes the log or the task view on its release (a held Esc's repeats would reach the terminal back in its place): both through `app::esc_release`. KWin's empty preedits don't reach egui while nothing is being composed. | `cargo test sources_follow_the_rules`, `cargo test esc_closes_the_popup_then_the_log`, `cargo test esc_closes_the_popup_then_the_task`, `cargo test empty_preedits_are_dropped_unless_composing` |
