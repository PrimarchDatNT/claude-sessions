//! The folders a session worked in, from its transcript: where Claude edited files, and the folders its shell moved to.
//! More than half of the sessions start outside any repo and work in one all the same: this says in which.
use memchr::memmem;
use serde_json::Value;
use std::path::{Path, PathBuf};

/// The tools that write a file, as they appear in an assistant line
const EDITS: [&[u8]; 4] = [b"\"name\":\"Edit\"", b"\"name\":\"Write\"", b"\"name\":\"MultiEdit\"", b"\"name\":\"NotebookEdit\""];
/// folders remembered: enough to hold every repo of a session that edited many
const KEEP: usize = 200;

/// Fed a transcript's lines in order (Tasks::update).
#[derive(Default, Clone)]
pub struct Worked {
    /// newest first, each once
    pub dirs: Vec<String>,
    cwd: String,
}

impl Worked {
    /// One message of the transcript (its own records left out: tasks::record); true when the newest folder changed.
    pub fn line(&mut self, line: &[u8]) -> bool {
        let mut changed = false;
        // the line's own cwd is its last one: a tool's input before it may have one too. A new one is a `cd`
        if let Some(c) = crate::json_rfind_string(line, b"\"cwd\":").filter(|c| c.starts_with('/') && *c != self.cwd) {
            changed |= self.seen(c.clone());
            self.cwd = c;
        }
        if EDITS.iter().any(|e| memmem::find(line, e).is_some()) && let Ok(e) = serde_json::from_slice::<Value>(line) {
            for p in e.pointer("/message/content").and_then(Value::as_array).into_iter().flatten() {
                if p["type"] != "tool_use" || !["Edit", "Write", "MultiEdit", "NotebookEdit"].iter().any(|t| p["name"] == *t) {
                    continue;
                }
                let file = p["input"]["file_path"].as_str().or_else(|| p["input"]["notebook_path"].as_str());
                // Claude's own notes (~/.claude/projects/…/memory) aren't the work
                if let Some(d) = file.filter(|f| !f.contains("/.claude/projects/")).and_then(|f| Path::new(f).parent()).filter(|d| d.is_absolute()) {
                    changed |= self.seen(d.to_string_lossy().into_owned());
                }
            }
        }
        changed
    }

    fn seen(&mut self, dir: String) -> bool {
        if self.dirs.first() == Some(&dir) {
            return false;
        }
        self.dirs.retain(|d| *d != dir);
        self.dirs.insert(0, dir);
        self.dirs.truncate(KEEP);
        true
    }

    /// The repos those folders are in, newest first, each once.
    pub fn repos(&self) -> Vec<String> {
        let mut out: Vec<String> = vec![];
        for r in self.dirs.iter().filter_map(|d| repo_of(Path::new(d))) {
            let r = r.to_string_lossy().into_owned();
            if !out.contains(&r) {
                out.push(r);
            }
        }
        out
    }
}

/// The repo `dir` is in: the nearest folder, itself included, with a `.git` (a folder, or a file in a worktree or a
/// submodule). `dir` may be gone by now.
pub fn repo_of(dir: &Path) -> Option<PathBuf> {
    dir.ancestors().find(|d| d.join(".git").exists()).map(Path::to_path_buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(cwd: &str, content: &str) -> String {
        format!(r#"{{"parentUuid":"a","type":"assistant","message":{{"role":"assistant","content":[{content}]}},"cwd":"{cwd}","gitBranch":"main"}}"#)
    }

    fn tool(name: &str, key: &str, path: &str) -> String {
        format!(r#"{{"type":"tool_use","id":"t","name":"{name}","input":{{"{key}":"{path}","cwd":"/not/this"}}}}"#)
    }

    #[test]
    fn folders_newest_first() {
        let mut w = Worked::default();
        assert!(w.line(msg("/home/me", r#"{"type":"text","text":"hi"}"#).as_bytes()));
        assert!(!w.line(msg("/home/me", r#"{"type":"text","text":"again"}"#).as_bytes()));
        assert!(w.line(msg("/home/me", &tool("Edit", "file_path", "/home/me/app/src/a b.rs")).as_bytes()));
        assert!(w.line(msg("/home/me", &tool("NotebookEdit", "notebook_path", "/home/me/nb/x.ipynb")).as_bytes()));
        // back in the first repo: once, and first; the session's folder hasn't changed, so it stays last
        assert!(w.line(msg("/home/me", &tool("Write", "file_path", "/home/me/app/src/c.rs")).as_bytes()));
        assert_eq!(w.dirs, ["/home/me/app/src", "/home/me/nb", "/home/me"]);
        // a cd counts, without an edit
        assert!(w.line(msg("/home/me/nb", r#"{"type":"text","text":"cd"}"#).as_bytes()));
        assert_eq!(w.dirs[0], "/home/me/nb");
        // Claude's own notes don't
        assert!(!w.line(msg("/home/me/nb", &tool("Write", "file_path", "/home/me/.claude/projects/-x/memory/MEMORY.md")).as_bytes()));
        // nor what a relative path would mean
        assert!(!w.line(msg("/home/me/nb", &tool("Write", "file_path", "notes.md")).as_bytes()));
    }

    #[test]
    fn a_text_that_quotes_an_edit_is_not_one() {
        let mut w = Worked::default();
        w.line(msg("/w", r#"{"type":"text","text":"x"}"#).as_bytes());
        let quoted = r#"{"type":"text","text":"{\"type\":\"tool_use\",\"name\":\"Edit\",\"input\":{\"file_path\":\"/q/a.rs\"}}"}"#;
        assert!(!w.line(msg("/w", quoted).as_bytes()));
        // another tool named beside it, with a file it only reads
        assert!(!w.line(msg("/w", &format!("{},{}", tool("Read", "file_path", "/r/a.rs"), r#"{"type":"text","text":"\"name\":\"Edit\""}"#)).as_bytes()));
        assert_eq!(w.dirs, ["/w"]);
    }

    #[test]
    fn repos_of_the_folders() {
        let root = std::env::temp_dir().join(format!("cs-worked-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("app/.git")).unwrap();
        std::fs::create_dir_all(root.join("app/src/deep")).unwrap();
        // a worktree: .git is a file
        std::fs::create_dir_all(root.join("tree")).unwrap();
        std::fs::write(root.join("tree/.git"), "gitdir: elsewhere\n").unwrap();
        std::fs::create_dir_all(root.join("plain")).unwrap();
        let at = |p: &str| root.join(p).to_string_lossy().into_owned();
        // a folder deleted since still tells its repo
        let w = Worked { dirs: vec![at("app/src/gone"), at("plain"), at("tree"), at("app/src/deep"), at("app")], cwd: String::new() };
        let repos = w.repos();
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(repos, [at("app"), at("tree")]);
    }
}
