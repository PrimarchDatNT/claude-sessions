//! The app's trash for deleted sessions (~/.local/share/claude-sessions/trash): a session's files are moved there,
//! not removed, so a delete can be undone or the session restored for KEEP_DAYS; `purge` then removes it for good.
//! One folder per deleted session, `<unix s>-<id>`: entry.json (what it was, where each file was) and the files,
//! named by their place in that list.

use crate::{Info, home, jobs};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::io::{Error, ErrorKind, Result};
use std::path::{Path, PathBuf};

/// How long a deleted session stays restorable
pub const KEEP_DAYS: u64 = 7;

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Entry {
    pub id: String,
    pub title: String,
    pub cwd: String,
    /// the transcript's size, bytes
    pub size: u64,
    /// when it was deleted, unix seconds
    pub deleted: u64,
    /// where each file or folder was; item `i` is kept as `<dir>/<i>`
    pub items: Vec<PathBuf>,
    /// its folder in the trash
    #[serde(skip)]
    pub dir: PathBuf,
}

/// Where Claude Code keeps its sessions and where the trash is: the user's, or a test's
#[derive(Clone)]
pub struct Places {
    pub claude: PathBuf,
    pub trash: PathBuf,
}

impl Places {
    pub fn user() -> Places {
        Places { claude: home().join(".claude"), trash: home().join(".local/share/claude-sessions/trash") }
    }
}

/// Moves session `s` into the trash: its transcript in every project folder, the folder beside it (subagents, tool
/// results), what Claude Code keeps under its id (file-history: backups of the files it edited, for rewind;
/// session-env) and its background jobs that are over. All or nothing: on a failure what was moved goes back.
/// Check `crate::busy` first.
pub fn delete(p: &Places, s: &Info, title: &str, now: u64) -> Result<Entry> {
    let items = session_files(&p.claude, &s.id)?;
    let dir = p.trash.join(format!("{now}-{}", s.id));
    let e = Entry { id: s.id.clone(), title: title.into(), cwd: s.cwd.clone().unwrap_or_default(), size: s.size, deleted: now, items, dir };
    fs::create_dir_all(&e.dir)?;
    // the list first: a crash halfway leaves what restore needs
    let mut res = fs::write(e.dir.join("entry.json"), serde_json::to_vec_pretty(&e)?);
    let mut moved = 0;
    while res.is_ok() && moved < e.items.len() {
        res = move_path(&e.items[moved], &e.dir.join(moved.to_string()));
        moved += res.is_ok() as usize;
    }
    if let Err(err) = res {
        let back = (0..moved).rev().filter(|&i| move_path(&e.dir.join(i.to_string()), &e.items[i]).is_ok()).count();
        // what couldn't go back stays in the trash, listed (entry.json), to be restored from there
        if back == moved {
            let _ = fs::remove_dir_all(&e.dir);
        }
        return Err(err);
    }
    Ok(e)
}

/// What deleting session `id` moves, the transcripts last: a failure before them leaves the session listed.
fn session_files(claude: &Path, id: &str) -> Result<Vec<PathBuf>> {
    // an id with no path in it: nothing but the session's own files can be reached from here
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err(Error::new(ErrorKind::InvalidInput, format!("not a session id: {id}")));
    }
    // each copy once, where it really is: a symlinked project folder lists the same file again
    let mut seen = HashSet::new();
    let transcripts: Vec<PathBuf> = fs::read_dir(claude.join("projects"))?
        .flatten()
        .filter_map(|d| fs::canonicalize(d.path().join(format!("{id}.jsonl"))).ok())
        .filter(|t| seen.insert(t.clone()))
        .collect();
    if transcripts.is_empty() {
        return Err(Error::new(ErrorKind::NotFound, "its transcript is gone already"));
    }
    let done_jobs = jobs(claude).into_iter().filter(|j| !j.active && j.sessions.iter().any(|s| s == id)).map(|j| j.dir);
    let mut out: Vec<PathBuf> = transcripts
        .iter()
        .map(|t| t.with_extension(""))
        .chain([claude.join("file-history").join(id), claude.join("session-env").join(id)])
        .chain(done_jobs)
        .filter(|p| p.symlink_metadata().is_ok())
        .collect();
    out.extend(transcripts);
    Ok(out)
}

/// Moves a file or a folder; across disks (where a rename can't) as a copy, then the original removed.
fn move_path(from: &Path, to: &Path) -> Result<()> {
    match fs::rename(from, to) {
        Err(e) if e.kind() == ErrorKind::CrossesDevices => {
            copy_all(from, to)?;
            if from.symlink_metadata()?.is_dir() { fs::remove_dir_all(from) } else { fs::remove_file(from) }
        }
        r => r,
    }
}

fn copy_all(from: &Path, to: &Path) -> Result<()> {
    if !from.symlink_metadata()?.is_dir() {
        return fs::copy(from, to).map(|_| ());
    }
    fs::create_dir_all(to)?;
    for d in fs::read_dir(from)? {
        let d = d?;
        copy_all(&d.path(), &to.join(d.file_name()))?;
    }
    Ok(())
}

/// Puts a deleted session's files back where they were. Refused when its transcript is there again (a session of
/// its own now); a folder beside it that is there again (Claude Code made session-env or a job's folder anew) is
/// kept as it is, the trashed copy dropped. A retry after a failure halfway moves only what is still in the trash.
pub fn restore(e: &Entry) -> Result<()> {
    let exists = |p: &Path| p.symlink_metadata().is_ok();
    let left: Vec<(PathBuf, &PathBuf)> = e.items.iter().enumerate().map(|(i, to)| (e.dir.join(i.to_string()), to)).filter(|(from, _)| exists(from)).collect();
    if let Some((_, to)) = left.iter().find(|(_, to)| to.extension().is_some_and(|x| x == "jsonl") && exists(to)) {
        return Err(Error::new(ErrorKind::AlreadyExists, format!("{} is there again", to.display())));
    }
    for (from, to) in left.iter().filter(|(_, to)| !exists(to)) {
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent)?;
        }
        move_path(from, to)?;
    }
    fs::remove_dir_all(&e.dir)
}

/// The deleted sessions, the last one deleted first
pub fn list(p: &Places) -> Vec<Entry> {
    let Ok(dirs) = fs::read_dir(&p.trash) else { return vec![] };
    let mut out: Vec<Entry> = dirs
        .flatten()
        .filter_map(|d| {
            let mut e: Entry = serde_json::from_slice(&fs::read(d.path().join("entry.json")).ok()?).ok()?;
            e.dir = d.path();
            Some(e)
        })
        .collect();
    out.sort_by_key(|e| std::cmp::Reverse(e.deleted));
    out
}

/// Removes a deleted session for good
pub fn remove(e: &Entry) -> Result<()> {
    fs::remove_dir_all(&e.dir)
}

/// Removes for good what was deleted more than KEEP_DAYS ago (by the time in its folder's name, so a folder whose
/// entry.json is broken goes too)
pub fn purge(p: &Places, now: u64) {
    let Ok(dirs) = fs::read_dir(&p.trash) else { return };
    for d in dirs.flatten() {
        let name = d.file_name().to_string_lossy().to_string();
        let at = name.split_once('-').and_then(|(t, _)| t.parse::<u64>().ok());
        if at.is_some_and(|t| t + KEEP_DAYS * 86_400 < now) {
            let _ = fs::remove_dir_all(d.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn places(tag: &str) -> Places {
        let root = std::env::temp_dir().join(format!("cs-trash-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        Places { claude: root.join("claude"), trash: root.join("trash") }
    }

    fn session(id: &str) -> Info {
        Info { id: id.into(), cwd: Some("/home/x".into()), size: 3, ..Default::default() }
    }

    #[test]
    fn delete_then_restore_puts_everything_back() {
        let p = places("roundtrip");
        let c = &p.claude;
        let (id, other) = ("4a1b-9c", "77e0-12");
        let (a, b) = (c.join("projects/-home-x"), c.join("projects/-home-y"));
        for d in [a.join(id).join("subagents"), a.join(other), c.join("file-history").join(id), c.join("file-history").join(other), c.join("session-env").join(id)] {
            fs::create_dir_all(&d).unwrap();
            fs::write(d.join("f"), "x").unwrap();
        }
        fs::create_dir_all(&b).unwrap();
        for t in [a.join(format!("{id}.jsonl")), b.join(format!("{id}.jsonl")), a.join(format!("{other}.jsonl"))] {
            fs::write(t, "{}\n").unwrap();
        }
        // a symlinked project folder lists the same transcript again: moved once
        #[cfg(unix)]
        std::os::unix::fs::symlink(&a, c.join("projects/-home-x-link")).unwrap();
        // a job that is over goes with it, one still running stays (busy() refuses its session anyway)
        for (short, state) in [("4a1b0000", "done"), ("4a1b1111", "working")] {
            fs::create_dir_all(c.join("jobs").join(short)).unwrap();
            fs::write(c.join("jobs").join(short).join("state.json"), format!(r#"{{"state":"{state}","sessionId":"{id}"}}"#)).unwrap();
        }
        let theirs = [a.join(format!("{id}.jsonl")), b.join(format!("{id}.jsonl")), a.join(id), c.join("file-history").join(id), c.join("session-env").join(id), c.join("jobs/4a1b0000")];
        let kept = [a.join(format!("{other}.jsonl")), a.join(other), c.join("file-history").join(other), c.join("jobs/4a1b1111")];

        assert!(delete(&p, &session("../-home-x/77e0-12"), "t", 100).is_err(), "an id with a path in it");
        assert!(delete(&p, &session(""), "t", 100).is_err());

        let e = delete(&p, &session(id), "The title", 1000).unwrap();
        for f in &theirs {
            assert!(f.symlink_metadata().is_err(), "{} is still there", f.display());
        }
        for f in &kept {
            assert!(f.exists(), "{} was moved", f.display());
        }
        let listed = list(&p);
        assert_eq!((listed.len(), listed[0].title.as_str(), listed[0].items.len()), (1, "The title", theirs.len()));
        assert_eq!(delete(&p, &session(id), "t", 1001).unwrap_err().kind(), ErrorKind::NotFound, "gone already");

        // Claude Code made session-env anew meanwhile: kept, and the rest still comes back
        fs::create_dir_all(c.join("session-env").join(id)).unwrap();
        fs::write(c.join("session-env").join(id).join("new"), "y").unwrap();
        restore(&listed[0]).unwrap();
        assert!(c.join("session-env").join(id).join("new").exists() && !c.join("session-env").join(id).join("f").exists());
        for f in &theirs {
            assert!(f.exists(), "{} wasn't restored", f.display());
        }
        assert_eq!(fs::read_to_string(a.join(id).join("subagents/f")).unwrap(), "x");
        assert!(list(&p).is_empty() && !e.dir.exists());
        fs::remove_dir_all(p.trash.parent().unwrap()).unwrap();
    }

    /// ~/.claude on another disk than the trash: a rename can't, a copy does. Here the trash is in /tmp (a tmpfs on
    /// the machine this was written on) and the sessions in the build folder (btrfs); on one disk it tests a rename.
    #[test]
    fn deletes_and_restores_across_disks() {
        let p = places("disks");
        let claude = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../target/cs-trash-disks-{}", std::process::id()));
        let _ = fs::remove_dir_all(&claude);
        let p = Places { claude, trash: p.trash };
        let proj = p.claude.join("projects/-home-x");
        fs::create_dir_all(proj.join("cc-3/subagents")).unwrap();
        fs::write(proj.join("cc-3/subagents/a.jsonl"), "sub\n").unwrap();
        fs::write(proj.join("cc-3.jsonl"), "{}\n").unwrap();
        let e = delete(&p, &session("cc-3"), "c", 100).unwrap();
        assert!(!proj.join("cc-3.jsonl").exists() && !proj.join("cc-3").exists());
        restore(&e).unwrap();
        assert_eq!(fs::read_to_string(proj.join("cc-3/subagents/a.jsonl")).unwrap(), "sub\n");
        assert!(proj.join("cc-3.jsonl").exists() && !e.dir.exists());
        fs::remove_dir_all(&p.claude).unwrap();
        let _ = fs::remove_dir_all(p.trash.parent().unwrap());
    }

    #[test]
    fn restore_refuses_to_overwrite_and_purge_keeps_a_week() {
        let p = places("purge");
        let proj = p.claude.join("projects/-home-x");
        fs::create_dir_all(&proj).unwrap();
        fs::write(proj.join("aa-1.jsonl"), "old\n").unwrap();
        fs::write(proj.join("bb-2.jsonl"), "{}\n").unwrap();
        let now = 10 * 86_400;
        let e = delete(&p, &session("aa-1"), "a", now - KEEP_DAYS * 86_400 - 1).unwrap();
        delete(&p, &session("bb-2"), "b", now - 60).unwrap();
        // the session was made again meanwhile: restoring would overwrite it
        fs::write(proj.join("aa-1.jsonl"), "new\n").unwrap();
        assert_eq!(restore(&e).unwrap_err().kind(), ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(proj.join("aa-1.jsonl")).unwrap(), "new\n");
        purge(&p, now);
        let left: Vec<String> = list(&p).into_iter().map(|e| e.id).collect();
        assert_eq!(left, ["bb-2"], "older than a week: gone for good");
        fs::remove_dir_all(p.trash.parent().unwrap()).unwrap();
    }
}
