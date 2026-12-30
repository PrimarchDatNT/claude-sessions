//! What the Git window asks git for: read as it is shown, and one commit, push or patch at a time on a thread.
use crate::app::App;
use crate::app::tab::Tool;
use crate::beside::Beside;
use crate::git::{self, Push};
use crate::gitui::{self, DiffView, GitView};
use eframe::egui;
use std::path::PathBuf;

/// A commit or a push going on, on a thread of its own: the repo, and its answer.
pub(super) struct GitJob {
    rx: std::sync::mpsc::Receiver<GitDone>,
    root: String,
}

/// Git busy with nothing that changes a repo
pub(super) const READING: &str = "Reading…";

pub(super) const PATCHING: &str = "Making the patch…";

pub(super) enum GitDone {
    /// not pushed: this branch has moved since the push was shown, and what one sends now
    Moved(String, Result<Push, String>),
    /// its message; the new commit; and, when it was to be pushed, what that sends
    Commit(git::ToCommit, Result<String, String>, Option<Result<Push, String>>),
    Plan(Result<Push, String>),
    /// saved there, or (None) for the clipboard
    Patch(git::PatchOf, Option<PathBuf>, Result<Vec<u8>, String>),
    Push(Push, Result<(), String>),
}

impl App {
    /// What the Git window, a diff and the status bar show of tab `i`'s repo, for the reader.
    pub(super) fn git_want(&self, i: usize) -> git::Want {
        let (t, d) = (&self.m.tabs[i], &self.m.git.data);
        // hidden, with no diff of it either: the repo Claude works in now
        let at = t.git_at.as_ref().filter(|_| t.tools.git || self.v.beside.get(&t.id).is_some_and(|b| b.diff().is_some()));
        let pick = t.git_pick.as_ref().or(at).cloned();
        // what is picked in the repo shown: not asked of another one
        let root = d.root.as_ref().filter(|r| d.tab == t.id && pick.as_ref().is_none_or(|p| p == *r));
        let view = root.and_then(|r| self.v.git.get(r));
        let diff = self.v.beside.get(&t.id).filter(|b| b.front).and_then(Beside::diff).filter(|d| Some(&d.root) == root);
        let others = (0..self.m.tabs.len()).filter(|&k| k != i).flat_map(|k| self.m.repos(k).iter().chain([&self.m.tabs[k].cwd]));
        git::Want {
            tab: t.id,
            repos: self.m.repos(i).to_vec(),
            cwd: t.cwd.clone(),
            others: others.cloned().collect(),
            pick,
            open: t.tools.shown(Tool::Git) || diff.is_some() || self.v.branch_menu,
            commit: view.and_then(GitView::wants_commit),
            diff: diff.map(|x| x.of.clone()),
            page: diff.is_some_and(DiffView::wants_page),
            path: view.map(|v| v.wants_path().to_string()).unwrap_or_default(),
        }
    }

    /// Git at work for a repo, on a thread of its own, one thing at a time; git_done takes its answer.
    pub(super) fn git_run(&mut self, ctx: &egui::Context, what: &'static str, root: String, f: impl FnOnce(&cs::Blocking) -> GitDone + Send + 'static) {
        if let Some(busy) = &self.m.git_busy {
            return self.v.toast(format!("Git is busy: {busy}"), ctx);
        }
        self.v.git.entry(root.clone()).or_default().failed = None;
        let (tx, rx) = std::sync::mpsc::channel();
        let c = ctx.clone();
        cs::Blocking::spawn(move |b| {
            let _ = tx.send(f(b));
            c.request_repaint();
        });
        *self.m.git_job.get() = Some(GitJob { rx, root });
        self.m.git_busy = Some(what.into());
    }

    /// A commit or a push that ended: said, and what comes next.
    pub(super) fn git_done(&mut self, ctx: &egui::Context) {
        use std::sync::mpsc::TryRecvError;
        let Some(job) = self.m.git_job.get() else { return };
        let done = match job.rx.try_recv() {
            Ok(d) => Some(d),
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => None, // its thread died
        };
        let root = std::mem::take(&mut job.root);
        *self.m.git_job.get() = None;
        self.m.git_busy = None;
        self.m.git.refresh();
        let v = self.v.git.entry(root.clone()).or_default();
        let (mut said, mut plan) = (None, None);
        match done {
            Some(GitDone::Commit(what, Ok(hash), then)) => {
                v.committed(&what);
                said = Some(format!("Committed {}", hash.get(..8).unwrap_or(&hash)));
                plan = then;
            }
            Some(GitDone::Commit(_, Err(e), _)) => {
                said = Some("Nothing was committed: the Git window says why".into());
                v.failed(e);
            }
            Some(GitDone::Plan(p)) => plan = Some(p),
            Some(GitDone::Moved(branch, p)) => {
                said = Some(format!("{branch} has changed since: this is what a push sends now"));
                plan = Some(p);
            }
            Some(GitDone::Push(p, Ok(()))) => said = Some(format!("Pushed to {}/{}", p.remote, p.to)),
            Some(GitDone::Push(_, Err(e))) => {
                said = Some("The push didn't go through: the Git window says why".into());
                v.failed(e);
            }
            Some(GitDone::Patch(of, to, made)) => {
                let made = match (made, &to) {
                    (Ok(p), None) => String::from_utf8(p).map(|p| ctx.copy_text(p)).map_err(|_| "Not all of it is UTF-8 text: save it to a file".to_string()),
                    (made, _) => made.map(|_| ()),
                };
                match (made, self.v.patch_dlg.as_mut()) {
                    (Ok(()), _) => {
                        said = Some(match &to {
                            Some(p) => format!("Saved {}", cs::tilde(&p.to_string_lossy())),
                            None => format!("Copied the patch of {}", gitui::what(&of)),
                        });
                        if let Some(dir) = to.as_ref().and_then(|p| p.parent()) {
                            self.v.ui.patch_dir = Some(dir.to_string_lossy().into());
                            self.v.save_ui();
                        }
                        self.v.patch_dlg = None;
                        self.v.refocus_terminal();
                    }
                    (Err(e), Some(d)) => d.why = e,
                    (Err(e), None) => said = Some(format!("No patch was made: {e}")),
                }
            }
            None => said = Some("Git ended without an answer".into()),
        }
        match plan {
            Some(Ok(p)) if p.commits.is_empty() && !p.new => said = Some(format!("Nothing to push: {}/{} has it all", p.remote, p.to)),
            Some(Ok(p)) => self.v.push_ask = Some((root, p)),
            Some(Err(e)) => said = Some(said.map_or(e.clone(), |s| format!("{s}. Not pushed: {e}"))),
            None => {}
        }
        if let Some(t) = said {
            self.v.toast(t, ctx);
        }
    }
}
