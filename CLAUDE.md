# Rules for agents in this repo

Each rule is paired with what enforces it. A rule broken again with nothing enforcing it gets a check, not more text.

| Rule | Enforced by |
|---|---|
| Only `cs::log::user_row` decides what the person typed on a transcript line, either a request or a `! command`. The session list reads it through `cs::log::typed`. The two never keep separate lists of tags, flags or line types. | `cargo test -p cs prompt_tests` |
| Reads of every transcript or of a whole one run on a thread from `cs::Blocking::spawn`, never on a window's UI thread. | the compiler: `load_sessions`, `scan` and `Log::update` take `&cs::Blocking`; `cargo test sources_follow_the_rules` (no `Blocking::no_window` in the GUI) |
| A claude started from here inherits neither Claude Code's markers nor a tab's `CLAUDE_SESSIONS_TAB`, and the hooks of a claude started by a tab's claude don't report to the tab. | `cargo test parent_claude_markers_are_recognized`, `cargo test nested_tests` |
| Windows other than the main one are deferred viewports. KWin's empty preedits don't reach egui while nothing is being composed. | `cargo test sources_follow_the_rules`, `cargo test empty_preedits_are_dropped_unless_composing` |
