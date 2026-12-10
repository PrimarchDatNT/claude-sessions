# Rules for agents in this repo

Each rule is paired with what enforces it. A rule broken again with nothing enforcing it gets a check, not more text.

| Rule | Enforced by |
|---|---|
| Only `cs::log::user_row` decides what the person typed on a transcript line, either a request or a `! command`. The session list reads it through `cs::log::typed`. The two never keep separate lists of tags, flags or line types. | `cargo test -p cs prompt_tests` |
