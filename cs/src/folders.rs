//! Folder suggestions for the "New Claude session" field: complete a typed path from the disk
//! (`~/Pro` → `~/Projects`), or match a plain word against recent folders and the folders in home.

use std::path::Path;

/// One row under the field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suggestion {
    /// As shown and as put back into the field (`~/Projects/claude-sessions`).
    pub path: String,
    /// A recent session folder (a click opens it) rather than a completion from the disk (a click
    /// goes inside).
    pub recent: bool,
}

/// Rows shown at most.
const MAX: usize = 60;

/// `~` and `~/…` → under `home`.
pub fn expand(input: &str, home: &Path) -> String {
    let h = home.to_string_lossy();
    match input.strip_prefix('~') {
        Some("") => h.into_owned(),
        Some(rest) if rest.starts_with('/') => format!("{h}{rest}"),
        _ => input.to_string(),
    }
}

/// What to list under the field for `input` (`recent`: recent folders, newest first, `~` form).
/// - empty: the recent folders;
/// - a path (`/`, `~`, `.` or contains `/`): the folders inside its parent whose name starts with
///   the last part, case ignored; hidden folders only once the last part starts with `.`;
/// - a word: recent folders containing it, then folders right under home containing it.
pub fn suggestions(input: &str, recent: &[String], home: &Path) -> Vec<Suggestion> {
    let input = input.trim();
    let rec = |p: &String| Suggestion { path: p.clone(), recent: true };
    if input.is_empty() {
        return recent.iter().take(MAX).map(rec).collect();
    }
    let is_path = input.starts_with(['/', '~', '.']) || input.contains('/');
    if is_path {
        // "~" alone: inside home.
        let typed = if input == "~" { "~/" } else { input };
        let (parent, part) = match typed.rfind('/') {
            Some(i) => typed.split_at(i + 1),
            None => ("./", typed),
        };
        let mut names = dirs_in(&expand(parent, home), |name| starts_with_ci(name, part) && (part.starts_with('.') || !name.starts_with('.')));
        names.truncate(MAX);
        let shown = if typed.rfind('/').is_some() { parent } else { "" };
        return names.into_iter().map(|n| Suggestion { path: format!("{shown}{n}"), recent: false }).collect();
    }
    let word = input.to_lowercase();
    let mut out: Vec<Suggestion> = recent.iter().filter(|p| p.to_lowercase().contains(&word)).map(rec).collect();
    for name in dirs_in(&home.to_string_lossy(), |name| !name.starts_with('.') && name.to_lowercase().contains(&word)) {
        let path = format!("~/{name}");
        if !out.iter().any(|s| s.path == path) {
            out.push(Suggestion { path, recent: false });
        }
    }
    out.truncate(MAX);
    out
}

/// Names of the folders in `dir` (links to folders count) that pass `keep`, sorted case ignored.
fn dirs_in(dir: &str, keep: impl Fn(&str) -> bool) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(if dir.is_empty() { "." } else { dir }) else { return vec![] };
    let mut names: Vec<String> = rd
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| keep(n))
        .collect();
    names.sort_by_key(|n| n.to_lowercase());
    names
}

fn starts_with_ci(name: &str, part: &str) -> bool {
    name.to_lowercase().starts_with(&part.to_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fake home: Projects/{claude-sessions,cs-old}, Pictures, .config, notes.txt (a file).
    fn home(tag: &str) -> std::path::PathBuf {
        let h = std::env::temp_dir().join(format!("cs-folders-{tag}-{}", std::process::id()));
        for d in ["Projects/claude-sessions", "Projects/cs-old", "Pictures", ".config"] {
            std::fs::create_dir_all(h.join(d)).unwrap();
        }
        std::fs::write(h.join("notes.txt"), "").unwrap();
        h
    }

    fn paths(s: &[Suggestion]) -> Vec<&str> {
        s.iter().map(|s| s.path.as_str()).collect()
    }

    #[test]
    fn completes_paths_from_disk() {
        let h = home("paths");
        let recent = vec!["~/android.repo/blood-sugar".to_string()];
        assert_eq!(paths(&suggestions("~/p", &recent, &h)), ["~/Pictures", "~/Projects"], "case ignored, files left out");
        assert_eq!(paths(&suggestions("~/Projects/", &recent, &h)), ["~/Projects/claude-sessions", "~/Projects/cs-old"]);
        assert_eq!(paths(&suggestions("~", &recent, &h)), ["~/Pictures", "~/Projects"], "hidden folders left out");
        assert_eq!(paths(&suggestions("~/.c", &recent, &h)), ["~/.config"]);
        let abs = format!("{}/Projects/cl", h.display());
        assert_eq!(paths(&suggestions(&abs, &recent, &h)), [format!("{}/Projects/claude-sessions", h.display())]);
        assert!(suggestions("~/Projects/", &recent, &h).iter().all(|s| !s.recent));
        assert!(suggestions("/no/such/dir/x", &recent, &h).is_empty());
        std::fs::remove_dir_all(&h).unwrap();
    }

    #[test]
    fn words_match_recent_then_home() {
        let h = home("words");
        let recent = vec!["~/android.repo/blood-sugar".to_string(), "~/Projects/claude-sessions".to_string()];
        assert_eq!(suggestions("", &recent, &h).len(), 2);
        let s = suggestions("proj", &recent, &h);
        assert_eq!(paths(&s), ["~/Projects/claude-sessions", "~/Projects"]);
        assert!(s[0].recent && !s[1].recent);
        assert_eq!(paths(&suggestions("BLOOD", &recent, &h)), ["~/android.repo/blood-sugar"]);
        std::fs::remove_dir_all(&h).unwrap();
    }

    #[test]
    fn tilde_expands() {
        let h = Path::new("/home/u");
        assert_eq!(expand("~", h), "/home/u");
        assert_eq!(expand("~/a", h), "/home/u/a");
        assert_eq!(expand("~a", h), "~a");
        assert_eq!(expand("/x", h), "/x");
    }
}
