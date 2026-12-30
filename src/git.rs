//! Git for the tool window (src/gitui.rs), through the `git` command: a repo's log, its local changes, a commit's files
//! and patches, read on one thread of its own (`Git`); and the commits and pushes the person asks for (`commit`, `push`),
//! run once each on a thread by the app. Reading takes no lock and writes nothing (GIT_OPTIONAL_LOCKS=0): the session's
//! Claude works in the same repo. There is no rollback, reset, checkout or force push here.
use cs::Blocking;
use cs::worked::repo_of;
use eframe::egui;
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

/// the newest commits read, and the largest patch shown, bytes
pub const COMMITS: usize = 5000;
const PATCH: usize = 4 << 20;
/// the most commits a push is said to send
pub const PUSHED: usize = 200;
/// the unchanged lines kept around a change
const CONTEXT: &str = "-U8";

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Commit {
    pub hash: String,
    pub parents: Vec<String>,
    pub author: String,
    pub email: String,
    pub time: i64,
    pub subject: String,
    pub body: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RefKind {
    Local,
    Remote,
    Tag,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Ref {
    pub kind: RefKind,
    /// without refs/heads/, refs/remotes/ or refs/tags/
    pub name: String,
    /// the commit (an annotated tag's: the one it points to)
    pub hash: String,
    /// the branch it follows, as `origin/main`
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Log {
    /// the commit checked out; None: no commit yet
    pub head: Option<String>,
    /// None: detached
    pub branch: Option<String>,
    pub refs: Vec<Ref>,
    /// newest first, a commit before its parents
    pub commits: Vec<Commit>,
    /// there are older ones than those read
    pub more: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Change {
    Added,
    Modified,
    Deleted,
    Untracked,
    Conflict,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct File {
    pub path: String,
    /// its name before (a rename)
    pub old: Option<String>,
    pub change: Change,
    /// lines added and deleted; None: binary, or not counted
    pub lines: Option<(u32, u32)>,
}

/// What a commit made now would hold: the work tree against HEAD, staged or not.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Local {
    pub files: Vec<File>,
    /// a merge (or cherry-pick) is being made: it is committed whole
    pub merging: bool,
    /// the message git made for it
    pub message: String,
}

/// The two sides of a diff.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum DiffOf {
    /// a file in a commit, against its first parent
    Commit { hash: String, file: File },
    /// a file in the work tree, against HEAD
    Local { file: File },
}

impl DiffOf {
    pub fn file(&self) -> &File {
        match self {
            DiffOf::Commit { file, .. } | DiffOf::Local { file } => file,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Patch {
    Text(String),
    Binary,
    /// over PATCH bytes
    Large,
}

// ---------------------------------------------------------------- the command

/// A git that only reads: it never takes a lock Claude's may want, and prints the same everywhere.
fn git(root: &str, args: &[&str]) -> Command {
    let mut c = base(root);
    c.args(["--literal-pathspecs", "-c", "core.quotepath=off", "-c", "color.ui=false"]).args(args);
    c.env("GIT_OPTIONAL_LOCKS", "0").env("LC_ALL", "C").env("GIT_PAGER", "cat");
    c
}

fn base(root: &str) -> Command {
    let mut c = Command::new("git");
    c.arg("-C").arg(root).env("GIT_TERMINAL_PROMPT", "0");
    // the app started from a hook or a git alias: that repo isn't this one
    for k in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_PREFIX"] {
        c.env_remove(k);
    }
    #[cfg(test)]
    c.env("GIT_CONFIG_GLOBAL", "/dev/null").env("GIT_CONFIG_NOSYSTEM", "1");
    c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    c
}

/// What `c` prints, given `input`; Err: what it said when it failed. Over `cap` bytes: Ok(None), and it is stopped.
fn output(_: &Blocking, mut c: Command, input: Option<&[u8]>, cap: usize) -> Result<Option<Vec<u8>>, String> {
    if input.is_some() {
        c.stdin(Stdio::piped());
    }
    let mut p = c.spawn().map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { "git isn't installed (not on PATH)".to_string() } else { format!("git: {e}") })?;
    let (mut stdout, mut stderr, stdin) = (p.stdout.take().unwrap(), p.stderr.take().unwrap(), p.stdin.take());
    let (mut out, mut said) = (vec![], vec![]);
    std::thread::scope(|s| {
        // each pipe on its own: one that fills up while another is waited for would hold git
        if let (Some(mut i), Some(data)) = (stdin, input) {
            s.spawn(move || i.write_all(data));
        }
        s.spawn(|| stderr.by_ref().take(64 << 10).read_to_end(&mut said).and_then(|_| std::io::copy(&mut stderr, &mut std::io::sink())));
        let _ = stdout.by_ref().take(cap as u64 + 1).read_to_end(&mut out);
        if out.len() > cap {
            let _ = p.kill();
        }
        drop(stdout);
    });
    let st = p.wait().map_err(|e| format!("git: {e}"))?;
    if out.len() > cap {
        return Ok(None);
    }
    if st.success() {
        return Ok(Some(out));
    }
    let clean = |b: &[u8]| String::from_utf8_lossy(b).trim().to_string();
    // a hook may say why on either
    let why = [clean(&said), clean(&out)].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n");
    Err(if why.is_empty() { format!("git failed ({st})") } else { why })
}

fn run(b: &Blocking, root: &str, args: &[&str]) -> Result<Vec<u8>, String> {
    output(b, git(root, args), None, 512 << 20)?.ok_or_else(|| "git printed too much".into())
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

/// The parts between NULs, the last one (after the last NUL) dropped when empty.
fn parts(b: &[u8]) -> impl Iterator<Item = &[u8]> {
    b.strip_suffix(b"\0").unwrap_or(b).split(|c| *c == 0).take(if b.is_empty() { 0 } else { usize::MAX })
}

/// The tree with nothing in it, in this repo's hash.
fn empty_tree(b: &Blocking, root: &str) -> Result<String, String> {
    let out = output(b, git(root, &["hash-object", "-t", "tree", "--stdin"]), Some(b""), 1 << 10)?;
    Ok(text(&out.unwrap_or_default()).trim().to_string())
}

// ---------------------------------------------------------------- the log

/// What the log depends on: read again only when this has changed (asking for it takes milliseconds).
fn stamp(b: &Blocking, root: &str) -> Result<Vec<u8>, String> {
    let mut v = run(b, root, &["for-each-ref", "--format=%(objectname) %(refname) %(upstream)", "refs/heads", "refs/remotes", "refs/tags"])?;
    v.extend(head(b, root).unwrap_or_default().bytes());
    v.push(b' ');
    v.extend(branch(b, root).unwrap_or_default().bytes());
    Ok(v)
}

/// The commit checked out; None: no commit yet.
fn head(b: &Blocking, root: &str) -> Option<String> {
    run(b, root, &["rev-parse", "-q", "--verify", "HEAD^{commit}"]).ok().map(|o| text(&o).trim().to_string()).filter(|h| !h.is_empty())
}

/// The branch checked out; None: detached.
fn branch(b: &Blocking, root: &str) -> Option<String> {
    run(b, root, &["symbolic-ref", "-q", "--short", "HEAD"]).ok().map(|o| text(&o).trim().to_string())
}

pub fn log(b: &Blocking, root: &str) -> Result<Log, String> {
    let head = head(b, root);
    let fields = "--format=%(refname)%00%(objectname)%00%(*objectname)%00%(upstream:short)%00%(upstream:track,nobracket)%00%(symref)";
    let refs = text(&run(b, root, &["for-each-ref", fields, "refs/heads", "refs/remotes", "refs/tags"])?).lines().filter_map(a_ref).collect();
    let mut log = Log { head: head.clone(), branch: branch(b, root), refs, commits: vec![], more: false };
    let max = format!("--max-count={}", COMMITS + 1);
    let mut args = vec!["log", "-z", "--topo-order", "--no-show-signature", "--no-patch", &max, "--format=%H%x1f%P%x1f%an%x1f%ae%x1f%at%x1f%s%x1f%b", "--branches", "--remotes", "--tags"];
    if head.is_some() {
        args.push("HEAD");
    } else if log.refs.is_empty() {
        return Ok(log); // no commit at all: `git log` would fail
    }
    args.push("--");
    log.commits = parts(&run(b, root, &args)?).filter_map(|c| a_commit(&text(c))).collect();
    log.more = log.commits.len() > COMMITS;
    log.commits.truncate(COMMITS);
    Ok(log)
}

fn a_ref(l: &str) -> Option<Ref> {
    let f: Vec<&str> = l.split('\0').collect();
    let [name, hash, points_to, upstream, track, symref] = f[..] else { return None };
    if !symref.is_empty() {
        return None; // origin/HEAD: another name of a branch listed by itself
    }
    let (kind, name) = [(RefKind::Local, "refs/heads/"), (RefKind::Remote, "refs/remotes/"), (RefKind::Tag, "refs/tags/")].into_iter().find_map(|(k, p)| Some((k, name.strip_prefix(p)?)))?;
    let count = |what: &str| track.split(", ").find_map(|t| t.strip_prefix(what)?.trim().parse().ok()).unwrap_or(0);
    Some(Ref {
        kind,
        name: name.into(),
        hash: if points_to.is_empty() { hash } else { points_to }.into(),
        upstream: (!upstream.is_empty() && track != "gone").then(|| upstream.into()),
        ahead: count("ahead"),
        behind: count("behind"),
    })
}

fn a_commit(c: &str) -> Option<Commit> {
    let mut f = c.splitn(7, '\x1f');
    let mut next = || f.next().map(String::from);
    Some(Commit {
        hash: next()?,
        parents: next()?.split_whitespace().map(String::from).collect(),
        author: next()?,
        email: next()?,
        time: next()?.parse().ok()?,
        subject: next()?,
        body: next()?.trim().into(),
    })
}

/// The commits that changed something under `path`.
fn touching(b: &Blocking, root: &str, path: &str) -> Result<HashSet<String>, String> {
    let mut args = vec!["log", "--no-show-signature", "--no-patch", "--format=%H", "--branches", "--remotes", "--tags"];
    if head(b, root).is_some() {
        args.push("HEAD");
    }
    args.extend(["--", path]);
    Ok(text(&run(b, root, &args)?).lines().map(String::from).collect())
}

// ---------------------------------------------------------------- files

/// The two trees of a commit's diff: its first parent's (nothing for a first commit) and its own.
fn sides(b: &Blocking, root: &str, hash: &str) -> Result<(String, String), String> {
    let parent = run(b, root, &["rev-parse", "-q", "--verify", &format!("{hash}^1^{{commit}}")]).map(|o| text(&o).trim().to_string());
    Ok((parent.or_else(|_| empty_tree(b, root))?, hash.into()))
}

/// The files a commit changed, against its first parent.
pub fn commit_files(b: &Blocking, root: &str, hash: &str) -> Result<Vec<File>, String> {
    let (old, new) = sides(b, root, hash)?;
    let out = run(b, root, &["diff-tree", "-r", "-z", "-M", "--raw", "--numstat", &old, &new])?;
    let mut p = parts(&out).peekable();
    let mut files = vec![];
    // ":100644 100644 a b M", then the path (a rename: the old one, the new one)
    while let Some(raw) = p.next_if(|l| l.starts_with(b":")) {
        let kind = raw.rsplit(|c| *c == b' ').next().and_then(|k| k.first()).copied().unwrap_or(b'M');
        let Some(mut path) = p.next().map(text) else { break };
        let mut was = None;
        if matches!(kind, b'R' | b'C') {
            let Some(now) = p.next().map(text) else { break };
            let before = std::mem::replace(&mut path, now);
            was = (kind == b'R').then_some(before);
        }
        let change = match kind {
            b'A' | b'C' => Change::Added,
            b'D' => Change::Deleted,
            _ => Change::Modified,
        };
        files.push(File { path, old: was, change, lines: None });
    }
    count(&mut files, p);
    Ok(files)
}

/// Fills in the lines added and deleted, from `--numstat -z`: "1\t2\tpath", or "1\t2\t", the old path, the new one.
fn count<'a>(files: &mut [File], mut stat: impl Iterator<Item = &'a [u8]>) {
    let mut by: HashMap<String, (u32, u32)> = HashMap::new();
    while let Some(l) = stat.next() {
        let l = text(l);
        let mut f = l.splitn(3, '\t');
        let (Some(add), Some(del), Some(path)) = (f.next(), f.next(), f.next()) else { continue };
        let path = if path.is_empty() {
            stat.next();
            let Some(now) = stat.next() else { break };
            text(now)
        } else {
            path.to_string()
        };
        if let (Ok(a), Ok(d)) = (add.parse(), del.parse()) {
            by.insert(path, (a, d)); // "-": binary
        }
    }
    for f in files.iter_mut() {
        f.lines = f.lines.or_else(|| by.get(&f.path).copied());
    }
}

/// above so many files git doesn't know (a node_modules not ignored), a folder of only such ones is one row
const MANY: usize = if cfg!(test) { 20 } else { 3000 };

pub fn local(b: &Blocking, root: &str) -> Result<Local, String> {
    let status = |new: &str| run(b, root, &["status", "--porcelain=v2", "-z", new, "--find-renames"]);
    let mut out = status("--untracked-files=all")?;
    if parts(&out).filter(|l| l.starts_with(b"? ")).count() > MANY {
        out = status("--untracked-files=normal")?;
    }
    let mut files: Vec<File> = vec![];
    let mut p = parts(&out);
    while let Some(l) = p.next() {
        let l = text(l);
        // the fields before the path: 8, 9 for a rename (its old path is the next part), 10 for a conflict
        let path = |n: usize| l.splitn(n + 1, ' ').nth(n).map(String::from);
        let xy: Vec<u8> = l.bytes().skip(2).take(2).collect();
        let file = match l.as_bytes().first() {
            Some(b'?') => l.get(2..).map(|p| (p.to_string(), None, Change::Untracked)),
            Some(b'u') => path(10).map(|p| (p, None, Change::Conflict)),
            Some(b'1' | b'2') if xy.len() == 2 => {
                let renamed = l.starts_with('2');
                let was = if renamed { p.next().map(text) } else { None };
                // a submodule whose own files changed, not its commit: nothing to commit here
                let inside = l.get(5..7).is_some_and(|s| s == "S.") && xy[0] == b'.';
                let (x, y) = (xy[0], xy[1]);
                let change = match (x, y) {
                    (b'A', b'D') => None, // added and gone again
                    (_, b'D') | (b'D', _) => Some(Change::Deleted),
                    (b'A' | b'C', _) | (_, b'A') => Some(Change::Added),
                    _ => Some(Change::Modified),
                };
                let was = was.filter(|_| x == b'R' || y == b'R');
                path(if renamed { 9 } else { 8 }).zip(change).filter(|_| !inside).map(|(p, c)| (p, was, c))
            }
            _ => None,
        };
        let Some((path, old, change)) = file else { continue };
        // taken out of the index and still there: against HEAD it is changed, or as it was
        if change == Change::Untracked && let Some(f) = files.iter_mut().find(|f| f.path == path && f.change == Change::Deleted) {
            f.change = Change::Modified;
            continue;
        }
        files.push(File { path, old, change, lines: None });
    }
    if files.iter().any(|f| f.change != Change::Untracked) {
        let from = match head(b, root) {
            Some(h) => h,
            None => empty_tree(b, root)?,
        };
        let stat = run(b, root, &["diff", "--numstat", "-z", "-M", "--no-ext-diff", "--no-textconv", &from, "--"])?;
        count(&mut files, parts(&stat));
    }
    for f in files.iter_mut().filter(|f| f.change == Change::Untracked) {
        if let Some(Patch::Text(t)) = whole(&Path::new(root).join(&f.path), 1 << 20) {
            f.lines = Some((t.lines().count().saturating_sub(1) as u32, 0));
        }
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    let dir = text(&run(b, root, &["rev-parse", "--absolute-git-dir"])?);
    let dir = Path::new(dir.trim_end_matches('\n'));
    let merging = ["MERGE_HEAD", "CHERRY_PICK_HEAD"].iter().any(|f| dir.join(f).exists());
    let said = if merging { std::fs::read_to_string(dir.join("MERGE_MSG")).unwrap_or_default() } else { String::new() };
    let message = said.lines().filter(|l| !l.starts_with('#')).collect::<Vec<_>>().join("\n").trim().to_string();
    Ok(Local { files, merging, message })
}

/// A file git doesn't know yet, as a patch that adds all of it; None: can't be read (gone, a folder with a repo in it).
fn whole(path: &Path, cap: usize) -> Option<Patch> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    let bytes = if meta.is_symlink() {
        std::fs::read_link(path).ok()?.to_string_lossy().into_owned().into_bytes()
    } else if !meta.is_file() {
        return None; // a pipe would never end
    } else if meta.len() > cap as u64 {
        return Some(Patch::Large);
    } else {
        std::fs::read(path).ok()?
    };
    if bytes.iter().take(8000).any(|c| *c == 0) {
        return Some(Patch::Binary);
    }
    let t = String::from_utf8_lossy(&bytes);
    let lines: Vec<&str> = t.split_inclusive('\n').collect();
    if lines.is_empty() {
        return Some(Patch::Text(String::new()));
    }
    let mut out = format!("@@ -0,0 +1,{} @@\n", lines.len());
    for l in &lines {
        out.push('+');
        out.push_str(l);
    }
    if !out.ends_with('\n') {
        out.push('\n');
    }
    Some(Patch::Text(out))
}

pub fn patch(b: &Blocking, root: &str, of: &DiffOf) -> Result<Patch, String> {
    let f = of.file();
    let shape = ["-p", "-M", CONTEXT, "--no-color", "--no-ext-diff", "--no-textconv", "--submodule=short"];
    let mut args: Vec<&str> = vec![];
    let (old, new);
    match of {
        DiffOf::Local { file } if file.change == Change::Untracked => {
            let why = match file.path.strip_suffix('/') {
                Some(d) if Path::new(root).join(d).join(".git").exists() => "A repo inside this one: its commits are its own",
                Some(_) => "A folder git doesn't know, with too many files to list one by one",
                None => "This file can't be read",
            };
            return whole(&Path::new(root).join(&file.path), PATCH).ok_or_else(|| why.into());
        }
        DiffOf::Local { .. } => {
            old = match head(b, root) {
                Some(h) => h,
                None => empty_tree(b, root)?,
            };
            args.push("diff");
            args.extend(shape);
            args.push(&old);
        }
        DiffOf::Commit { hash, .. } => {
            (old, new) = sides(b, root, hash)?;
            args.push("diff-tree");
            args.extend(shape);
            args.extend([old.as_str(), new.as_str()]);
        }
    }
    args.push("--");
    args.extend(f.old.as_deref());
    args.push(&f.path);
    let Some(out) = output(b, git(root, &args), None, PATCH)? else { return Ok(Patch::Large) };
    let t = text(&out);
    // from its first hunk on; without one: binary, or only a rename or a mode
    let hunks = if t.starts_with("@@ ") { Some(0) } else { t.find("\n@@ ").map(|i| i + 1) };
    Ok(match hunks {
        Some(i) => Patch::Text(t[i..].to_string()),
        None if t.lines().any(|l| l.starts_with("Binary files ")) => Patch::Binary,
        None => Patch::Text(String::new()),
    })
}

/// The file itself on the new side of its diff; a deleted one: as it was.
pub fn page(b: &Blocking, root: &str, of: &DiffOf) -> Result<Patch, String> {
    let f = of.file();
    let gone = f.change == Change::Deleted;
    let name = match of {
        DiffOf::Local { .. } if !gone => {
            return on_disk(b, &Path::new(root).join(&f.path)).map_err(|e| format!("{}: {e}", f.path));
        }
        DiffOf::Local { .. } => format!("HEAD:{}", f.path),
        DiffOf::Commit { hash, .. } => {
            let (old, new) = sides(b, root, hash)?;
            format!("{}:{}", if gone { old } else { new }, f.path)
        }
    };
    Ok(output(b, git(root, &["cat-file", "blob", &name]), None, PATCH)?.map_or(Patch::Large, as_text))
}

/// A file on disk, whole.
pub fn on_disk(_: &Blocking, path: &Path) -> Result<Patch, String> {
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    match meta.len() > PATCH as u64 {
        _ if !meta.is_file() => Err("Not a file".into()),
        true => Ok(Patch::Large),
        false => std::fs::read(path).map(as_text).map_err(|e| e.to_string()),
    }
}

/// The paths of the files git knows in a repo, and of those it would add.
pub fn files(b: &Blocking, root: &str) -> Result<Vec<String>, String> {
    Ok(parts(&run(b, root, &["ls-files", "-z", "--cached", "--others", "--exclude-standard"])?).map(text).collect())
}

fn as_text(bytes: Vec<u8>) -> Patch {
    if bytes.iter().take(8000).any(|c| *c == 0) { Patch::Binary } else { Patch::Text(String::from_utf8_lossy(&bytes).into_owned()) }
}

// ---------------------------------------------------------------- committing and pushing

/// The PATH of the person's own shell, for the hooks a commit or a push runs (an app started from Finder has only the
/// system's: no node, no cargo). Asked once.
fn login_path() -> Option<&'static str> {
    static ASKED: OnceLock<Option<String>> = OnceLock::new();
    ASKED
        .get_or_init(|| {
            if cfg!(test) {
                return None;
            }
            let sh = std::env::var("SHELL").ok().filter(|s| s.starts_with('/'))?;
            let mut c = Command::new(sh);
            c.args(["-l", "-i", "-c", "printf '\\n<<PATH:%s>>\\n' \"$PATH\""]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
            own_session(&mut c);
            let mut p = c.spawn().ok()?;
            let mut out = p.stdout.take()?;
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let mut b = vec![];
                let _ = out.read_to_end(&mut b);
                let _ = tx.send(b);
            });
            // a shell that waits for something: without its PATH then
            let b = rx.recv_timeout(Duration::from_secs(8));
            let _ = p.kill();
            let _ = p.wait();
            let t = text(&b.ok()?);
            let at = t.rfind("<<PATH:")? + 7;
            Some(t[at..].split(">>").next()?.to_string()).filter(|p| p.contains('/'))
        })
        .as_deref()
}

/// Without this process's terminal: a program that would ask there (ssh for a passphrase) fails and says so instead.
fn own_session(c: &mut Command) {
    use std::os::unix::process::CommandExt;
    // SAFETY: setsid is async-signal-safe
    unsafe {
        c.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
}

/// A git that changes the repo: it takes its locks, never waits for an editor or an answer, and runs the hooks as from
/// a terminal. What git() passes would reach them: with literal pathspecs a hook's `git diff --cached -- '*.kt'` finds
/// nothing, and its check passes without checking.
fn writing(root: &str, args: &[&str]) -> Command {
    let mut c = base(root);
    c.args(args).env("GIT_EDITOR", "true");
    if let Some(p) = login_path() {
        c.env("PATH", p);
    }
    // started from Finder an app has no locale at all; a terminal's shell does
    if cfg!(target_os = "macos") && ["LC_ALL", "LC_CTYPE", "LANG"].iter().all(|k| std::env::var_os(k).is_none()) {
        c.env("LANG", "en_US.UTF-8");
    }
    own_session(&mut c);
    c
}

/// Runs a git that changes the repo; Err: all that it and its hooks said. That goes to a file, not a pipe: something a
/// hook leaves running would keep the pipe open and this waiting, and a hook of a commit the app quit in the middle of
/// would fail as it prints.
fn write(_: &Blocking, root: &str, args: &[&str], input: Option<&[u8]>) -> Result<(), String> {
    use std::io::{Seek, SeekFrom};
    use std::os::unix::fs::OpenOptionsExt;
    static N: AtomicU64 = AtomicU64::new(0);
    let path = std::env::temp_dir().join(format!("claude-sessions-git-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    let mut said = std::fs::OpenOptions::new().read(true).append(true).create_new(true).mode(0o600).open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let _ = std::fs::remove_file(&path); // open here and in git, seen by nobody else
    let copy = || said.try_clone().map_err(|e| format!("git: {e}"));
    let mut c = writing(root, args);
    c.stdout(copy()?).stderr(copy()?);
    if input.is_some() {
        c.stdin(Stdio::piped());
    }
    let mut p = c.spawn().map_err(|e| format!("git: {e}"))?;
    if let (Some(mut i), Some(data)) = (p.stdin.take(), input) {
        let _ = i.write_all(data); // it ended without reading it: it says why
    }
    let st = p.wait().map_err(|e| format!("git: {e}"))?;
    if st.success() {
        return Ok(());
    }
    const LAST: u64 = 64 << 10;
    let end = said.seek(SeekFrom::End(0)).unwrap_or(0);
    let mut why = vec![];
    let _ = said.seek(SeekFrom::Start(end.saturating_sub(LAST))).and_then(|_| (&said).take(LAST).read_to_end(&mut why));
    let why = text(&why).trim().to_string();
    Err(if why.is_empty() { format!("git failed ({st})") } else { why })
}

// ---------------------------------------------------------------- patch files

/// What a patch file is made of.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum PatchOf {
    /// these commits, newest first
    Commits(Vec<String>),
    /// these files as they are on disk, against HEAD
    Local(Vec<File>),
}

/// The patches in one text. Commits: a mail each, oldest first, which `git am` commits again under their authors and
/// messages (`git apply`, `patch` and an IDE take the changes alone); a merge has none. Whatever the person's git config
/// says of prefixes, covers and attachments, it comes out the same.
pub fn patch_set(b: &Blocking, root: &str, of: &PatchOf) -> Result<Vec<u8>, String> {
    const MOST: usize = 128 << 20;
    let shape = ["--binary", "--full-index", "-M", "--src-prefix=a/", "--dst-prefix=b/", "--no-relative", "--no-color", "--no-ext-diff", "--no-textconv", "--submodule=short"];
    let made = match of {
        PatchOf::Commits(list) => {
            let mail = ["format-patch", "--stdout", "--no-attach", "--no-cover-letter", "--no-signature", "--no-to", "--no-cc", "--no-thread", "--no-base", "--no-notes"];
            // each on its own: `-1 <merge>` would go on to the commit before it, and one commit without --root is
            // read as "all since it"
            let mut args = [&mail[..], &shape[..], &["--root", "--no-walk=unsorted"]].concat();
            args.extend(list.iter().map(String::as_str));
            args.push("--");
            output(b, git(root, &args), None, MOST)?
        }
        PatchOf::Local(files) => {
            // new files are in no index: they go into a copy of it, never into the repo's own
            let index = Index::now(b, root)?;
            let copy = Scratch::new();
            if let Some((bytes, at)) = &index.was {
                let put = std::fs::File::create(&copy.0).and_then(|mut f| f.write_all(bytes).and_then(|_| f.set_modified(*at)));
                put.map_err(|e| format!("{}: {e}", copy.0.display()))?;
            }
            let on_copy = |args: &[&str]| {
                let mut c = git(root, args);
                c.env("GIT_INDEX_FILE", &copy.0);
                c
            };
            let new: Vec<u8> = files.iter().filter(|f| f.change == Change::Untracked).flat_map(|f| f.path.bytes().chain([0])).collect();
            if !new.is_empty() {
                output(b, on_copy(&["add", "--intent-to-add", "--pathspec-from-file=-", "--pathspec-file-nul"]), Some(&new), MOST)?;
            }
            let from = head(b, root).unwrap_or(empty_tree(b, root)?);
            let mut args = [&["diff"][..], &shape[..], &[from.as_str(), "--"]].concat();
            args.extend(files.iter().flat_map(|f| f.old.as_deref().into_iter().chain([f.path.as_str()])));
            if files.is_empty() { Some(vec![]) } else { output(b, on_copy(&args), None, MOST)? }
        }
    };
    match made {
        None => Err("Too large for one patch file (over 128 MB)".into()),
        Some(p) if p.is_empty() => Err("There is no change in it to make a patch of".into()),
        Some(p) => Ok(p),
    }
}

/// A file of our own in the temp folder, gone when done with (and git's lock of it).
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Scratch {
        static N: AtomicU64 = AtomicU64::new(0);
        Scratch(std::env::temp_dir().join(format!("claude-sessions-index-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed))))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
        let _ = std::fs::remove_file(self.0.with_extension("lock"));
    }
}

/// Writes a new file; one that is there already is never replaced.
pub fn save_new(_: &Blocking, path: &Path, bytes: &[u8]) -> Result<(), String> {
    let say = |e: std::io::Error| match e.kind() {
        std::io::ErrorKind::AlreadyExists => "There is a file of that name already: give it another".to_string(),
        std::io::ErrorKind::NotFound => "There is no such folder".into(),
        _ => e.to_string(),
    };
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(path).map_err(say)?;
    f.write_all(bytes).map_err(|e| {
        let _ = std::fs::remove_file(path); // half of it
        say(e)
    })
}

/// "Fix_the_parser.patch", as a file is named after a commit's subject.
pub fn patch_name(words: &str) -> String {
    let mut name = String::new();
    for c in words.chars() {
        if c.is_alphanumeric() || c == '-' || (c == '.' && !name.is_empty()) {
            name.push(c);
        } else if !name.is_empty() && !name.ends_with('_') {
            name.push('_');
        }
        if name.chars().count() >= 60 {
            break;
        }
    }
    let name = name.trim_end_matches(['_', '.', '-']);
    format!("{}.patch", if name.is_empty() { "changes" } else { name })
}

/// The index as it is before a commit stages anything, to put back when the commit isn't made.
struct Index {
    path: PathBuf,
    /// and when it was written: git finds a file changed in the second it was staged by it
    was: Option<(Vec<u8>, std::time::SystemTime)>,
}

impl Index {
    fn now(b: &Blocking, root: &str) -> Result<Index, String> {
        let path = text(&run(b, root, &["rev-parse", "--git-path", "index"])?);
        let path = Path::new(root).join(path.trim_end_matches('\n'));
        let was = std::fs::metadata(&path).and_then(|m| Ok((std::fs::read(&path)?, m.modified()?))).ok();
        Ok(Index { was, path })
    }

    fn staged(b: &Blocking, root: &str) -> Option<Vec<u8>> {
        run(b, root, &["ls-files", "--stage", "-z"]).ok()
    }

    /// Runs `commit` on what `stage` put in the index. Failed: the index is put back, unless someone else (Claude's git)
    /// changed it meanwhile.
    fn keep(self, b: &Blocking, root: &str, stage: impl FnOnce() -> Result<(), String>, commit: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
        let ready = stage();
        let ours = Index::staged(b, root);
        let done = ready.and_then(|()| commit());
        if done.is_err() && ours.is_some() && Index::staged(b, root) == ours {
            let lock = self.path.with_file_name("index.lock");
            // git's own lock: held, someone is at it now
            if let Ok(mut f) = std::fs::OpenOptions::new().write(true).create_new(true).open(&lock) {
                let put = match &self.was {
                    Some((b, at)) => f.write_all(b).and_then(|_| f.set_modified(*at)).and_then(|_| std::fs::rename(&lock, &self.path)),
                    None => std::fs::remove_file(&self.path).and_then(|_| std::fs::remove_file(&lock)),
                };
                if put.is_err() {
                    let _ = std::fs::remove_file(&lock);
                }
            }
        }
        done
    }
}

/// A commit asked for, as the person saw it.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct ToCommit {
    pub files: Vec<File>,
    /// shown as a merge: all of it is committed, whatever is ticked
    pub merging: bool,
    pub message: String,
}

/// Commits these files as they are in the work tree, and nothing else that may be staged; a merge: all of it. Returns the
/// new commit's hash. Not made: the index is as it was.
pub fn commit(b: &Blocking, root: &str, ToCommit { files, merging, message }: &ToCommit) -> Result<String, String> {
    if message.trim().is_empty() {
        return Err("Write a commit message first".into());
    }
    let now = local(b, root)?;
    if now.files.iter().any(|f| f.change == Change::Conflict) {
        return Err("There are conflicts left to resolve".into());
    }
    if now.merging != *merging {
        return Err(if *merging { "The merge has ended meanwhile: look at the changes again" } else { "A merge was started meanwhile, and would be committed whole: look at the changes again" }.into());
    }
    // each a name, whatever is in it: not a pattern, not an option
    let list = |v: &[&str]| v.iter().flat_map(|p| b":(literal)".iter().copied().chain(p.bytes()).chain([0])).collect::<Vec<u8>>();
    const STDIN: [&str; 2] = ["--pathspec-from-file=-", "--pathspec-file-nul"];
    let new: Vec<&str> = files.iter().filter(|f| f.change == Change::Untracked).map(|f| f.path.as_str()).collect();
    let all: Vec<&str> = files.iter().flat_map(|f| f.old.as_deref().into_iter().chain([f.path.as_str()])).collect();
    let message = format!("--message={}", message.trim());
    let index = Index::now(b, root)?;
    let add = |how: &[&str], paths: &[&str]| if paths.is_empty() { Ok(()) } else { write(b, root, &[how, &STDIN[..]].concat(), Some(&list(paths))) };
    let whole = || write(b, root, &["commit", &message], None);
    if *merging {
        index.keep(b, root, || write(b, root, &["add", "-u"], None).and_then(|_| add(&["add"], &new)), whole)?;
    } else if files.is_empty() {
        return Err("No file is ticked".into());
    } else {
        // `git rm --cached`: out of git, still on disk. `commit --only` would take it back in, as it is now
        let known: HashSet<String> = parts(&run(b, root, &["ls-files", "-z"])?).map(text).collect();
        let there = |p: &str| Path::new(root).join(p).symlink_metadata().is_ok();
        let gone = |f: &File| f.change == Change::Deleted || f.old.is_some();
        let taken_out: Vec<&str> = files.iter().filter(|f| gone(f)).map(|f| f.old.as_deref().unwrap_or(&f.path)).filter(|p| !known.contains(*p) && there(p)).collect();
        if let Some(first) = taken_out.first() {
            // so what is staged is committed: all of it must be ticked
            let from = head(b, root).unwrap_or(empty_tree(b, root)?);
            let staged = run(b, root, &["diff", "--cached", "--name-only", "--no-renames", "-z", &from, "--"])?;
            let others: Vec<String> = parts(&staged).map(text).filter(|p| !all.contains(&p.as_str())).collect();
            if !others.is_empty() {
                let more = if others.len() > 3 { ", …" } else { "" };
                let others = others[..others.len().min(3)].join(", ");
                return Err(format!("{first} was taken out of git but is still on disk. It can only be committed with everything else that is staged: tick {others}{more} too, or commit it in the Terminal"));
            }
            let (here, away): (Vec<&str>, Vec<&str>) = all.iter().filter(|p| !taken_out.contains(p)).partition(|p| there(p));
            index.keep(b, root, || add(&["add"], &here).and_then(|_| add(&["rm", "-q", "--cached", "--ignore-unmatch"], &away)), whole)?;
        } else {
            index.keep(b, root, || add(&["add", "--intent-to-add"], &new), || add(&["commit", "--only", &message], &all))?;
        }
    }
    head(b, root).ok_or_else(|| "The commit isn't there".into())
}

/// Where a push goes and what it sends, for the person to confirm.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Push {
    pub branch: String,
    pub remote: String,
    /// the branch there
    pub to: String,
    /// it isn't followed yet: this push makes the branch follow it
    pub new: bool,
    /// the branch follows this one, of another name: not what is pushed to
    pub follows: Option<String>,
    /// "hash subject", newest first
    pub commits: Vec<String>,
    /// the branch's newest commit, whole: another one by the time it is confirmed, and it is asked again
    pub head: String,
}

pub fn push_plan(b: &Blocking, root: &str) -> Result<Push, String> {
    let branch = branch(b, root).ok_or("No branch is checked out (detached HEAD): nothing to push")?;
    let head = head(b, root).ok_or("There is no commit yet")?;
    let ask = |args: &[&str]| run(b, root, args).map(|o| text(&o).trim_end_matches('\n').to_string());
    let line = ask(&["for-each-ref", "--format=%(upstream:remotename)%00%(upstream:remoteref)%00%(upstream:short)", &format!("refs/heads/{branch}")])?;
    let f: Vec<&str> = line.split('\0').collect();
    let (remote, followed, short) = match f[..] {
        [r, b, s] if !r.is_empty() && r != "." => (r.to_string(), b.trim_start_matches("refs/heads/").to_string(), s.to_string()),
        _ => Default::default(),
    };
    // a branch made from origin/develop follows it: pushing there is never what "Push" of another branch means
    let same = !remote.is_empty() && followed == branch;
    let remote = if !remote.is_empty() {
        remote
    } else {
        let all: Vec<String> = ask(&["remote"])?.lines().map(String::from).collect();
        let picked = ask(&["config", "--get", "remote.pushDefault"]).ok().filter(|r| all.contains(r));
        picked.or_else(|| all.iter().find(|r| *r == "origin").cloned()).or_else(|| (all.len() == 1).then(|| all[0].clone())).ok_or(if all.is_empty() { "This repo has no remote to push to" } else { "Several remotes and none called origin: push it once from the terminal with -u" })?
    };
    let there = format!("refs/remotes/{remote}/{branch}");
    let known = ask(&["rev-parse", "-q", "--verify", &there]).is_ok();
    let not = if known { format!("^{there}") } else { format!("--remotes={remote}") };
    let most = format!("--max-count={PUSHED}");
    let mut args = vec!["log", "--no-show-signature", "--no-patch", &most, "--format=%h %s", "HEAD"];
    if !known {
        args.push("--not");
    }
    args.extend([not.as_str(), "--"]);
    let commits = ask(&args)?.lines().map(String::from).collect();
    Ok(Push { to: branch.clone(), branch, remote, new: !same, follows: (!same && !short.is_empty()).then_some(short), commits, head })
}

/// The branch isn't where it was when the push was shown: Claude, or a terminal, committed meanwhile.
pub fn moved(b: &Blocking, root: &str, p: &Push) -> bool {
    run(b, root, &["rev-parse", "-q", "--verify", &format!("refs/heads/{}", p.branch)]).is_ok_and(|h| text(&h).trim() != p.head)
}

/// Pushes the branch as planned, never by force.
pub fn push(b: &Blocking, root: &str, p: &Push) -> Result<(), String> {
    if moved(b, root, p) {
        return Err(format!("{} has changed since: look at what a push sends again", p.branch));
    }
    let spec = format!("refs/heads/{}:refs/heads/{}", p.branch, p.to);
    let mut args = vec!["push", "--no-force", "--porcelain"];
    if p.new {
        args.push("--set-upstream");
    }
    args.extend(["--", &p.remote, &spec]);
    write(b, root, &args, None)
}

// ---------------------------------------------------------------- the reader

/// What is on screen, for the thread to read.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Want {
    /// whose repo it is: comes back in Data
    pub tab: u64,
    /// the repos the session worked in, newest first, and the folder it runs in
    pub repos: Vec<String>,
    pub cwd: String,
    /// the other sessions': repos, or folders in them
    pub others: Vec<String>,
    /// picked by hand
    pub pick: Option<String>,
    /// the Git window is shown (else only the repo and its branch, for the status bar)
    pub open: bool,
    pub commit: Option<String>,
    pub diff: Option<DiffOf>,
    /// that file whole too (a .md file, drawn)
    pub page: bool,
    /// only the commits that touch this path (empty: no filter)
    pub path: String,
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Data {
    /// the tab it was asked for
    pub tab: u64,
    /// the session's repos, and the other sessions'
    pub repos: Vec<String>,
    pub others: Vec<String>,
    pub root: Option<String>,
    pub branch: Option<String>,
    pub log: Option<Arc<Log>>,
    pub local: Option<Arc<Local>>,
    /// a commit's files
    pub files: Option<(String, Arc<Vec<File>>)>,
    pub patch: Option<(DiffOf, Arc<Result<Patch, String>>)>,
    /// the whole file the patch is of, when asked for
    pub page: Option<(DiffOf, Arc<Result<Patch, String>>)>,
    pub paths: Option<(String, Arc<HashSet<String>>)>,
    pub err: Option<String>,
}

struct Shared {
    want: Mutex<Option<Want>>,
    /// the newest data, taken by the UI
    slot: Mutex<Option<Data>>,
}

/// The repo of the selected session, read on a thread of its own (cs::Blocking).
pub struct Git {
    shared: Option<Arc<Shared>>,
    wake: Option<Sender<()>>,
    want: Option<Want>,
    pub data: Data,
}

/// how often what is shown is read again
const EVERY: Duration = Duration::from_millis(if cfg!(test) { 200 } else { 2000 });

impl Git {
    /// `run`: false for tests, whose data is filled by hand
    pub fn new(ctx: &egui::Context, run: bool) -> Git {
        let mut g = Git { shared: None, wake: None, want: None, data: Data::default() };
        if !run {
            return g;
        }
        let shared = Arc::new(Shared { want: Mutex::new(None), slot: Mutex::new(None) });
        let (wake, woken) = std::sync::mpsc::channel::<()>();
        let (sh, ctx) = (shared.clone(), ctx.clone());
        Blocking::spawn(move |b| {
            let mut state = Reader::default();
            loop {
                // copied out: never locked through a read
                let want = sh.want.lock().unwrap_or_else(|e| e.into_inner()).clone();
                let reading = want.is_some();
                let start = std::time::Instant::now();
                if let Some(w) = want {
                    state.read(b, &w, &mut |d| {
                        *sh.slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(d.clone());
                        ctx.request_repaint();
                    });
                }
                // a repo slow to read isn't read all the time
                let rest = EVERY.max(start.elapsed() * 5);
                let woke = if reading { woken.recv_timeout(rest) } else { woken.recv().map_err(|_| RecvTimeoutError::Disconnected) };
                match woke {
                    Ok(()) | Err(RecvTimeoutError::Timeout) => while woken.try_recv().is_ok() {},
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            }
        });
        g.shared = Some(shared);
        g.wake = Some(wake);
        g
    }

    /// What to read from now on; None: nothing of it is on screen.
    pub fn want(&mut self, want: Option<Want>) {
        if want == self.want {
            return;
        }
        let Some(sh) = &self.shared else { return };
        *sh.want.lock().unwrap_or_else(|e| e.into_inner()) = want.clone();
        self.want = want;
        self.refresh();
    }

    /// Reads again now: a commit was just made.
    pub fn refresh(&mut self) {
        if let Some(w) = &self.wake {
            let _ = w.send(());
        }
    }

    /// Takes the newest data the thread left.
    pub fn poll(&mut self) {
        let Some(sh) = &self.shared else { return };
        if let Some(d) = sh.slot.lock().unwrap_or_else(|e| e.into_inner()).take() {
            self.data = d;
        }
    }
}

/// What the thread keeps between two reads.
#[derive(Default)]
struct Reader {
    sent: Data,
    now: Data,
    stamp: Vec<u8>,
}

impl Reader {
    /// Leaves the data when it isn't what was left last.
    fn send(&mut self, leave: &mut dyn FnMut(&Data)) {
        if self.now != self.sent {
            self.sent = self.now.clone();
            leave(&self.now);
        }
    }

    fn read(&mut self, b: &Blocking, w: &Want, leave: &mut dyn FnMut(&Data)) {
        let own = repo_of(Path::new(&w.cwd)).map(|r| r.to_string_lossy().into_owned());
        let mut repos = w.repos.clone();
        repos.extend(own.filter(|r| !w.repos.contains(r)));
        let root = w.pick.clone().or_else(|| repos.first().cloned());
        if root != self.now.root {
            (self.now, self.stamp) = (Data { root: root.clone(), ..Data::default() }, vec![]);
        }
        let mut others: Vec<String> = w.others.iter().filter_map(|d| repo_of(Path::new(d))).map(|r| r.to_string_lossy().into_owned()).filter(|r| !repos.contains(r)).collect();
        others.sort();
        others.dedup();
        self.now.others = others;
        self.now.tab = w.tab;
        self.now.repos = repos;
        // another tab in the same repo has it all at once
        self.send(leave);
        let Some(root) = root else { return };
        self.now.err = self.repo(b, &root, w, leave).err();
        self.send(leave);
    }

    /// The commit and the file clicked; `again`: a local file is read again though it is shown already.
    fn asked(&mut self, b: &Blocking, root: &str, w: &Want, again: bool, leave: &mut dyn FnMut(&Data)) -> Result<(), String> {
        if let Some(h) = &w.commit && self.now.files.as_ref().is_none_or(|(at, _)| at != h) {
            self.now.files = Some((h.clone(), Arc::new(commit_files(b, root, h)?)));
            self.send(leave);
        }
        let page = |r: &Reader| r.now.page.as_ref().is_some_and(|(at, _)| Some(at) == w.diff.as_ref());
        if !w.page {
            self.now.page = None;
        } else if let Some(of) = &w.diff && (!page(self) || (again && matches!(of, DiffOf::Local { .. }))) {
            let read = self::page(b, root, of);
            if self.now.page.as_ref().is_none_or(|(at, p)| at != of || **p != read) {
                self.now.page = Some((of.clone(), Arc::new(read)));
            }
        }
        let Some(of) = &w.diff else {
            self.now.patch = None;
            return Ok(());
        };
        let same = self.now.patch.as_ref().is_some_and(|(at, _)| at == of);
        // a commit's never changes
        if !same || (again && matches!(of, DiffOf::Local { .. })) {
            let read = patch(b, root, of);
            if self.now.patch.as_ref().is_none_or(|(at, p)| at != of || **p != read) {
                self.now.patch = Some((of.clone(), Arc::new(read)));
            }
            self.send(leave);
        }
        Ok(())
    }

    /// The cheapest first, each part shown as soon as it is in.
    fn repo(&mut self, b: &Blocking, root: &str, w: &Want, leave: &mut dyn FnMut(&Data)) -> Result<(), String> {
        if !Path::new(root).join(".git").exists() {
            (self.now.log, self.now.local, self.stamp) = (None, None, vec![]);
            return Err(format!("{} isn't a git repo any more", cs::tilde(root)));
        }
        self.now.branch = branch(b, root).or_else(|| head(b, root).map(|h| h.chars().take(8).collect()));
        if !w.open {
            return Ok(());
        }
        // a click first: the log is on screen already
        if self.now.log.is_some() {
            self.asked(b, root, w, true, leave)?;
        }
        let stamp = stamp(b, root)?;
        let moved = self.now.log.is_none() || stamp != self.stamp;
        if moved {
            self.now.log = Some(Arc::new(log(b, root)?));
            self.stamp = stamp;
            self.send(leave);
        }
        self.asked(b, root, w, false, leave)?;
        if w.path.is_empty() {
            self.now.paths = None;
        } else if moved || self.now.paths.as_ref().is_none_or(|(p, _)| *p != w.path) {
            self.now.paths = Some((w.path.clone(), Arc::new(touching(b, root, &w.path)?)));
            self.send(leave);
        }
        let local = local(b, root)?;
        if self.now.local.as_deref() != Some(&local) {
            self.now.local = Some(Arc::new(local));
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::path::PathBuf;

    /// A repo of the test's own, removed with it.
    pub(crate) struct Repo(pub PathBuf);

    impl Drop for Repo {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    pub(crate) fn repo(name: &str) -> Repo {
        let d = std::env::temp_dir().join(format!("csa-git-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("r")).unwrap();
        let r = Repo(std::fs::canonicalize(&d).unwrap());
        r.git(&["init", "-q", "-b", "main"]);
        r.git(&["config", "user.name", "Ann"]);
        r.git(&["config", "user.email", "ann@example.com"]);
        r
    }

    impl Repo {
        pub fn root(&self) -> String {
            self.0.join("r").to_string_lossy().into_owned()
        }
        pub fn git(&self, args: &[&str]) -> String {
            let root = self.root();
            let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
            on(move |b| text(&run(b, &root, &args.iter().map(String::as_str).collect::<Vec<_>>()).unwrap())).trim().to_string()
        }
        pub fn write(&self, path: &str, what: &str) {
            let p = self.0.join("r").join(path);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, what).unwrap();
        }
        /// all of it, committed; its hash
        pub fn commit(&self, message: &str) -> String {
            self.git(&["add", "-A"]);
            self.git(&["commit", "-q", "--allow-empty", "-m", message]);
            self.git(&["rev-parse", "HEAD"])
        }
        fn local(&self) -> Vec<(String, Change)> {
            let root = self.root();
            on(move |b| local(b, &root).unwrap()).files.into_iter().map(|f| (f.path, f.change)).collect()
        }
        fn make(&self, files: Vec<File>, message: &str) -> Result<String, String> {
            let (root, message) = (self.root(), message.to_string());
            on(move |b| {
                let merging = local(b, &root).unwrap().merging;
                commit(b, &root, &ToCommit { files, merging, message })
            })
        }
    }

    pub(crate) fn on<T: Send + 'static>(f: impl FnOnce(&Blocking) -> T + Send + 'static) -> T {
        Blocking::spawn(f).join().unwrap()
    }

    pub(crate) fn file(path: &str, change: Change) -> File {
        File { path: path.into(), old: None, change, lines: None }
    }

    fn log_of(r: &Repo) -> Log {
        let root = r.root();
        on(move |b| log(b, &root).unwrap())
    }

    #[test]
    fn reads_a_log_with_branches_and_a_merge() {
        let r = repo("log");
        r.write("a.txt", "1\n");
        let first = r.commit("first\n\nwhy it was\nneeded");
        r.git(&["switch", "-q", "-c", "side/x"]);
        r.write("b.txt", "2\n");
        let side = r.commit("side | with \x1f odd");
        r.git(&["switch", "-q", "main"]);
        r.write("c.txt", "3\n");
        let main = r.commit("on main");
        r.git(&["merge", "-q", "--no-ff", "-m", "merge side", "side/x"]);
        r.git(&["tag", "-a", "v1", "-m", "tag", &first]);
        let l = log_of(&r);
        assert_eq!(l.branch.as_deref(), Some("main"));
        assert_eq!(l.head.as_ref(), Some(&l.commits[0].hash));
        assert_eq!((l.commits[0].subject.as_str(), &l.commits[0].parents), ("merge side", &vec![main, side.clone()]));
        assert_eq!((l.commits.len(), l.more), (4, false));
        let f = &l.commits[3];
        assert_eq!((&f.hash, f.author.as_str(), f.email.as_str(), f.subject.as_str(), f.body.as_str()), (&first, "Ann", "ann@example.com", "first", "why it was\nneeded"));
        assert!(f.time > 1_700_000_000 && f.parents.is_empty());
        let refs: Vec<(RefKind, &str, &str)> = l.refs.iter().map(|r| (r.kind, r.name.as_str(), r.hash.as_str())).collect();
        let head = l.head.as_deref().unwrap();
        assert_eq!(refs, [(RefKind::Local, "main", head), (RefKind::Local, "side/x", side.as_str()), (RefKind::Tag, "v1", first.as_str())], "a tag shows on its commit");
        // a path's commits
        let root = r.root();
        assert_eq!(on(move |b| touching(b, &root, "b.txt").unwrap()), HashSet::from([side]));
    }

    #[test]
    fn an_empty_repo_and_a_detached_head() {
        let r = repo("empty");
        let l = log_of(&r);
        assert_eq!((l.head, l.branch.as_deref(), l.commits.len()), (None, Some("main"), 0));
        r.write("a.txt", "1\n2\n");
        r.git(&["add", "a.txt"]);
        let root = r.root();
        let files = on(move |b| local(b, &root).unwrap()).files;
        assert_eq!((files[0].change, files[0].lines), (Change::Added, Some((2, 0))), "against nothing");
        let h = r.commit("one");
        r.git(&["checkout", "-q", "--detach"]);
        let l = log_of(&r);
        assert_eq!((l.head, l.branch), (Some(h), None));
    }

    /// A clone beside the repo, whose origin it is
    fn origin(r: &Repo) -> String {
        let bare = r.0.join("origin.git").to_string_lossy().into_owned();
        r.git(&["clone", "-q", "--bare", ".", &bare]);
        r.git(&["remote", "add", "origin", &bare]);
        r.git(&["fetch", "-q"]);
        bare
    }

    #[test]
    fn ahead_and_behind() {
        let r = repo("ahead");
        r.commit("one");
        r.commit("two");
        origin(&r);
        r.git(&["branch", "-q", "-u", "origin/main"]);
        r.git(&["reset", "-q", "--hard", "HEAD~1"]);
        r.commit("mine");
        r.commit("mine too");
        let main = log_of(&r).refs.into_iter().find(|x| x.kind == RefKind::Local).unwrap();
        assert_eq!((main.upstream.as_deref(), main.ahead, main.behind), (Some("origin/main"), 2, 1));
    }

    #[test]
    fn odd_file_names() {
        let r = repo("names");
        let names = ["Tiến độ (1).md", "a \"b\"\tc.txt", "-n", "[x]*.txt", "new\nline.txt"];
        for n in names {
            r.write(n, "x\n");
        }
        let mut want: Vec<(String, Change)> = names.iter().map(|n| (n.to_string(), Change::Untracked)).collect();
        want.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(r.local(), want);
        // each committed by its own name: "[x]*.txt" isn't a pattern
        r.write("[x]*.txt.txt", "x\n");
        let h = r.make(names.iter().map(|n| file(n, Change::Untracked)).collect(), "names").unwrap();
        let root = r.root();
        let mut files: Vec<String> = on(move |b| commit_files(b, &root, &h).unwrap()).into_iter().map(|f| f.path).collect();
        files.sort();
        assert_eq!(files, want.into_iter().map(|w| w.0).collect::<Vec<_>>());
        assert_eq!(r.local(), [("[x]*.txt.txt".to_string(), Change::Untracked)]);
    }

    #[test]
    fn a_page_is_the_file_on_its_new_side() {
        let r = repo("page");
        r.write("docs/a b.md", "# one\n");
        let first = r.commit("one");
        r.write("docs/a b.md", "# two\n");
        r.write("gone.md", "x\n");
        let second = r.commit("two");
        std::fs::remove_file(r.0.join("r/gone.md")).unwrap();
        let third = r.commit("three");
        r.write("docs/a b.md", "# now\n");
        let page = |of: DiffOf| {
            let root = r.root();
            on(move |b| super::page(b, &root, &of))
        };
        let at = |hash: &str, path: &str, c| page(DiffOf::Commit { hash: hash.into(), file: file(path, c) });
        assert_eq!(at(&first, "docs/a b.md", Change::Added), Ok(Patch::Text("# one\n".into())));
        assert_eq!(at(&second, "docs/a b.md", Change::Modified), Ok(Patch::Text("# two\n".into())));
        assert_eq!(at(&third, "gone.md", Change::Deleted), Ok(Patch::Text("x\n".into())), "a deleted file: as it was");
        assert_eq!(page(DiffOf::Local { file: file("docs/a b.md", Change::Modified) }), Ok(Patch::Text("# now\n".into())));
        assert!(page(DiffOf::Local { file: file("no.md", Change::Untracked) }).is_err());
        assert!(page(DiffOf::Local { file: file("docs/", Change::Untracked) }).is_err());
    }

    fn made(r: &Repo, of: PatchOf) -> Result<Vec<u8>, String> {
        let root = r.root();
        on(move |b| patch_set(b, &root, &of))
    }

    /// Another repo at this one's first commit; the patch put on it with `git <how>`.
    fn put_on(r: &Repo, name: &str, patch: &[u8], how: &[&str]) -> Repo {
        let there = repo(name);
        there.git(&["fetch", "-q", &r.root(), "main"]);
        there.git(&["reset", "-q", "--hard", &r.git(&["rev-list", "--max-parents=0", "main"])]);
        std::fs::write(there.0.join("p.patch"), patch).unwrap();
        there.git(&[how, &["../p.patch"]].concat());
        there
    }

    #[test]
    fn a_patch_set_makes_the_same_commits_elsewhere() {
        let r = repo("patch-set");
        r.write("a b.txt", "1\n2\n3\n");
        r.write("Tiến độ.md", "một\n");
        let first = r.commit("first");
        r.git(&["mv", "a b.txt", "c.txt"]);
        r.write("Tiến độ.md", "hai\n");
        let second = r.commit("Sửa tiến độ\n\nWith a body");
        std::fs::write(r.0.join("r/bin"), [0u8, 1, 2, 255, 0, 9]).unwrap();
        std::fs::remove_file(r.0.join("r/c.txt")).unwrap();
        r.git(&["config", "user.name", "Bình"]);
        let third = r.commit("binary, and a deletion");
        // the person's own settings change nothing in it
        for (k, v) in [("diff.noprefix", "true"), ("format.noprefix", "true"), ("format.attach", "x"), ("format.coverLetter", "true"), ("format.signature", "me"), ("diff.mnemonicPrefix", "true"), ("diff.external", "false")] {
            r.git(&["config", k, v]);
        }
        let p = made(&r, PatchOf::Commits(vec![third.clone(), second.clone()])).unwrap();
        let said = String::from_utf8_lossy(&p);
        assert!(said.find("PATCH 1/2").unwrap() < said.find("PATCH 2/2").unwrap(), "oldest first");
        let there = put_on(&r, "patch-set-there", &p, &["am", "-q"]);
        let log = |r: &Repo| r.git(&["log", "--format=%T %an %ad %B"]);
        assert_eq!(log(&there), log(&r));
        // one alone: it, not those since; the first too; and a merge, which has none
        for (hash, subject) in [(&first, "[PATCH] first"), (&second, "[PATCH] =?UTF-8?"), (&third, "[PATCH] binary, and a deletion")] {
            let p = made(&r, PatchOf::Commits(vec![hash.clone()])).unwrap();
            let said = String::from_utf8_lossy(&p);
            assert!(said.matches("\nSubject: ").count() == 1 && said.contains(&format!("Subject: {subject}")), "{said}");
        }
        r.git(&["switch", "-q", "-c", "side", &second]);
        r.write("side", "x\n");
        r.commit("side");
        r.git(&["switch", "-q", "main"]);
        r.git(&["merge", "-q", "--no-ff", "-m", "merged", "side"]);
        let merge = r.git(&["rev-parse", "HEAD"]);
        assert!(made(&r, PatchOf::Commits(vec![merge.clone()])).unwrap_err().contains("no change"));
        let p = made(&r, PatchOf::Commits(vec![merge, third])).unwrap();
        assert_eq!(String::from_utf8_lossy(&p).matches("Subject: ").count(), 1);
    }

    #[test]
    fn a_patch_of_the_ticked_changes() {
        let r = repo("patch-local");
        for n in ["a", "gone", "kept", "secret"] {
            r.write(n, &format!("{n} 1\n"));
        }
        r.commit("first");
        r.write("a", "a 2\n");
        r.write("kept", "not ticked\n");
        r.write("new dir/:new", "new\n");
        r.write("other", "not ticked\n");
        std::fs::remove_file(r.0.join("r/gone")).unwrap();
        r.git(&["rm", "-q", "--cached", "secret"]);
        r.write("secret", "SECRET\n");
        let before = (r.git(&["ls-files", "--stage"]), r.git(&["status", "--porcelain"]));
        let files = vec![file("a", Change::Modified), file("gone", Change::Deleted), file("new dir/:new", Change::Untracked), file("secret", Change::Deleted)];
        let p = made(&r, PatchOf::Local(files)).unwrap();
        assert!(!String::from_utf8_lossy(&p).contains("SECRET"), "taken out of git: as gone, not as it is on disk");
        assert_eq!((r.git(&["ls-files", "--stage"]), r.git(&["status", "--porcelain"])), before, "the index is left alone");
        let there = put_on(&r, "patch-local-there", &p, &["apply"]);
        let now = |n: &str| std::fs::read_to_string(there.0.join("r").join(n)).ok();
        assert_eq!((now("a").as_deref(), now("gone"), now("secret"), now("new dir/:new").as_deref(), now("kept").as_deref(), now("other")), (Some("a 2\n"), None, None, Some("new\n"), Some("kept 1\n"), None));
        assert!(made(&r, PatchOf::Local(vec![])).is_err());
        assert!(made(&r, PatchOf::Local(vec![file("no such", Change::Untracked)])).is_err());
        // before any commit
        let empty = repo("patch-empty");
        empty.write("a", "1\n");
        assert!(String::from_utf8_lossy(&made(&empty, PatchOf::Local(vec![file("a", Change::Untracked)])).unwrap()).contains("new file mode"));
    }

    #[test]
    fn a_patch_file_never_replaces_another() {
        assert_eq!(patch_name("Fix: the /parser/ (again)…"), "Fix_the_parser_again.patch");
        assert_eq!((patch_name("../../etc"), patch_name("…"), patch_name("Sửa lỗi v1.2")), ("etc.patch".into(), "changes.patch".into(), "Sửa_lỗi_v1.2.patch".into()));
        assert!(patch_name(&"dài ".repeat(60)).chars().count() < 70);
        let r = repo("save");
        let path = r.0.join("x.patch");
        let save = |path: PathBuf| on(move |b| save_new(b, &path, b"one"));
        assert_eq!(save(path.clone()), Ok(()));
        assert!(save(path.clone()).unwrap_err().contains("already"));
        assert_eq!(std::fs::read(&path).unwrap(), b"one");
        assert!(save(r.0.join("no/x.patch")).unwrap_err().contains("no such folder"));
    }

    #[test]
    fn a_folder_of_very_many_new_files_is_one_row() {
        let r = repo("many");
        r.write("a.txt", "1\n");
        r.commit("one");
        r.write("a.txt", "2\n");
        r.write("alone", "1\n");
        for n in 0..=MANY {
            r.write(&format!("node_modules/p{n}/i.js"), "x\n");
        }
        assert_eq!(r.local(), [("a.txt".into(), Change::Modified), ("alone".into(), Change::Untracked), ("node_modules/".into(), Change::Untracked)]);
        r.make(vec![file("node_modules/", Change::Untracked)], "all of them").unwrap();
        assert_eq!(r.git(&["show", "--name-only", "--format="]).lines().count(), MANY + 1);
        assert_eq!(r.local().len(), 2);
    }

    #[test]
    fn local_changes_of_every_kind() {
        let r = repo("local");
        for n in ["staged", "unstaged", "gone", "gone-staged", "old-name", "untracked-again", "clash"] {
            r.write(n, &format!("{n}\n2\n3\n4\n5\n"));
        }
        r.commit("one");
        r.git(&["switch", "-q", "-c", "other"]);
        r.write("clash", "theirs\n");
        r.commit("theirs");
        r.git(&["switch", "-q", "main"]);
        r.write("clash", "ours\n");
        r.commit("ours");
        r.write("staged", "changed\n");
        r.git(&["add", "staged"]);
        r.write("unstaged", "changed\n");
        std::fs::remove_file(r.0.join("r/gone")).unwrap();
        r.git(&["rm", "-q", "gone-staged"]);
        r.git(&["mv", "old-name", "new-name"]);
        r.git(&["rm", "-q", "--cached", "untracked-again"]);
        r.write("untracked-again", "changed\n");
        r.write("dir/new.txt", "a\nb");
        r.write("added-gone", "x");
        r.git(&["add", "added-gone"]);
        std::fs::remove_file(r.0.join("r/added-gone")).unwrap();
        let root = r.root();
        let l = on(move |b| local(b, &root).unwrap());
        assert!(!l.merging);
        let got: Vec<(&str, Change)> = l.files.iter().map(|f| (f.path.as_str(), f.change)).collect();
        assert_eq!(
            got,
            [
                ("dir/new.txt", Change::Untracked),
                ("gone", Change::Deleted),
                ("gone-staged", Change::Deleted),
                ("new-name", Change::Modified),
                ("staged", Change::Modified),
                ("unstaged", Change::Modified),
                ("untracked-again", Change::Modified),
            ]
        );
        let of = |p: &str| l.files.iter().find(|f| f.path == p).unwrap();
        assert_eq!(of("new-name").old.as_deref(), Some("old-name"));
        assert_eq!((of("dir/new.txt").lines, of("gone").lines, of("staged").lines), (Some((2, 0)), Some((0, 5)), Some((1, 5))));
        // a merge with a conflict
        let r = repo("conflict");
        r.write("clash", "1\n");
        r.commit("one");
        r.git(&["switch", "-q", "-c", "other"]);
        r.write("clash", "theirs\n");
        r.commit("theirs");
        r.git(&["switch", "-q", "main"]);
        r.write("clash", "ours\n");
        r.commit("ours");
        let root = r.root();
        let l = on(move |b| {
            assert!(run(b, &root, &["merge", "-q", "other"]).is_err());
            local(b, &root).unwrap()
        });
        assert_eq!((l.merging, l.files[0].change), (true, Change::Conflict));
        assert_eq!(l.message, "Merge branch 'other'", "without git's comments");
    }

    fn patch_of(r: &Repo, of: DiffOf) -> Patch {
        let root = r.root();
        on(move |b| patch(b, &root, &of).unwrap())
    }

    #[test]
    fn patches() {
        let r = repo("patch");
        r.write("a.txt", "1\n2\n");
        r.write("bin", "a\0b");
        let first = r.commit("first");
        let of = |hash: &str, f: File| DiffOf::Commit { hash: hash.into(), file: f };
        assert_eq!(patch_of(&r, of(&first, file("a.txt", Change::Added))), Patch::Text("@@ -0,0 +1,2 @@\n+1\n+2\n".into()));
        assert_eq!(patch_of(&r, of(&first, file("bin", Change::Added))), Patch::Binary);
        // a merge: against its first parent
        r.git(&["switch", "-q", "-c", "side"]);
        r.write("s.txt", "s\n");
        r.commit("side");
        r.git(&["switch", "-q", "main"]);
        r.git(&["mv", "a.txt", "b.txt"]);
        r.commit("moved");
        r.git(&["merge", "-q", "--no-ff", "-m", "merge", "side"]);
        let merge = r.git(&["rev-parse", "HEAD"]);
        let root = r.root();
        let h = merge.clone();
        let files = on(move |b| commit_files(b, &root, &h).unwrap());
        assert_eq!(files, [File { lines: Some((1, 0)), ..file("s.txt", Change::Added) }]);
        assert_eq!(patch_of(&r, of(&merge, files[0].clone())), Patch::Text("@@ -0,0 +1 @@\n+s\n".into()));
        // a rename, nothing else changed
        let (root, moved) = (r.root(), r.git(&["rev-parse", "HEAD^1"]));
        let h = moved.clone();
        let files = on(move |b| commit_files(b, &root, &h).unwrap());
        assert_eq!(files, [File { old: Some("a.txt".into()), lines: Some((0, 0)), ..file("b.txt", Change::Modified) }]);
        assert_eq!(patch_of(&r, of(&moved, files[0].clone())), Patch::Text(String::new()));
        // the work tree, whatever the person's own diff settings are
        r.git(&["config", "diff.external", "false"]);
        r.git(&["config", "diff.noprefix", "true"]);
        r.git(&["config", "color.ui", "always"]);
        r.write("b.txt", "1\n3");
        assert_eq!(patch_of(&r, DiffOf::Local { file: file("b.txt", Change::Modified) }), Patch::Text("@@ -1,2 +1,2 @@\n 1\n-2\n+3\n\\ No newline at end of file\n".into()));
        r.write("new.txt", "n1\nn2");
        assert_eq!(patch_of(&r, DiffOf::Local { file: file("new.txt", Change::Untracked) }), Patch::Text("@@ -0,0 +1,2 @@\n+n1\n+n2\n".into()));
        r.write("empty", "");
        assert_eq!(patch_of(&r, DiffOf::Local { file: file("empty", Change::Untracked) }), Patch::Text(String::new()));
        r.write("bin2", "\0");
        assert_eq!(patch_of(&r, DiffOf::Local { file: file("bin2", Change::Untracked) }), Patch::Binary);
        r.write("big", &"x\n".repeat(PATCH));
        assert_eq!(patch_of(&r, DiffOf::Local { file: file("big", Change::Untracked) }), Patch::Large);
        r.write("b.txt", &"x\n".repeat(PATCH));
        assert_eq!(patch_of(&r, DiffOf::Local { file: file("b.txt", Change::Modified) }), Patch::Large);
        let root = r.root();
        assert!(on(move |b| patch(b, &root, &DiffOf::Local { file: file("nowhere", Change::Untracked) })).is_err());
    }

    /// Claude commits in the same repo at the same moment: reading neither fails nor leaves a lock or a new index.
    #[test]
    fn reading_takes_no_lock() {
        let r = repo("lock");
        r.write("a.txt", "1\n");
        r.commit("one");
        r.write("a.txt", "2\n");
        r.write(".git/index.lock", "");
        let index = std::fs::read(r.0.join("r/.git/index")).unwrap();
        assert_eq!(r.local(), [("a.txt".to_string(), Change::Modified)]);
        log_of(&r);
        assert_eq!(std::fs::read(r.0.join("r/.git/index")).unwrap(), index);
    }

    #[test]
    fn commits_only_the_ticked_files() {
        let r = repo("ticked");
        for n in ["a", "b", "c", "d", "moved"] {
            r.write(n, &format!("{n} 1\n{n} 2\n{n} 3\n")); // each its own: git finds a rename by what is in it
        }
        r.commit("one");
        r.write("a", "changed\n");
        r.write("b", "changed\n");
        r.write("staged", "x\n");
        r.git(&["add", "b", "staged"]);
        r.write("new", "n\n");
        r.write("other-new", "n\n");
        std::fs::remove_file(r.0.join("r/c")).unwrap();
        r.git(&["rm", "-q", "d"]);
        r.git(&["mv", "moved", "to"]);
        let mut to = file("to", Change::Modified);
        to.old = Some("moved".into());
        let files = vec![file("a", Change::Modified), file("c", Change::Deleted), file("d", Change::Deleted), file("new", Change::Untracked), to];
        let h = r.make(files, "  the message\n\nwith a body  ").unwrap();
        assert_eq!(h, r.git(&["rev-parse", "HEAD"]));
        assert_eq!(r.git(&["log", "-1", "--format=%B"]), "the message\n\nwith a body");
        let root = r.root();
        let mut done: Vec<(String, Change)> = on(move |b| commit_files(b, &root, &h).unwrap()).into_iter().map(|f| (f.path, f.change)).collect();
        done.sort_by(|a, b| a.0.cmp(&b.0));
        let want = [("a", Change::Modified), ("c", Change::Deleted), ("d", Change::Deleted), ("new", Change::Added), ("to", Change::Modified)];
        assert_eq!(done, want.map(|(p, c)| (p.to_string(), c)));
        // what wasn't ticked is as it was: staged stays staged
        assert_eq!(r.git(&["diff", "--cached", "--name-only"]), "b\nstaged");
        assert_eq!(r.local(), [("b", Change::Modified), ("other-new", Change::Untracked), ("staged", Change::Added)].map(|(p, c)| (p.to_string(), c)));
        assert_eq!(r.make(vec![], "x"), Err("No file is ticked".into()));
        assert!(r.make(vec![file("b", Change::Modified)], " \n").is_err());
    }

    #[test]
    fn the_first_commit_of_a_repo() {
        let r = repo("first");
        r.write("a", "1\n");
        r.write("b", "1\n");
        r.make(vec![file("a", Change::Untracked)], "-first").unwrap();
        assert_eq!(r.git(&["log", "--format=%s", "--name-only"]), "-first\n\na");
        assert_eq!(r.local(), [("b".to_string(), Change::Untracked)]);
    }

    #[test]
    fn a_failing_hook_says_why_and_commits_nothing() {
        let r = repo("hook");
        r.write("a", "1\n");
        let one = r.commit("one");
        r.write(".git/hooks/pre-commit", "#!/bin/sh\necho 'lint: a is wrong'\nexit 1\n");
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(r.0.join("r/.git/hooks/pre-commit"), std::fs::Permissions::from_mode(0o755)).unwrap();
        r.write("a", "2\n");
        r.write("new", "n\n");
        let e = r.make(vec![file("a", Change::Modified), file("new", Change::Untracked)], "two").unwrap_err();
        assert!(e.contains("lint: a is wrong"), "{e}");
        assert_eq!(r.git(&["rev-parse", "HEAD"]), one);
        assert_eq!(r.git(&["diff", "--cached", "--name-only"]), "", "nothing left staged for the next `git commit` to take");
        std::fs::remove_file(r.0.join("r/.git/hooks/pre-commit")).unwrap();
        assert_eq!(r.local(), [("a".to_string(), Change::Modified), ("new".to_string(), Change::Untracked)]);
        r.make(vec![file("new", Change::Untracked)], "two").unwrap();
        assert_eq!(r.git(&["show", "HEAD:new"]), "n");
    }

    /// git tells a file changed in the second it was added by the index being no newer than that.
    #[test]
    fn a_refused_commit_hides_no_change() {
        let r = repo("racy");
        r.commit("none");
        let into = || std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().subsec_millis();
        while into() > 200 {
            std::thread::sleep(Duration::from_millis(10));
        }
        r.write("a", "1\n");
        r.commit("one");
        r.write("a", "2\n"); // the same size, in the same second
        hook(&r, "pre-commit", "sleep 1.1\nexit 1");
        assert!(r.make(vec![file("a", Change::Modified)], "two").is_err());
        assert_eq!(r.local(), [("a".to_string(), Change::Modified)]);
    }

    fn hook(r: &Repo, name: &str, script: &str) {
        use std::os::unix::fs::PermissionsExt;
        r.write(&format!(".git/hooks/{name}"), &format!("#!/bin/sh\n{script}\n"));
        std::fs::set_permissions(r.0.join("r/.git/hooks").join(name), std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn a_file_taken_out_of_git_but_kept_on_disk_is_never_committed_again() {
        let r = repo("untracked");
        r.write(".env", "KEY=placeholder\n");
        r.write("a", "1\n");
        r.write("b", "1\n");
        r.commit("one");
        // what `git rm --cached .env` and an ignore are for: the file stays, out of git
        r.git(&["rm", "-q", "--cached", ".env"]);
        r.write(".env", "KEY=real-secret\n");
        r.write(".gitignore", ".env\n");
        r.write("a", "2\n");
        let files = vec![file(".env", Change::Deleted), file(".gitignore", Change::Untracked), file("a", Change::Modified)];
        r.make(files.clone(), "untrack .env").unwrap();
        assert_eq!(r.git(&["show", "--name-status", "--format="]), "D\t.env\nA\t.gitignore\nM\ta");
        assert_eq!((r.git(&["log", "--all", "-S", "real-secret", "--format=%s"]), r.local()), (String::new(), vec![]));
        assert_eq!(std::fs::read_to_string(r.0.join("r/.env")).unwrap(), "KEY=real-secret\n", "and it is still there");
        // with something else staged and not ticked it can't be told apart: said, and nothing is changed
        r.git(&["reset", "-q", "--hard", "HEAD~1"]);
        r.git(&["rm", "-q", "--cached", ".env"]);
        r.write("a", "2\n");
        r.write("b", "2\n");
        r.git(&["add", "b"]);
        let staged = r.git(&["ls-files", "--stage"]);
        let e = r.make(vec![file(".env", Change::Deleted), file("a", Change::Modified)], "x").unwrap_err();
        assert!(e.contains(".env") && e.contains("tick b"), "{e}");
        assert_eq!((r.git(&["ls-files", "--stage"]), r.git(&["log", "--format=%s"])), (staged.clone(), "one".into()));
        // refused by a hook: the same
        r.git(&["reset", "-q", "b"]);
        let staged = r.git(&["ls-files", "--stage"]);
        hook(&r, "pre-commit", "exit 1");
        assert!(r.make(vec![file(".env", Change::Deleted), file("a", Change::Modified)], "x").is_err());
        assert_eq!(r.git(&["ls-files", "--stage"]), staged);
    }

    #[test]
    fn a_refused_commit_leaves_the_index_as_it_was() {
        let r = repo("refused-index");
        r.write("a", "1\n");
        r.write("clash", "1\n");
        r.commit("one");
        hook(&r, "pre-commit", "exit 1");
        r.write("a", "staged\n");
        r.git(&["add", "a"]);
        r.write("a", "on disk\n");
        r.write("new", "n\n");
        let state = |r: &Repo| (r.git(&["ls-files", "--stage"]), r.git(&["status", "--porcelain"]));
        let before = state(&r);
        assert!(r.make(vec![file("a", Change::Modified), file("new", Change::Untracked)], "two").is_err());
        assert_eq!(state(&r), before, "the new file is unknown to git again");
        r.git(&["stash", "-q"]);
        r.git(&["stash", "drop", "-q"]);
        // a merge too, where everything is staged before the hook has its say
        std::fs::remove_file(r.0.join("r/.git/hooks/pre-commit")).unwrap();
        r.git(&["switch", "-q", "-c", "other"]);
        r.write("clash", "theirs\n");
        r.commit("theirs");
        r.git(&["switch", "-q", "main"]);
        r.git(&["merge", "-q", "--no-ff", "--no-commit", "other"]);
        hook(&r, "pre-commit", "exit 1");
        r.write("a", "staged\n");
        r.git(&["add", "a"]);
        r.write("a", "on disk\n");
        let before = state(&r);
        assert!(r.make(vec![file("new", Change::Untracked)], "merge").is_err());
        assert_eq!(state(&r), before);
        // two parents still, once it goes through
        std::fs::remove_file(r.0.join("r/.git/hooks/pre-commit")).unwrap();
        r.make(vec![], "merge").unwrap();
        assert_eq!(r.git(&["log", "-1", "--format=%P"]).split(' ').count(), 2);
    }

    #[test]
    fn a_merge_started_meanwhile_is_not_committed_as_something_else() {
        let r = repo("raced");
        r.write("a", "1\n");
        r.commit("one");
        r.git(&["switch", "-q", "-c", "other"]);
        r.write("b", "theirs\n");
        r.commit("theirs");
        r.git(&["switch", "-q", "main"]);
        r.write("a", "2\n");
        r.git(&["merge", "-q", "--no-ff", "--no-commit", "other"]);
        let (root, what) = (r.root(), ToCommit { files: vec![file("a", Change::Modified)], merging: false, message: "only a".into() });
        let e = on(move |b| commit(b, &root, &what).unwrap_err());
        assert!(e.contains("merge was started"), "{e}");
        assert_eq!(r.git(&["log", "--format=%s"]), "one");
    }

    #[test]
    fn hooks_run_as_from_a_terminal() {
        let r = repo("hook-env");
        for n in ["x.kt", "[x]a.txt", "xa.txt", ":odd", "-n", "Tiến độ.md"] {
            r.write(n, "1\n");
        }
        r.commit("one");
        // a lint that asks git for the staged Kotlin files; its locale; and something it leaves running
        hook(&r, "pre-commit", "git diff --cached --name-only -- '*.kt' > ../seen\necho \"${LC_ALL-unset}\" >> ../seen\nsleep 6 &\necho checked");
        for n in ["x.kt", "[x]a.txt", "xa.txt", ":odd", "-n", "Tiến độ.md"] {
            r.write(n, "2\n");
        }
        let start = std::time::Instant::now();
        let ticked = ["x.kt", "[x]a.txt", ":odd", "-n", "Tiến độ.md"].map(|n| file(n, Change::Modified)).to_vec();
        r.make(ticked, "two").unwrap();
        assert!(start.elapsed() < Duration::from_secs(5), "what the hook left running isn't waited for");
        let own = std::env::var("LC_ALL").unwrap_or("unset".into());
        assert_eq!(std::fs::read_to_string(r.0.join("seen")).unwrap(), format!("x.kt\n{own}\n"));
        assert_eq!(r.local(), [("xa.txt".to_string(), Change::Modified)], "each path is a name, not a pattern");
    }

    #[test]
    fn a_merge_commits_everything() {
        let r = repo("merge");
        r.write("clash", "1\n");
        r.write("free", "1\n");
        r.commit("one");
        r.git(&["switch", "-q", "-c", "other"]);
        r.write("clash", "theirs\n");
        r.write("free", "theirs\n");
        r.commit("theirs");
        r.git(&["switch", "-q", "main"]);
        r.write("clash", "ours\n");
        r.commit("ours");
        let root = r.root();
        on(move |b| assert!(run(b, &root, &["merge", "-q", "other"]).is_err()));
        let e = r.make(vec![file("free", Change::Modified)], "merge").unwrap_err();
        assert!(e.contains("conflicts left"), "{e}");
        r.write("clash", "both\n");
        r.git(&["add", "clash"]);
        r.write("stray", "x\n");
        r.make(vec![], "merged by hand").unwrap();
        assert_eq!(r.git(&["log", "-1", "--format=%s %P"]).split(' ').count(), 5, "two parents");
        assert_eq!((r.git(&["show", "HEAD:clash"]), r.git(&["show", "HEAD:free"])), ("both".into(), "theirs".into()));
        assert_eq!(r.local(), [("stray".to_string(), Change::Untracked)], "a file git doesn't know stays out unless ticked");
    }

    fn plan(r: &Repo) -> Result<Push, String> {
        let root = r.root();
        on(move |b| push_plan(b, &root))
    }

    fn send(r: &Repo, p: &Push) -> Result<(), String> {
        let (root, p) = (r.root(), p.clone());
        on(move |b| push(b, &root, &p))
    }

    #[test]
    fn pushes_to_the_upstream_and_a_new_branch_to_origin() {
        let r = repo("push");
        r.commit("one");
        assert_eq!(plan(&r), Err("This repo has no remote to push to".into()));
        let bare = origin(&r);
        r.git(&["branch", "-q", "-u", "origin/main"]);
        assert_eq!(plan(&r).unwrap().commits.len(), 0);
        r.commit("two");
        r.commit("three");
        let p = plan(&r).unwrap();
        assert_eq!((p.remote.as_str(), p.to.as_str(), p.new, p.commits.len()), ("origin", "main", false, 2));
        assert!(p.commits[0].ends_with(" three"), "{:?}", p.commits);
        send(&r, &p).unwrap();
        assert_eq!(r.git(&["--git-dir", &bare, "log", "--format=%s", "main"]), "three\ntwo\none");
        // a branch made from origin/main follows it: pushed as itself, never to main
        r.git(&["switch", "-q", "-c", "fix/x", "--track", "origin/main"]);
        r.commit("four");
        let p = plan(&r).unwrap();
        assert_eq!((p.to.as_str(), p.new, p.follows.as_deref(), p.commits.len()), ("fix/x", true, Some("origin/main"), 1));
        send(&r, &p).unwrap();
        assert_eq!(r.git(&["--git-dir", &bare, "log", "-1", "--format=%s", "main"]), "three");
        assert_eq!(r.git(&["rev-parse", "--abbrev-ref", "@{upstream}"]), "origin/fix/x");
        assert!(!plan(&r).unwrap().new);
        r.git(&["checkout", "-q", "--detach"]);
        assert!(plan(&r).is_err());
    }

    #[test]
    fn a_refused_push_says_why() {
        let r = repo("refused");
        r.commit("one");
        r.commit("two");
        let bare = origin(&r);
        r.git(&["branch", "-q", "-u", "origin/main"]);
        r.git(&["reset", "-q", "--hard", "HEAD~1"]);
        r.commit("another two");
        let e = send(&r, &plan(&r).unwrap()).unwrap_err();
        assert!(e.contains("rejected"), "{e}");
        assert_eq!(r.git(&["--git-dir", &bare, "log", "-1", "--format=%s", "main"]), "two", "never by force");
    }

    #[test]
    fn a_push_sends_what_was_shown_or_nothing() {
        let r = repo("moved");
        r.commit("one");
        let bare = origin(&r);
        r.commit("two");
        let p = plan(&r).unwrap();
        r.commit("made by Claude meanwhile");
        let e = send(&r, &p).unwrap_err();
        assert!(e.contains("main has changed"), "{e}");
        assert_eq!(r.git(&["--git-dir", &bare, "log", "-1", "--format=%s", "main"]), "one");
        send(&r, &plan(&r).unwrap()).unwrap();
        assert_eq!(r.git(&["--git-dir", &bare, "log", "-1", "--format=%s", "main"]), "made by Claude meanwhile");
    }

    #[test]
    fn a_repo_inside_the_repo_is_called_one() {
        let r = repo("nested");
        r.commit("one");
        std::fs::create_dir_all(r.0.join("r/inner/.git")).unwrap();
        let root = r.root();
        let e = on(move |b| patch(b, &root, &DiffOf::Local { file: file("inner/", Change::Untracked) }).unwrap_err());
        assert!(e.contains("A repo inside this one"), "{e}");
    }

    /// The reader asked until its data is as said.
    fn follow(g: &mut Git, what: &str, done: impl Fn(&Data) -> bool) {
        let end = std::time::Instant::now() + Duration::from_secs(8);
        while !done(&g.data) {
            assert!(std::time::Instant::now() < end, "{what}: {:?}", g.data);
            std::thread::sleep(Duration::from_millis(20));
            g.poll();
        }
    }

    #[test]
    fn the_reader_follows_a_repo() {
        let r = repo("reader");
        r.write("src/a.txt", "1\n");
        let one = r.commit("one");
        let mut g = Git::new(&egui::Context::default(), true);
        let mut w = Want { cwd: r.0.join("r/src").to_string_lossy().into(), ..Default::default() };
        // only the status bar: the repo of its folder, and the branch
        g.want(Some(w.clone()));
        follow(&mut g, "branch", |d| d.branch.is_some());
        assert_eq!((g.data.root.as_ref(), g.data.branch.as_deref(), g.data.log.is_none()), (Some(&r.root()), Some("main"), true));
        // the window opened
        w.open = true;
        w.commit = Some(one.clone());
        g.want(Some(w.clone()));
        follow(&mut g, "log and files", |d| d.log.is_some() && d.files.is_some() && d.local.is_some());
        assert_eq!(g.data.files.as_ref().unwrap().1[0].path, "src/a.txt");
        // a commit made outside shows up by itself
        r.write("src/a.txt", "2\n");
        follow(&mut g, "a change", |d| d.local.as_ref().is_some_and(|l| l.files.len() == 1));
        r.commit("two");
        follow(&mut g, "a commit", |d| d.log.as_ref().is_some_and(|l| l.commits.len() == 2) && d.local.as_ref().is_some_and(|l| l.files.is_empty()));
        // a local diff follows the file; a path's commits
        r.write("src/a.txt", "3\n");
        w.diff = Some(DiffOf::Local { file: file("src/a.txt", Change::Modified) });
        w.path = "src/".into();
        g.want(Some(w.clone()));
        follow(&mut g, "a diff", |d| matches!(&d.patch, Some((_, p)) if matches!(&**p, Ok(Patch::Text(t)) if t.contains("+3"))));
        r.write("src/a.txt", "4\n");
        follow(&mut g, "a diff again", |d| matches!(&d.patch, Some((_, p)) if matches!(&**p, Ok(Patch::Text(t)) if t.contains("+4"))));
        follow(&mut g, "paths", |d| d.paths.as_ref().is_some_and(|(p, s)| p == "src/" && s.len() == 2));
        // another repo starts afresh
        let other = repo("reader-other");
        w.pick = Some(other.root());
        g.want(Some(w.clone()));
        follow(&mut g, "another repo", |d| d.root.as_ref() == Some(&other.root()) && d.log.is_some());
        assert_eq!((g.data.log.as_ref().unwrap().commits.len(), g.data.repos.clone()), (0, vec![r.root()]));
        // and one that goes away says so
        std::fs::remove_dir_all(other.0.join("r")).unwrap();
        follow(&mut g, "gone", |d| d.err.as_ref().is_some_and(|e| e.contains("isn't a git repo any more")));
        assert!(g.data.log.is_none());
        // nothing is read while hidden
        w.pick = None;
        g.want(Some(w));
        follow(&mut g, "back", |d| d.err.is_none() && d.local.is_some());
        g.want(None);
        std::thread::sleep(Duration::from_millis(300));
        g.poll();
        let before = g.data.clone();
        r.commit("while hidden");
        std::thread::sleep(EVERY + Duration::from_millis(400));
        g.poll();
        assert_eq!(g.data, before);
    }

    #[test]
    fn a_folder_outside_any_repo() {
        let r = repo("outside");
        r.write("src/a", "1");
        let mut g = Git::new(&egui::Context::default(), true);
        g.want(Some(Want { cwd: "/".into(), others: vec![r.0.join("r/src").to_string_lossy().into(), r.root(), "/x".into()], open: true, ..Default::default() }));
        follow(&mut g, "others", |d| !d.others.is_empty());
        assert_eq!(g.data.others, [r.root()], "another session's folder: its repo, once");
        assert_eq!((g.data.root.clone(), g.data.err.clone()), (None, None));
    }
}
