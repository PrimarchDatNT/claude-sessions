//! What is on screen: the selection, the dialogs with what is typed in them, the folds, the search.
use crate::app::folder_dialog::Picked;
use crate::app::log::{LogView, read_log};
use crate::app::model::Model;
use crate::app::saved::{Sort, UiPrefs};
use crate::beside::Beside;
use crate::git::{self, Push};
use crate::gitui::GitView;
use crate::md::Md;
use crate::term;
use crate::tokens::Account;
use eframe::egui::{self, Rect};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

/// "Delete this session?" asked: its id, and the open tab it is in (the tab closes first), if any
pub(super) struct DeleteAsk {
    pub(super) id: String,
    pub(super) tab: Option<u64>,
}

/// The Clean up dialog (Act::Cleanup): the recent sessions to pick from, moved to the trash at once; and the trash
pub(super) struct Cleanup {
    pub(super) trash_tab: bool,
    pub(super) picked: HashSet<String>,
    pub(super) by_size: bool,
    /// sessions a claude or a background job uses (cs::busy, read when the dialog opened): not pickable
    pub(super) busy: HashMap<String, &'static str>,
    pub(super) trash: Vec<cs::trash::Entry>,
    /// "Empty the trash?" asked, in the dialog's footer
    pub(super) empty_ask: bool,
}

/// How long the Undo of a delete stays on screen, s
pub(super) const UNDO_SECS: f64 = 10.0;

/// The Create Patch dialog
pub(super) struct PatchDlg {
    pub(super) root: String,
    pub(super) of: git::PatchOf,
    /// the file, as typed (`~` form)
    pub(super) path: String,
    /// why the last try made none
    pub(super) why: String,
    pub(super) browse: Option<std::sync::mpsc::Receiver<Picked>>,
}

/// "Kill this process?" asked; force: it didn't quit when asked, SIGKILL
pub(super) struct KillAsk {
    pub(super) p: crate::sysmon::Proc,
    pub(super) force: bool,
}

pub(super) struct IconPick {
    pub(super) key: String,
    pub(super) title: String,
    pub(super) cwd: String,
    pub(super) query: String,
    /// the All icons tab (else Suggested), with its pictures once opened
    pub(super) all_tab: bool,
    pub(super) all: Option<crate::icon_grid::AllTab>,
}

impl IconPick {
    pub(super) fn new(key: String, title: String, cwd: String, query: String) -> Self {
        Self { key, title, cwd, query, all_tab: false, all: None }
    }
}

pub(super) struct NewDlg {
    pub(super) path: String,
    /// recent session folders, newest first, `~` form
    pub(super) dirs: Vec<String>,
    /// rows under the field for `shown_for` (recomputed when the field changes)
    pub(super) shown: Vec<cs::folders::Suggestion>,
    pub(super) shown_for: Option<String>,
    /// row picked with ↑↓ (Enter opens it)
    pub(super) sel: Option<usize>,
    /// the field was filled in code: put the cursor at its end
    pub(super) cursor_end: bool,
    /// the system's folder picker (Browse…) while it is open
    pub(super) browse: Option<std::sync::mpsc::Receiver<Picked>>,
}

/// What is on screen (see App::v).
pub(super) struct View {
    pub(super) sel: Option<usize>,
    pub(super) search: String,
    pub(super) focus_search: bool,
    pub(super) new_dlg: Option<NewDlg>,
    pub(super) confirm: Option<String>,
    /// "Quit?" asked: the window was closed (or ⌘Q) while Claude was working in a tab
    pub(super) quit_ask: bool,
    /// "Close this terminal?" asked for this tab id: Claude is working in it
    pub(super) close_ask: Option<u64>,
    /// "Close this shell?" asked for these shells (their ids): a program runs in them
    pub(super) shell_ask: Option<Vec<u64>>,
    pub(super) delete_ask: Option<DeleteAsk>,
    pub(super) cleanup: Option<Cleanup>,
    /// what the last delete moved to the trash, and when (term::clock): Undo for UNDO_SECS
    pub(super) undo: Option<(Vec<cs::trash::Entry>, f64)>,
    pub(super) toast: Option<(String, f64)>,
    pub(super) ui: UiPrefs,
    pub(super) icon_pick: Option<IconPick>,
    /// every installed icon, read on a thread the first time a picker opens
    pub(super) icon_catalog: crate::icon_grid::Catalog,
    pub(super) log_view: Option<LogView>,
    /// one of a tab's sub tasks in place of its terminal (src/subtasks.rs), as the log is; the two never show at once
    pub(super) task_view: Option<crate::subtasks::TaskView>,
    /// a tab's sub tasks unfolded (true) or folded (false) by hand, by tab id; else unfolded while one runs
    pub(super) sub_open: HashMap<u64, bool>,
    /// how many of a tab's earlier sub tasks (earlier requests', newest first) are listed too, by tab id
    pub(super) sub_more: HashMap<u64, usize>,
    /// nothing held Esc when the last frame ended: an Esc now closes the log (log_list)
    pub(super) esc_free: bool,
    /// the selected tab's terminal is to take the keyboard back (a dialog closed): App::draw passes it on
    pub(super) refocus: bool,
    /// the Git window's state, by repo: its filters, what is ticked, the message typed
    pub(super) git: HashMap<String, GitView>,
    /// the file whose diff is open over a tab's (its id) terminal
    pub(super) beside: HashMap<u64, Beside>,
    /// "Push 3 commits to origin/main?" asked for this repo
    pub(super) push_ask: Option<(String, Push)>,
    pub(super) patch_dlg: Option<PatchDlg>,
    /// Esc pressed in the Git window: on its release the keyboard goes back to Claude
    pub(super) git_esc: bool,
    /// the shell that had the keyboard when the last frame ended: ⌘W closes it rather than the session
    pub(super) shell_focus: Option<u64>,
    /// or Claude's terminal has it
    pub(super) claude_focus: bool,
    /// a demo or screenshot run (a log or a task opens with its detail when asked to)
    demo: bool,
    /// where the folds are kept (None: not kept, as in demo runs and tests)
    pub(super) ui_file: Option<PathBuf>,
    /// the top processes listed under MACHINE (clicking CPU or RAM), sorted by that
    pub(super) procs: Option<Sort>,
    /// the processes on screen and their sort: kept while the pointer is over the list (or its menu is open), so
    /// nothing moves under a click
    pub(super) proc_view: Vec<crate::sysmon::Proc>,
    pub(super) proc_view_sort: Option<Sort>,
    /// where the list was last frame, and whether it was held then
    pub(super) proc_rect: Rect,
    pub(super) proc_held: bool,
    pub(super) kill_ask: Option<KillAsk>,
    /// "Reopen with another token?" asked: the tab (id), the account, while Claude works in it
    pub(super) reopen_ask: Option<(u64, Account)>,
    /// the Add token dialog
    pub(super) add_dlg: Option<AddDlg>,
    /// the status bar's list of branches is open; it has just closed, and the keyboard goes back to the terminal
    pub(super) branch_menu: bool,
    pub(super) branch_menu_left: bool,
    /// screenshots (CSA_TOKEN_UI): branch = the status bar's list of branches open, chip = the status bar's popup open, menu = the selected tab's menu (right-clicked), submenu = its Token
    /// submenu shown in it, add = the Add token dialog
    pub(super) demo_ui: Option<String>,
    /// where the selected tab's row was last drawn: the menu and submenu screenshots right-click it
    pub(super) demo_row: Option<egui::Pos2>,
}

/// The Add token dialog: the name and the token being typed (the token is cleared when it is submitted).
#[derive(Default)]
pub(super) struct AddDlg {
    pub(super) name: String,
    pub(super) token: String,
}

impl View {
    /// Nothing open yet; the folds as last kept (`ui`), kept in `ui_file` from now on (None: not kept).
    pub(super) fn new(mut ui: UiPrefs, ui_file: Option<PathBuf>, demo: bool) -> View {
        let git = std::mem::take(&mut ui.drafts).into_iter().map(|(r, m)| (r, GitView::with(m))).collect();
        View {
        sel: None,
        search: String::new(),
        focus_search: false,
        new_dlg: None,
        confirm: None,
        quit_ask: false,
        close_ask: None,
        shell_ask: None,
        delete_ask: None,
        cleanup: None,
        undo: None,
        toast: None,
        icon_pick: None,
        icon_catalog: Default::default(),
        log_view: None,
        task_view: None,
        sub_open: HashMap::new(),
        sub_more: HashMap::new(),
        esc_free: true,
        refocus: false,
        shell_focus: None,
        claude_focus: false,
        git,
        beside: HashMap::new(),
        push_ask: None,
        patch_dlg: None,
        git_esc: false,
        demo,
        procs: None,
        proc_view: vec![],
        proc_view_sort: None,
        proc_rect: Rect::NOTHING,
        proc_held: false,
        kill_ask: None,
        reopen_ask: None,
        add_dlg: None,
            branch_menu: false,
            branch_menu_left: false,
        demo_ui: None,
        demo_row: None,
        ui,
        ui_file,
        }
    }
    pub(super) fn toast(&mut self, msg: String, _ctx: &egui::Context) {
        self.toast = Some((msg, term::clock()));
    }

    pub(super) fn toggle_fold(&mut self, k: usize) {
        self.ui.folded[k] = !self.ui.folded[k];
        self.save_ui();
    }

    pub(super) fn toggle_procs(&mut self, sort: Sort) {
        self.procs = if self.procs == Some(sort) { None } else { Some(sort) };
    }

    pub(super) fn save_ui(&mut self) {
        let Some(path) = &self.ui_file else { return };
        self.ui.drafts = self.git.iter().filter_map(|(r, v)| Some((r.clone(), v.draft()?.to_string()))).collect();
        let _ = std::fs::create_dir_all(path.parent().unwrap());
        let _ = std::fs::write(path, serde_json::to_vec(&self.ui).unwrap_or_default());
    }

    /// Stops the log's reader and lets the log go: its tab shows the terminal again.
    pub(super) fn drop_log_view(&mut self) {
        if let Some(v) = self.log_view.take() {
            let _ = v.reader.stop.send(());
        }
    }

    pub(super) fn drop_task_view(&mut self) {
        if let Some(mut v) = self.task_view.take() {
            v.stop();
        }
    }

    /// The log or a task, whichever shows in place of a terminal, goes: the terminal again.
    pub(super) fn drop_panes(&mut self) {
        self.drop_log_view();
        self.drop_task_view();
    }

    /// A dialog of the app's is open (it takes Esc).
    pub(super) fn dialog_open(&self) -> bool {
        self.new_dlg.is_some()
            || self.icon_pick.is_some()
            || self.close_ask.is_some()
            || self.shell_ask.is_some()
            || self.push_ask.is_some()
            || self.patch_dlg.is_some()
            || self.delete_ask.is_some()
            || self.cleanup.is_some()
            || self.kill_ask.is_some()
            || self.reopen_ask.is_some()
            || self.add_dlg.is_some()
            || self.quit_ask
    }

    /// the selected tab's terminal takes the keyboard back (App::draw passes it on before drawing it)
    pub(super) fn refocus_terminal(&mut self) {
        self.refocus = true;
    }

    /// The log is shown in place of tab `i`'s terminal (log_follow keeps it on the selected tab).
    pub(super) fn log_covers(&self, m: &Model, i: usize) -> bool {
        self.log_view.as_ref().is_some_and(|v| m.tabs.get(i).is_some_and(|t| t.id == v.tab))
    }

    /// The log, a task, a diff or the maximized tool window is shown in place of tab `i`'s terminal.
    pub(super) fn covered(&self, m: &Model, i: usize) -> bool {
        if m.tabs.get(i).is_some_and(|t| t.tools.max.is_some() || self.beside.get(&t.id).is_some_and(|b| b.front)) {
            return true;
        }
        self.log_covers(m, i) || self.task_view.as_ref().is_some_and(|v| m.tabs.get(i).is_some_and(|t| t.id == v.tab))
    }

    /// Shows the tab's session log in place of its terminal; already showing it, nothing changes.
    pub(super) fn open_log(&mut self, m: &Model, i: usize, ctx: &egui::Context) {
        let Some(t) = m.tabs.get(i) else { return };
        let tab = t.id;
        let Some(s) = m.info(&t.session) else { return };
        if self.log_view.as_ref().is_some_and(|v| v.sid == s.id) {
            return;
        }
        let (sid, path) = (s.id.clone(), s.path.clone());
        let reader = read_log(path.clone(), ctx.clone());
        let demo_detail = self.demo && std::env::var_os("CSA_LOG_OPEN").is_some();
        self.drop_task_view();
        self.drop_log_view();
        self.log_view = Some(LogView {
            tab, sid, path, log: cs::log::Log::default(), loaded: false, err: None, reader,
            to_end: true, detail: None, detail_top: false,
            md: Md::default(), demo_detail, esc_armed: false,
        });
    }

    /// Shows one of tab `i`'s sub tasks in place of its terminal (the log goes); already showing it, nothing changes.
    pub(super) fn open_task(&mut self, m: &Model, i: usize, tool_use: String) {
        let Some(t) = m.tabs.get(i) else { return };
        let Some(path) = m.info(&t.session).map(|s| s.path.clone()) else { return };
        if self.task_view.as_ref().is_some_and(|v| v.tab == t.id && v.tool_use == tool_use) {
            return;
        }
        let id = t.id;
        self.drop_panes();
        let demo_detail = self.demo && std::env::var_os("CSA_TASK_OPEN").is_some();
        self.task_view = Some(crate::subtasks::TaskView::new(id, path, tool_use, demo_detail));
    }

    /// Keeps the log on its tab: another tab picked (or its own gone) closes it, a /clear there moves it to the tab's
    /// new session.
    pub(super) fn log_follow(&mut self, m: &Model, ctx: &egui::Context) {
        let Some(v) = &self.log_view else { return };
        let Some(i) = self.sel.filter(|&i| m.tabs.get(i).is_some_and(|t| t.id == v.tab)) else {
            return self.drop_log_view();
        };
        if m.tabs[i].session.as_deref() != Some(v.sid.as_str()) && m.info(&m.tabs[i].session).is_some() {
            self.open_log(m, i, ctx);
        }
    }

    /// Keeps the task view on its tab: another tab picked, its own gone, or its session changed (/clear) closes it.
    pub(super) fn task_follow(&mut self, m: &Model) {
        let Some(v) = &self.task_view else { return };
        let here = self.sel.and_then(|i| m.tabs.get(i)).is_some_and(|t| t.id == v.tab && m.info(&t.session).is_some_and(|s| s.path == v.session));
        if !here {
            self.drop_task_view();
        }
    }
}
