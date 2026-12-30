//! Claude Sessions window: left tree (open terminals + recent sessions, Flutter-style connector lines,
//! details inline under the selected tab), the terminal of the selected tab, a slim status bar.
//! No title bar in TRE (other desktops add theirs); drag the window by the tree header.

mod accounts;
mod act;
#[cfg(test)]
mod act_tests;
mod demo;
mod folder_dialog;
mod git_jobs;
mod keys;
mod log;
mod model;
mod outside;
mod quit;
#[cfg(test)]
mod rule_tests;
mod saved;
mod tab;
mod tabs;
mod tick;
mod trash;
mod view;

use crate::shells::HasId;
use eframe::emath::GuiRounding as _;
use crate::app::act::Act;
use crate::app::folder_dialog::{Picked, pick_folder};
use crate::app::keys::{MAC, drop_idle_preedits, hit, k};
#[cfg(target_os = "macos")]
use crate::app::keys::whole_notches;
use crate::app::log::{log_detail, log_frame, log_list};
use crate::app::model::{Model, SessionFilter};
use crate::app::outside::Outside;
#[cfg(target_os = "macos")]
use crate::app::quit::quit_guard;
use crate::app::saved::{Saved, Sort, UiPrefs, state_file, ui_file};
use crate::app::tab::{Kind, Pane, State, Tab, Tool, Tools, short};
use crate::app::view::{AddDlg, DeleteAsk, IconPick, KillAsk, NewDlg, UNDO_SECS, View};
use crate::beside::{self, Beside, What};
use crate::git;
use crate::gitui::{self, DiffView, GitView};
use crate::hooks::Tail;
use crate::term;
use crate::theme::{self, Palette, alpha};
use crate::tokens::{self, Account};
use crate::toolwin::{self, Glyph};
use crate::widgets::{cta, esc_release, plain};
use cs::Info;
use cs::tasks::Status;
use eframe::egui::{self, Align2, Color32, FontId, Key, Modifiers, Rect, Sense, Stroke, pos2, vec2};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const ROW_H: f32 = 56.0;
const ROW_GAP: f32 = 3.0;
const LINE_X: f32 = 18.0; // vertical connector, under the section caret
/// height of the gap between two sidebar sections, its hairline in the middle
const DIVIDER_H: f32 = 13.0;
const ROW_X: f32 = 32.0; // icon column
const ICON: f32 = 34.0;
/// a tab's sub tasks under its row: the line saying what runs (and "N earlier"), and each task's row
const SUB_HEAD_H: f32 = 22.0;
const SUB_ROW_H: f32 = 24.0;
/// earlier sub tasks listed per click on "N earlier"
const MORE: usize = 10;

/// The Add token dialog's token field
const TOKEN_FIELD: &str = "add-token-field";

fn token_field() -> egui::Id {
    egui::Id::unique(TOKEN_FIELD)
}

/// The account in use in a token menu (the key menu's, a tab's): a green border across the menu's width. Called
/// after the menu's last item, so the width is the one those items give it.
fn mark_in_use(ui: &egui::Ui, row: Option<Rect>, col: Color32) {
    if let Some(row) = row {
        let r = Rect::from_x_y_ranges(ui.min_rect().x_range(), row.y_range()).expand2(vec2(4.0, 3.0)).round_to_pixels(ui.pixels_per_point());
        ui.painter().rect_stroke(r, 5.0, Stroke::new(1.0, col), egui::StrokeKind::Inside);
    }
}

struct Shot {
    path: PathBuf,
    frame: u32,
    requested: bool,
}

pub struct App {
    /// what the app knows and runs: tabs, sessions, icons, processes, settings. Changed by `apply` (the Acts a frame
    /// recorded) and `tick`; drawing only reads it
    m: Model,
    /// what is on screen: the selection, dialogs, folds, the search. Drawing keeps it
    v: View,
    shot: Option<Shot>,
}

/// One frame's drawing (App::draw lends it the model and the view): it reads the model, keeps what is on screen in
/// the view, and records what the person did as Acts, applied after the frame. It holds the model shared, so the
/// compiler keeps it from changing tabs, sessions or settings (CLAUDE.md).
struct Draw<'a> {
    m: &'a Model,
    v: &'a mut View,
}

impl Draw<'_> {
    /// Clean up: the recent sessions with their size and age, picked with a quick filter or one by one, moved to the
    /// trash at once (then Undo, as for one); the trash, to restore a session from or to empty.
    fn cleanup_dialog(&mut self, ctx: &egui::Context, acts: &mut Vec<Act>) {
        let Some(mut c) = self.v.cleanup.take() else { return };
        let pal = self.m.pal;
        let now = jiff::Timestamp::now().as_second();
        let age = |s: &Info| s.last_ts.as_deref().and_then(|t| t.parse::<jiff::Timestamp>().ok()).map_or(0, |t| now - t.as_second());
        let open: HashSet<&str> = self.m.tabs.iter().filter_map(|t| t.session.as_deref()).collect();
        let mut list: Vec<Info> = self.m.sessions.iter().filter(|s| !open.contains(s.id.as_str())).cloned().collect();
        if c.by_size {
            list.sort_by_key(|s| std::cmp::Reverse(s.size));
        } else {
            list.sort_by(|a, b| a.last_ts.cmp(&b.last_ts));
        }
        let (mut delete, mut restore, mut empty, mut close) = (false, None, false, false);
        let muted = |t: String| egui::RichText::new(t).size(12.0).color(pal.fg_muted);
        let resp = egui::Modal::new(egui::Id::unique("cleanup")).show(ctx, |ui| {
            ui.set_width(640.0);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Clean up sessions").size(15.0).color(pal.fg_strong));
                ui.add_space(14.0);
                ui.selectable_value(&mut c.trash_tab, false, format!("Sessions · {}", list.len()));
                ui.selectable_value(&mut c.trash_tab, true, format!("Trash · {}", c.trash.len()));
            });
            ui.add_space(6.0);
            if !c.trash_tab {
                ui.horizontal_wrapped(|ui| {
                    ui.label(muted("Select".into()));
                    let day = 86_400;
                    let filters: [SessionFilter; 4] = [
                        ("Unused 30+ days", &|s| age(s) > 30 * day),
                        ("Unused 7+ days", &|s| age(s) > 7 * day),
                        ("0–1 request", &|s| s.prompts <= 1),
                        ("Over 50 MB", &|s| s.size > 50_000_000),
                    ];
                    for (label, f) in filters {
                        if ui.button(label).clicked() {
                            c.picked = list.iter().filter(|s| f(s) && !c.busy.contains_key(&s.id)).map(|s| s.id.clone()).collect();
                        }
                    }
                    if ui.button("None").clicked() {
                        c.picked.clear();
                    }
                    ui.add_space(10.0);
                    ui.label(muted("Sort".into()));
                    ui.selectable_value(&mut c.by_size, false, "Oldest first");
                    ui.selectable_value(&mut c.by_size, true, "Largest first");
                });
                ui.add_space(6.0);
                egui::ScrollArea::vertical().max_height(420.0).auto_shrink([false, true]).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for s in &list {
                        let busy = c.busy.get(&s.id).copied();
                        let on = c.picked.contains(&s.id);
                        let n = s.prompts;
                        let sub = format!("{} · {n} request{} · {}", cs::tilde(s.cwd.as_deref().unwrap_or("")), if n == 1 { "" } else { "s" }, cs::ago(&s.last_ts, now));
                        let right = busy.map_or_else(|| mb(s.size), |why| format!("in use: {why}"));
                        if pick_row(ui, &pal, busy.is_none().then_some(on), &cs::title(s), &sub, &right).clicked() && busy.is_none() {
                            if on {
                                c.picked.remove(&s.id);
                            } else {
                                c.picked.insert(s.id.clone());
                            }
                        }
                    }
                });
                ui.add_space(8.0);
                let picked: Vec<&Info> = list.iter().filter(|s| c.picked.contains(&s.id)).collect();
                ui.horizontal(|ui| {
                    let bytes = picked.iter().map(|s| s.size).sum();
                    ui.label(egui::RichText::new(format!("{} selected · {}", picked.len(), mb(bytes))).color(pal.fg));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let go = cta(ui, &pal, format!("Delete {}", picked.len())).min_size(vec2(84.0, 26.0));
                        delete = ui.add_enabled(!picked.is_empty(), go).on_hover_text(format!("To the trash: Undo, or restore them within {} days", cs::trash::KEEP_DAYS)).clicked();
                        close = ui.add(plain(&pal, "Close").min_size(vec2(72.0, 26.0))).clicked();
                    });
                });
            } else {
                ui.label(muted(format!("Deleted sessions stay here {} days, then go for good.", cs::trash::KEEP_DAYS)));
                ui.add_space(6.0);
                egui::ScrollArea::vertical().max_height(420.0).auto_shrink([false, true]).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    if c.trash.is_empty() {
                        ui.add_space(20.0);
                        ui.label(egui::RichText::new("The trash is empty.").color(pal.fg_dim));
                        ui.add_space(20.0);
                    }
                    for e in &c.trash {
                        let sub = format!("{} · deleted {} ago · {}", cs::tilde(&e.cwd), cs::ago_secs(now - e.deleted as i64), mb(e.size));
                        let r = pick_row(ui, &pal, None, &e.title, &sub, "");
                        let b = Rect::from_min_size(pos2(r.rect.right() - 84.0, r.rect.center().y - 13.0), vec2(76.0, 26.0));
                        if ui.put(b, plain(&pal, "Restore")).clicked() {
                            restore = Some(e.clone());
                        }
                    }
                });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let bytes: u64 = c.trash.iter().map(|e| e.size).sum();
                    if c.empty_ask {
                        ui.label(egui::RichText::new(format!("Delete {} sessions ({}) for good?", c.trash.len(), mb(bytes))).color(pal.fg_strong));
                    } else {
                        ui.label(egui::RichText::new(format!("{} sessions · {}", c.trash.len(), mb(bytes))).color(pal.fg));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let go = |ui: &egui::Ui, t: &str| cta(ui, &pal, t).min_size(vec2(84.0, 26.0));
                        if c.empty_ask {
                            empty = ui.add(go(ui, "Empty trash")).clicked();
                            if ui.add(plain(&pal, "Cancel").min_size(vec2(72.0, 26.0))).clicked() {
                                c.empty_ask = false;
                            }
                        } else {
                            if ui.add_enabled(!c.trash.is_empty(), go(ui, "Empty trash…")).clicked() {
                                c.empty_ask = true;
                            }
                            close = ui.add(plain(&pal, "Close").min_size(vec2(72.0, 26.0))).clicked();
                        }
                    });
                });
            }
        });
        close |= resp.should_close();
        if delete {
            acts.push(Act::Trash(list.iter().filter(|s| c.picked.contains(&s.id)).map(|s| s.id.clone()).collect()));
            // the dialog goes, so the Undo under it shows
            close = true;
        }
        if let Some(e) = restore {
            acts.push(Act::Restore(vec![e]));
        }
        if empty {
            acts.push(Act::EmptyTrash(c.trash.clone()));
            c.empty_ask = false;
        }
        if close {
            self.v.refocus_terminal();
        } else {
            self.v.cleanup = Some(c);
        }
    }

    /// "Quit?" and "Close this terminal?" while Claude is working: Enter confirms, Esc or Cancel keeps it running.
    /// What a confirmation decides goes into `acts`.
    fn confirm_dialogs(&mut self, ctx: &egui::Context, acts: &mut Vec<Act>) {
        let pal = self.m.pal;
        if self.v.quit_ask {
            let mut busy: Vec<String> = self.m.tabs.iter().filter_map(|t| Some(format!("•  “{}”: {}", self.m.tab_title(t), t.would_end()?))).collect();
            busy.extend(self.m.git_writes().map(|w| format!("•  Git: {w}")));
            let (body, hint) = match busy.len() {
                0 => ("Claude has finished in every tab.".to_string(), "Nothing will be interrupted."),
                _ => (
                    format!("Still going on:\n{}", busy.join("\n")),
                    "Quitting stops all of it: background jobs end with their tab. The sessions can be resumed later.",
                ),
            };
            match confirm(ctx, &pal, "quit", "Quit Claude Sessions?", &body, hint, "Quit", Enter::Confirms) {
                Some(true) => {
                    self.v.quit_ask = false;
                    acts.push(Act::QuitNow);
                }
                Some(false) => {
                    self.v.quit_ask = false;
                    self.v.refocus_terminal();
                }
                None => {}
            }
        } else if let Some(id) = self.v.close_ask {
            let Some(i) = self.m.tabs.iter().position(|t| t.id == id) else {
                self.v.close_ask = None;
                return;
            };
            let t = &self.m.tabs[i];
            let body = format!("“{}”: {}.", self.m.tab_title(t), t.would_end().unwrap_or_else(|| "nothing running".into()));
            let shells = t.shells.panes().iter().any(|p| p.job.is_some());
            let hint = if t.bg.is_empty() && !shells {
                "Closing stops Claude mid-turn; the session can be resumed later."
            } else if t.at_stake().is_none() {
                "Closing ends its shells and what runs in them. The session can be resumed later."
            } else {
                "Closing stops it all: background jobs end with the tab. The session can be resumed later."
            };
            match confirm(ctx, &pal, "close", "Close this terminal?", &body, hint, "Close", Enter::Confirms) {
                Some(true) => {
                    self.v.close_ask = None;
                    acts.push(Act::CloseNow(id));
                    self.v.refocus_terminal();
                }
                Some(false) => {
                    self.v.close_ask = None;
                    self.v.refocus_terminal();
                }
                None => {}
            }
        } else if let Some(ids) = self.v.shell_ask.take() {
            let panes: Vec<&Pane> = ids.iter().filter_map(|&id| Some(self.m.shell(id)?.1)).collect();
            if panes.is_empty() {
                return; // ended meanwhile
            }
            let body: Vec<String> = panes.iter().filter_map(|p| Some(format!("“{}” is running in {}.", p.job.as_deref()?, cs::tilde(&p.cwd)))).collect();
            let body = if body.is_empty() { "What ran in it has finished.".into() } else { body.join("\n") };
            let title = if panes.len() > 1 { format!("Close these {} shells?", panes.len()) } else { "Close this shell?".into() };
            match confirm(ctx, &pal, "shell", &title, &body, "Closing ends what runs in it too.", "Close", Enter::Confirms) {
                Some(yes) => {
                    if yes {
                        acts.push(Act::ShellCloseNow(ids));
                    }
                    self.v.refocus_terminal();
                }
                None => self.v.shell_ask = Some(ids),
            }
        } else if let Some((root, p)) = self.v.push_ask.take() {
            const SHOWN: usize = 12;
            let n = p.commits.len();
            let title = match n {
                0 => format!("Push “{}” to {}?", p.branch, p.remote),
                _ => format!("Push {n}{} commit{} to {}/{}?", if n == git::PUSHED { "+" } else { "" }, if n == 1 { "" } else { "s" }, p.remote, p.to),
            };
            let mut body: Vec<String> = p.commits.iter().take(SHOWN).map(|c| format!("•  {}", short(c))).collect();
            if n > SHOWN {
                body.push(format!("…and {} more", n - SHOWN));
            }
            if n == 0 {
                body.push("Its commits are all there already.".into());
            }
            let hint = match (&p.follows, p.new) {
                (Some(f), _) => format!("“{}” follows {f}; it isn't pushed there but to a branch of its own, {}/{}, which it follows from now on.", p.branch, p.remote, p.to),
                (None, true) => format!("“{}” follows {}/{} from now on.", p.branch, p.remote, p.to),
                (None, false) => format!("From {}.", cs::tilde(&root)),
            };
            match confirm(ctx, &pal, "push", &title, &body.join("\n"), &hint, "Push", Enter::Nothing) {
                Some(yes) => {
                    if yes {
                        acts.push(Act::PushNow(root, p));
                    }
                    self.v.refocus_terminal();
                }
                None => self.v.push_ask = Some((root, p)),
            }
        } else if let Some(DeleteAsk { id, tab }) = self.v.delete_ask.take() {
            let tab_i = tab.and_then(|t| self.m.tabs.iter().position(|x| x.id == t));
            // gone meanwhile (deleted, or its tab closed)
            let Some(s) = self.m.sessions.iter().find(|s| s.id == id).cloned().filter(|_| tab.is_none() || tab_i.is_some()) else { return };
            let title = cs::title(&s);
            let now = jiff::Timestamp::now().as_second();
            let n = s.prompts;
            let body = format!(
                "“{title}”\n{} · {n} request{} · {} · {}",
                cs::tilde(s.cwd.as_deref().unwrap_or("")),
                if n == 1 { "" } else { "s" },
                mb(s.size),
                cs::ago(&s.last_ts, now)
            );
            let hint = format!(
                "{}It goes to the trash: Undo right after, or restore it from Clean up… → Trash for {} days.",
                if tab.is_some() { "The terminal closes first, which stops Claude. " } else { "" },
                cs::trash::KEEP_DAYS
            );
            let (q, action) = if tab.is_some() { ("Close and delete this session?", "Close and delete") } else { ("Delete this session?", "Delete") };
            match confirm(ctx, &pal, "delete", q, &body, &hint, action, Enter::Cancels) {
                Some(true) => {
                    acts.push(Act::DeleteNow(id, tab));
                    self.v.refocus_terminal();
                }
                Some(false) => self.v.refocus_terminal(),
                None => self.v.delete_ask = Some(DeleteAsk { id, tab }),
            }
        } else if let Some(k) = self.v.kill_ask.take() {
            let name = &k.p.name;
            let title = if k.force { format!("Force kill “{name}”?") } else { format!("Kill “{name}”?") };
            let mut body = format!("pid {}", k.p.pid);
            if !k.p.args.is_empty() {
                let args: String = k.p.args.chars().take(160).collect();
                body += &format!(" · {args}{}", if args.len() < k.p.args.len() { "…" } else { "" });
            }
            if let Some(w) = self.m.whose(&k.p).filter(|w| !w.note.is_empty()) {
                body += &format!("\n{}", w.note);
            }
            let hint = if k.force {
                "It didn't quit when asked. Force kill (SIGKILL) ends it at once: it can't save or clean up."
            } else {
                "Asks it to quit (SIGTERM). If it's still running 3 s later, you can force kill it."
            };
            match confirm(ctx, &pal, "kill", &title, &body, hint, if k.force { "Force kill" } else { "Kill" }, Enter::Confirms) {
                Some(true) => {
                    acts.push(Act::Kill(k.p.clone(), k.force));
                    self.v.refocus_terminal();
                }
                Some(false) => self.v.refocus_terminal(),
                None => self.v.kill_ask = Some(k),
            }
        } else if let Some((id, account)) = self.v.reopen_ask.take() {
            let Some(t) = self.m.tabs.iter().find(|t| t.id == id) else { return };
            let to = tokens::label_of(&account, &self.m.tokens);
            let body = format!("“{}”: {}.", self.m.tab_title(t), t.at_stake().unwrap_or_else(|| "nothing running".into()));
            let hint = format!("Reopening on {to} ends Claude here, background jobs included, and resumes the session. The terminal keeps its place.");
            match confirm(ctx, &pal, "reopen", &format!("Reopen this terminal on {to}?"), &body, &hint, "Reopen", Enter::Confirms) {
                Some(true) => {
                    acts.push(Act::ReopenNow(id, account));
                    self.v.refocus_terminal();
                }
                Some(false) => self.v.refocus_terminal(),
                None => self.v.reopen_ask = Some((id, account)),
            }
        }
    }

    /// The Create Patch dialog: where the file goes, or the clipboard. It stays until the patch is made.
    fn patch_dialog(&mut self, ctx: &egui::Context, acts: &mut Vec<Act>) {
        let Some(mut d) = self.v.patch_dlg.take() else { return };
        let (pal, busy) = (self.m.pal, self.m.git_busy.is_some());
        let (mut make, mut cancel) = (None, false);
        let ready = !busy && !d.path.trim().is_empty();
        let resp = egui::Modal::new(egui::Id::unique("patch")).show(ctx, |ui| {
            ui.set_width(520.0);
            ui.label(egui::RichText::new(format!("Create patch file of {}", gitui::what(&d.of))).size(15.0).color(pal.fg_strong));
            ui.add_space(4.0);
            let about = match &d.of {
                git::PatchOf::Commits(_) => "With authors and messages: `git am` makes the same commits elsewhere, `git apply` or an IDE takes the changes alone.",
                git::PatchOf::Local(_) => "The ticked files as they are on disk, against the last commit; for `git apply` or an IDE.",
            };
            ui.label(egui::RichText::new(about).size(12.0).color(pal.fg_muted));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let wide = ui.available_width() - 96.0;
                let t = ui.add(egui::TextEdit::singleline(&mut d.path).id(egui::Id::unique("patch path")).hint_text("File").desired_width(wide));
                if t.changed() {
                    d.why.clear();
                }
                // Enter in the field makes it
                if t.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) && ready {
                    make = Some(Some(d.path.clone()));
                } else if !t.has_focus() && ui.memory(|m| m.focused().is_none()) {
                    t.request_focus();
                }
                if ui.add_enabled(d.browse.is_none(), plain(&pal, "Browse…").min_size(vec2(80.0, 26.0))).on_hover_text("Another folder").clicked() {
                    let at = PathBuf::from(cs::folders::expand(&d.path, &cs::home()));
                    let start = at.parent().filter(|p| p.is_dir()).map(Path::to_path_buf).unwrap_or_else(|| cs::home().to_path_buf());
                    d.browse = Some(pick_folder("Folder for the patch file", start.to_string_lossy().into_owned(), ctx.clone()));
                }
            });
            if !d.why.is_empty() {
                ui.label(egui::RichText::new(&d.why).size(12.0).color(pal.danger));
            }
            ui.add_space(10.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let go = cta(ui, &pal, "Create").min_size(vec2(72.0, 26.0));
                if ui.add_enabled(ready, go).clicked() {
                    make = Some(Some(d.path.clone()));
                }
                if ui.add_enabled(!busy, plain(&pal, "Copy to clipboard").min_size(vec2(72.0, 26.0))).clicked() {
                    make = Some(None);
                }
                cancel = ui.add(plain(&pal, "Cancel").min_size(vec2(72.0, 26.0))).clicked();
                if busy {
                    ui.add(egui::Spinner::new().size(13.0).color(pal.accent));
                }
            });
        });
        if let Some(rx) = &d.browse {
            match rx.try_recv() {
                Ok(Picked::Folder(p)) => {
                    let name = Path::new(&d.path).file_name().map_or("changes.patch".into(), |n| n.to_string_lossy().into_owned());
                    d.path = cs::tilde(&Path::new(&p).join(name).to_string_lossy());
                    d.why.clear();
                    d.browse = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Ok(Picked::Unavailable) => {
                    d.browse = None;
                    d.why = "No folder picker here: write the path".into();
                }
                _ => d.browse = None,
            }
        }
        if let Some(to) = make {
            acts.push(Act::PatchMake(d.root.clone(), d.of.clone(), to));
        } else if cancel || resp.should_close() {
            self.v.refocus_terminal();
            return;
        }
        self.v.patch_dlg = Some(d);
    }

    /// The Add token dialog: a name and the token (masked). Add hands both to `add_token` (an Act); the dialog
    /// clears its own copy, and the text field's state (egui keeps typed text and its undo history under the widget's id)
    /// is removed when the dialog closes.
    fn add_dialog(&mut self, ctx: &egui::Context, acts: &mut Vec<Act>) {
        let Some(mut d) = self.v.add_dlg.take() else { return };
        let pal = self.m.pal;
        let name = d.name.trim().to_string();
        let name_ok = tokens::valid_name(&name);
        let replaces = self.m.tokens.get(&name).is_some();
        let ready = name_ok && !d.token.trim().is_empty();
        let (mut add, mut cancel) = (false, false);
        let resp = egui::Modal::new(egui::Id::unique("add-token")).show(ctx, |ui| {
            ui.set_width(420.0);
            ui.label(egui::RichText::new("Add token").size(15.0).color(pal.fg_strong));
            ui.add_space(4.0);
            ui.label(egui::RichText::new("From `claude setup-token`. Tried with one claude call, then saved where claude-switch keeps its tokens.").size(12.0).color(pal.fg_muted));
            ui.add_space(8.0);
            let n = ui.add(egui::TextEdit::singleline(&mut d.name).hint_text("Name (work, personal…)").desired_width(f32::INFINITY));
            if d.name.is_empty() && d.token.is_empty() && ui.memory(|m| m.focused().is_none()) {
                n.request_focus();
            }
            let hint = if name.is_empty() {
                String::new()
            } else if !name_ok {
                "Letters, digits, . _ - ; up to 32, starting with a letter or digit".to_string()
            } else if replaces {
                format!("“{name}” exists: its token is replaced")
            } else {
                String::new()
            };
            ui.label(egui::RichText::new(hint).size(12.0).color(if name_ok { pal.wait } else { pal.danger }));
            let t = ui.add(egui::TextEdit::singleline(&mut d.token).id(token_field()).password(true).hint_text("Token (sk-ant-oat…)").desired_width(f32::INFINITY));
            if t.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) && ready {
                add = true;
            }
            ui.add_space(10.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let go = cta(ui, &pal, "Add").min_size(vec2(72.0, 26.0));
                add |= ui.add_enabled(ready, go).clicked();
                cancel = ui.add(plain(&pal, "Cancel").min_size(vec2(72.0, 26.0))).clicked();
            });
        });
        if add {
            acts.push(Act::AddToken(name, std::mem::take(&mut d.token)));
        } else if !cancel && !resp.should_close() {
            self.v.add_dlg = Some(d);
            return;
        }
        // closed: nothing typed stays, nor in the field's own state
        d.token.clear();
        ctx.data_mut(|data| data.remove::<egui::text_edit::TextEditState>(token_field()));
        self.v.refocus_terminal();
    }

    /// The "Token" submenu of an open tab's menu: the whole machine's, the /login account and each saved token, the
    /// tab's checked; picking another reopens the tab on it. A Machine tab started before the machine changed
    /// gets "Reopen with …".
    fn token_menu(&self, ui: &mut egui::Ui, i: usize, acts: &mut Vec<Act>) {
        let t = &self.m.tabs[i];
        if t.session.is_none() {
            ui.add_enabled(false, egui::Button::new("Token")).on_disabled_hover_text("No session yet: the tab can be reopened on another token once Claude has started it");
            return;
        }
        let machine = self.m.tokens.label();
        let stale = t.stale(&self.m.tokens.machine_key());
        let items = |ui: &mut egui::Ui, acts: &mut Vec<Act>| {
            let mut rows = vec![(Account::Machine, format!("Whole machine ({machine})")), (Account::Login, self.m.tokens.login_entry())];
            rows.extend(self.m.tokens.list.iter().map(|k| (Account::Token(k.name.clone()), format!("{} …{}", k.name, k.last6))));
            let mut in_use = None;
            for (a, text) in rows {
                let on = t.account == a;
                let r = ui.radio(on, text);
                if on {
                    in_use = Some(r.rect);
                }
                if r.clicked() && !on {
                    acts.push(Act::Reopen(i, a));
                }
            }
            if stale {
                ui.separator();
                if ui.button(egui::RichText::new(format!("Reopen with {machine}")).color(self.m.pal.wait)).clicked() {
                    acts.push(Act::Reopen(i, Account::Machine));
                }
            }
            mark_in_use(ui, in_use, self.m.pal.accent);
        };
        if self.v.demo_ui.as_deref() == Some("submenu") {
            // a screenshot can't hover: the submenu's items in the menu itself
            ui.label(egui::RichText::new(format!("Token · {}", self.tab_token(t))).size(11.5).color(self.m.pal.header));
            items(ui, acts);
        } else {
            ui.menu_button(format!("Token · {}", self.tab_token(t)), |ui| items(ui, acts));
        }
    }

    /// What a tab runs on, for its menu and details: "login", "name …last6", "name (machine)".
    fn tab_token(&self, t: &Tab) -> String {
        let named = |n: &str| self.m.tokens.get(n).map_or_else(|| n.to_string(), |k| format!("{n} …{}", k.last6));
        match &t.account {
            Account::Login => tokens::label_of(&Account::Login, &self.m.tokens),
            Account::Token(n) => named(n),
            Account::Machine => format!("{} (machine)", t.started_with.clone().unwrap_or_else(|| self.m.tokens.label())),
        }
    }

    fn connectors(&self, ui: &egui::Ui, top: f32, mids: &[(f32, Color32)]) {
        let Some(&(last, _)) = mids.last() else { return };
        let x = ui.max_rect().left() + LINE_X;
        let p = ui.painter();
        p.line_segment([pos2(x, top), pos2(x, last)], Stroke::new(1.5, self.m.pal.guide));
        // the branch leading to the selected tab, in the accent
        if let Some(&(y, _)) = mids.iter().find(|(_, c)| *c == self.m.pal.accent) {
            p.line_segment([pos2(x, top), pos2(x, y)], Stroke::new(2.0, self.m.pal.accent));
        }
        for (y, col) in mids {
            let w = if *col == self.m.pal.guide { 1.5 } else { 2.0 };
            p.line_segment([pos2(x, *y), pos2(ui.max_rect().left() + ROW_X - 3.0, *y)], Stroke::new(w, *col));
            if *col != self.m.pal.guide {
                p.circle_filled(pos2(x, *y), 2.5, *col);
            }
        }
    }

    /// The selected tab's details, under its row in the same card (`bg` = the row's box; the caller paints the
    /// card from its top to the returned bottom): a hairline, then model, context bar and buttons.
    fn details(&self, ui: &mut egui::Ui, i: usize, bg: Rect, acts: &mut Vec<Act>) -> f32 {
        let pal = self.m.pal;
        let t = &self.m.tabs[i];
        let (pid, cwd) = (t.term.pid, t.cwd.as_str());
        let info = self.m.info(&t.session);
        let left = bg.left() + 1.0;
        let width = bg.width() - 2.0;
        let frame = egui::Frame::new().inner_margin(egui::Margin { left: 9, right: 9, top: 0, bottom: 10 });
        // a hairline across the card between the row and its details, which start about as far below it as the
        // row's text ends above it
        ui.painter().hline(bg.left() + 10.0..=bg.right() - 10.0, bg.bottom(), Stroke::new(1.0, alpha(pal.accent, 0.3)));
        let place = egui::UiBuilder::new()
            .max_rect(Rect::from_min_size(pos2(left, bg.bottom() + 8.0), vec2(width, f32::INFINITY)))
            .layout(egui::Layout::top_down(egui::Align::Min));
        let panel = ui
            .scope_builder(place, |ui| {
                    frame.show(ui, |ui| {
                        ui.set_width(width - 20.0);
                        ui.spacing_mut().item_spacing.y = 8.0;
                        let small = |t: String, c: Color32| egui::Label::new(egui::RichText::new(t).size(11.5).color(c)).truncate();
                        if let Some(s) = info {
                            let model = model_name(s.model.as_deref().unwrap_or("?"));
                            ui.add(small(format!("{model} · {} request{} · {:.1} MB", s.prompts, if s.prompts == 1 { "" } else { "s" }, s.size as f64 / 1e6), pal.fg_muted));
                            // context bar; id, pid and the hint live in its tooltip
                            let (bar, bar_resp) = ui.allocate_exact_size(vec2(ui.available_width(), 16.0), Sense::hover());
                            let window = if s.window == 0 { cs::FULL_CONTEXT } else { s.window };
                            let col = pal.ctx_color(s.ctx, window);
                            let track = Rect::from_min_size(pos2(bar.left(), bar.center().y - 3.0), vec2(bar.width() - 74.0, 6.0));
                            ui.painter().rect_filled(track, 3.0, pal.border);
                            let frac = (s.ctx as f32 / window as f32).clamp(0.0, 1.0);
                            ui.painter().rect_filled(Rect::from_min_size(track.min, vec2(track.width() * frac, 6.0)), 3.0, col);
                            ui.painter().text(pos2(bar.right(), bar.center().y), Align2::RIGHT_CENTER, format!("{}k / {}", (s.ctx + 500) / 1000, cs::tokens_short(window)), FontId::proportional(12.0), col);
                            let now = jiff::Timestamp::now().as_second();
                            let mut tip = format!(
                                "Last turn's context: {}k tokens\nAuto-compact window: {} (Claude Code settings)\nSession {} · pid {pid}\nStarted {} · active {} ago",
                                (s.ctx + 500) / 1000,
                                cs::tokens_short(window),
                                s.id,
                                cs::local(&s.first_ts),
                                cs::ago(&s.last_ts, now)
                            );
                            if cs::ctx_level(s.ctx, window) == 2 {
                                tip.push_str("\nEvery turn resends the whole context: /compact or a new session costs less");
                            }
                            bar_resp.on_hover_text(tip);
                        } else {
                            ui.add(small(format!("new session · {}", cs::tilde(cwd)), pal.fg_muted));
                        }
                        let t = &self.m.tabs[i];
                        if !t.bg.is_empty() {
                            let what: Vec<&str> = t.bg.iter().map(|b| b.what.as_str()).collect();
                            ui.add(small(format!("Background: {}", what.join(" · ")), pal.bg_work));
                        } else if t.crons > 0 {
                            ui.add(small(format!("{} scheduled wakeup{}", t.crons, if t.crons == 1 { "" } else { "s" }), pal.bg_work));
                        }
                        let machine = self.m.tokens.label();
                        let machine_key = self.m.tokens.machine_key();
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.add(small(format!("Token · {}", self.tab_token(t)), pal.fg_muted));
                            if t.stale(&machine_key) {
                                ui.label(egui::RichText::new("old token").size(11.5).color(pal.wait))
                                    .on_hover_text(format!("The whole machine is on {machine} now; this tab started on {}. Right-click → Token → Reopen with {machine}.", t.started_with.as_deref().unwrap_or("?")));
                            }
                        });
                        ui.add_space(2.0);
                        // wraps instead of clipping when the tree is narrow
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = vec2(5.0, 5.0);
                            ui.spacing_mut().button_padding = vec2(6.0, 3.0);
                            let b = |t: &str| egui::Button::new(egui::RichText::new(t).size(11.5)).min_size(vec2(0.0, 24.0));
                            if ui.add(b("/compact")).on_hover_text("Send /compact to Claude in this tab").clicked() {
                                acts.push(Act::Compact(i));
                            }
                            let log_tip = "This session's requests and Claude's replies, in place of the terminal, following the session (read from its file: no tokens)";
                            let log = ui.add_enabled(info.is_some(), b("Log")).on_hover_text(log_tip).on_disabled_hover_text("No session file yet: Claude writes it with the first prompt");
                            if log.clicked() {
                                acts.push(Act::Log(i));
                            }
                            if ui.add(b("New session")).on_hover_text("New Claude session in the same folder").clicked() {
                                acts.push(Act::Open(cwd.to_string(), None));
                            }
                            if ui.add(b("Folder")).on_hover_text(if MAC { "Show in Finder" } else { "Open folder in file manager" }).clicked() {
                                acts.push(Act::OpenDir(cwd.to_string()));
                            }
                            if ui.add(b("Close").fill(alpha(pal.danger, 0.12))).on_hover_text(k("Close terminal (Ctrl+Shift+W)")).clicked() {
                                acts.push(Act::Close(i));
                            }
                            let del = ui
                                .add_enabled(info.is_some(), b("Delete").fill(alpha(pal.danger, 0.12)))
                                .on_hover_text("Close this terminal and delete its session (to the trash: Undo, or restore it within a week)")
                                .on_disabled_hover_text("No session file yet: nothing to delete");
                            if del.clicked() {
                                acts.push(Act::CloseDelete(i));
                            }
                        });
                    })
                    .response
                    .rect
            })
            .inner;
        ui.add_space(6.0);
        panel.bottom()
    }

    /// The hairline between two sections (MACHINE, OPEN, RECENT), across the tree's full width, with the same
    /// room above and below it: the sections stay evenly apart, folded or not.
    fn divider(&self, ui: &mut egui::Ui) {
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), DIVIDER_H), Sense::hover());
        let ppp = ui.pixels_per_point();
        // on a pixel row's center, so the 1 px line stays sharp
        let y = ((r.center().y * ppp).floor() + 0.5) / ppp;
        ui.painter().hline(r.x_range(), y, Stroke::new(1.0 / ppp, self.m.pal.border_input));
    }

    fn icon_picker(&mut self, ctx: &egui::Context, acts: &mut Vec<Act>) {
        let Some(mut pick) = self.v.icon_pick.take() else { return };
        let pal = self.m.pal;
        let mut done = false;
        let mut chosen: Option<Option<String>> = None;
        let q = cs::fold(pick.query.trim());
        // what the session's clues point to, strongest first (the first is Automatic), its own pin left out
        let mut cands = self.m.icons.candidates("\u{0}none", &pick.cwd, &pick.title);
        let auto = cands.first().cloned();
        let pinned = self.m.icons.pinned(&pick.key).map(String::from);
        if let Some(p) = &pinned {
            cands.retain(|c| c.icon != *p);
            cands.insert(0, crate::icons::Candidate { icon: p.clone(), why: "pinned to this session".into(), strength: 100 });
        }
        // Suggested: the clues' icons, then the rules' ones (nothing typed), else a name search over every icon
        let (for_session, more): (Vec<(String, String)>, Vec<String>) = if q.is_empty() {
            let mut v = self.m.icons.rules.names();
            for extra in ["utilities-terminal", "konsole", "kate", "brave-browser", "slack", "figma", "android-sdk", "google-play", "telegram", "security-high", "preferences-system", "applications-games"] {
                if !v.iter().any(|n| n == extra) {
                    v.push(extra.into());
                }
            }
            v.retain(|n| !cands.iter().any(|c| c.icon == *n));
            (cands.iter().map(|c| (c.icon.clone(), c.why.clone())).collect(), v)
        } else {
            (vec![], self.m.icons.all_names().iter().filter(|n| cs::fold(n).contains(&q)).take(160).cloned().collect())
        };
        let uri_of = |n: &str| self.m.icons.uri(n);
        let for_session: Vec<(String, String, String)> = for_session.into_iter().filter_map(|(n, why)| uri_of(&n).map(|u| (n, why, u))).collect();
        let more: Vec<(String, String)> = more.into_iter().filter_map(|n| uri_of(&n).map(|u| (n, u))).collect();
        let catalog = if pick.all_tab { self.v.icon_catalog.get(self.m.icons.themes(), ctx) } else { None };
        let resp = egui::Modal::new(egui::Id::unique("icon-picker")).show(ctx, |ui| {
            ui.set_width(640.0);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Change icon").size(15.0).color(pal.fg_strong));
                ui.add_space(14.0);
                ui.selectable_value(&mut pick.all_tab, false, "Suggested");
                ui.selectable_value(&mut pick.all_tab, true, "All icons");
            });
            ui.label(egui::RichText::new(&pick.title).size(12.0).color(pal.fg_muted));
            ui.add_space(6.0);
            let hint = if pick.all_tab { "Filter every icon by name: phone, git, music, android…" } else { "Search Papirus icons by name: phone, git, music, android…" };
            let te = ui.add(egui::TextEdit::singleline(&mut pick.query).hint_text(hint).desired_width(f32::INFINITY));
            if ui.input(|i| i.key_pressed(Key::Escape)) {
                done = true;
            }
            // only when it hasn't the focus: request_focus every frame interrupts the IME
            if !te.has_focus() {
                te.request_focus();
            }
            ui.add_space(4.0);
            let icon_button = |ui: &mut egui::Ui, name: &str, uri: &str, tip: &str| {
                let img = egui::Image::new(uri.to_string()).fit_to_exact_size(vec2(36.0, 36.0));
                let selected = pinned.as_deref() == Some(name);
                ui.add(egui::Button::image(img).min_size(vec2(48.0, 48.0)).selected(selected)).on_hover_text(tip).clicked()
            };
            if pick.all_tab {
                match &catalog {
                    Some(all) => {
                        let tab = pick.all.get_or_insert_with(|| crate::icon_grid::AllTab::new(ui.ctx()));
                        let mark = pinned.clone().or_else(|| auto.as_ref().map(|c| c.icon.clone()));
                        if let Some(n) = tab.ui(ui, &pal, all, &q, mark.as_deref()) {
                            chosen = Some(Some(n));
                        }
                    }
                    None => {
                        ui.add_space(30.0);
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(egui::RichText::new("Reading the installed icons…").color(pal.fg_dim));
                        });
                        ui.add_space(30.0);
                    }
                }
            } else {
                egui::ScrollArea::vertical().max_height(380.0).show(ui, |ui| {
                    let heading = |ui: &mut egui::Ui, t: &str| {
                        ui.label(egui::RichText::new(t).size(11.5).color(pal.fg_dim));
                    };
                    if !for_session.is_empty() {
                        heading(ui, "For this session (hover for why)");
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                            for (name, why, uri) in &for_session {
                                if icon_button(ui, name, uri, &format!("{name}\n{why}")) {
                                    chosen = Some(Some(name.clone()));
                                }
                            }
                        });
                        ui.add_space(6.0);
                        heading(ui, "From the rules");
                    }
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                        for (name, uri) in &more {
                            if icon_button(ui, name, uri, name) {
                                chosen = Some(Some(name.clone()));
                            }
                        }
                    });
                    if more.is_empty() && for_session.is_empty() {
                        ui.label(egui::RichText::new("No matching icons").color(pal.fg_dim));
                    }
                    if !q.is_empty() && more.len() >= 160 {
                        ui.label(egui::RichText::new("The first 160: All icons has every match").size(11.5).color(pal.fg_dim));
                    }
                });
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let label = match &auto {
                    Some(c) => format!("Automatic ({})", c.icon),
                    None => "Automatic".into(),
                };
                let tip = auto.as_ref().map_or_else(String::new, |c| format!("{}\nDrop the custom icon, back to the icons.toml rules", c.why));
                if ui.add_enabled(pinned.is_some(), plain(&pal, label)).on_hover_text(tip).on_disabled_hover_text(auto.as_ref().map_or("", |c| c.why.as_str())).clicked() {
                    chosen = Some(None);
                }
                if ui.add(plain(&pal, "Edit icons.toml rules")).clicked() {
                    acts.push(Act::EditIconRules);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(plain(&pal, "Close")).clicked() {
                        done = true;
                    }
                    if let (true, Some(tab)) = (pick.all_tab, &pick.all) {
                        ui.label(egui::RichText::new(format!("{} drawn", tab.loaded())).size(11.0).color(pal.fg_dim)).on_hover_text("Pictures in memory: only the icons scrolled past are drawn");
                    }
                });
            });
        });
        if resp.should_close() {
            done = true;
        }
        if let Some(c) = chosen {
            acts.push(Act::Pin(pick.key.clone(), pick.cwd.clone(), c));
            done = true;
        }
        if !done {
            self.v.icon_pick = Some(pick);
        }
    }

    /// MACHINE: the computer's CPU, memory, swap and GPU load and temperatures; folded, a one-line summary
    fn machine(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
        let pal = self.m.pal;
        let st = self.m.mon.latest();
        let folded = self.v.ui.machine_folded;
        let badge = st.as_ref().filter(|_| folded).map(|s| {
            let mem = share(s.mem_used, s.mem_total);
            let worst = s.cpu.max(mem).max(s.gpu.unwrap_or(0.0));
            // in color only near a limit: the yellow of "waiting" stays the tabs'
            (format!("CPU {:.0}% · RAM {:.0}%", s.cpu, mem), if worst < 85.0 { pal.fg_muted } else { pal.danger })
        });
        let (_, click, _) = self.section(ui, "MACHINE", badge, folded, None);
        if click {
            self.v.ui.machine_folded = !folded;
            self.v.save_ui();
        }
        if folded {
            return;
        }
        let Some(s) = st else {
            // the meters' height already, so OPEN doesn't move when they come
            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 4.0 * 21.0), Sense::hover());
            ui.painter().text(pos2(r.left() + LINE_X + 12.0, r.top() + 10.5), Align2::LEFT_CENTER, "Reading…", FontId::proportional(11.5), pal.fg_dim);
            ui.add_space(8.0);
            return;
        };
        let temp = |t: Option<f32>| t.map(|t| (format!("{t:.0}°C"), temp_color(&pal, t)));
        let temp_line = |t: Option<f32>| t.map(|t| format!("\nTemperature {t:.0}°C")).unwrap_or_default();
        let gb = crate::sysmon::gb;
        let list = |on: bool, what: &str| if on { "\nClick to hide the process list".to_string() } else { format!("\nClick for the processes using the most {what}") };
        let cpu_tip = format!("{}\n{} cores · load {:.0}%{}{}", s.cpu_name, s.cores, s.cpu, temp_line(s.cpu_temp), list(self.v.procs == Some(Sort::Cpu), "CPU"));
        if self.meter(ui, "CPU", Some(s.cpu), temp(s.cpu_temp), &cpu_tip, Some(self.v.procs == Some(Sort::Cpu))).clicked() {
            self.v.toggle_procs(Sort::Cpu);
        }
        let mem = share(s.mem_used, s.mem_total);
        let used = (crate::sysmon::used_of(s.mem_used, s.mem_total), pal.fg_muted);
        let mem_tip = format!("Memory: {} GB of {} GB in use ({mem:.0}%){}", gb(s.mem_used), gb(s.mem_total), list(self.v.procs == Some(Sort::Mem), "memory"));
        if self.meter(ui, "RAM", Some(mem), Some(used), &mem_tip, Some(self.v.procs == Some(Sort::Mem))).clicked() {
            self.v.toggle_procs(Sort::Mem);
        }
        if s.swap_total > 0 {
            let sw = share(s.swap_used, s.swap_total);
            let used = (crate::sysmon::used_of(s.swap_used, s.swap_total), pal.fg_muted);
            self.meter(ui, "SWAP", Some(sw), Some(used), &format!("Swap: {} GB of {} GB in use", gb(s.swap_used), gb(s.swap_total)), None);
        }
        if s.gpu.is_some() || s.gpu_name.is_some() {
            let vram = s.vram.map(|(u, t)| (crate::sysmon::used_of(u, t), pal.fg_muted));
            let mut tip = s.gpu_name.clone().unwrap_or_else(|| "GPU".into());
            tip += &s.gpu.map(|g| format!("\nLoad {g:.0}%")).unwrap_or_else(|| "\nLoad: not reported".into());
            if let Some((u, t)) = s.vram {
                tip += &format!("\nVideo memory {} GB of {} GB", gb(u), gb(t));
            }
            tip += &temp_line(s.gpu_temp);
            self.meter(ui, "GPU", s.gpu, temp(s.gpu_temp).or(vram), &tip, None);
        }
        match self.v.procs {
            Some(sort) => self.processes(ui, &s, sort, acts),
            None => self.v.proc_view.clear(),
        }
        ui.add_space(8.0);
    }

    /// One MACHINE row: name, a bar, the percentage and an extra (temperature or used/total). list: the row opens
    /// a process list (Some(open)), clickable then.
    fn meter(&self, ui: &mut egui::Ui, name: &str, value: Option<f32>, extra: Option<(String, Color32)>, tip: &str, list: Option<bool>) -> egui::Response {
        let pal = self.m.pal;
        let sense = if list.is_some() { Sense::click() } else { Sense::hover() };
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 21.0), sense);
        let p = ui.painter();
        if list == Some(true) || list.is_some() && resp.hovered() {
            p.rect_filled(rect.shrink2(vec2(6.0, 0.5)), 6.0, Color32::from_white_alpha(if list == Some(true) { 12 } else { 8 }));
        }
        let (y, right) = (rect.center().y, rect.right() - 16.0);
        let font = FontId::proportional(11.5);
        p.text(pos2(rect.left() + LINE_X + 12.0, y), Align2::LEFT_CENTER, name, FontId::proportional(11.0), pal.fg_muted);
        if let Some((t, col)) = extra {
            p.text(pos2(right, y), Align2::RIGHT_CENTER, t, font.clone(), col);
        }
        let pct_right = right - 66.0;
        let pct = value.map(|v| format!("{v:.0}%")).unwrap_or_else(|| "–".into());
        p.text(pos2(pct_right, y), Align2::RIGHT_CENTER, pct, font, pal.fg);
        let (x0, x1) = (rect.left() + LINE_X + 54.0, pct_right - 40.0);
        if x1 - x0 >= 24.0 {
            // thin and quiet: the numbers say it, the bar only hints
            let track = Rect::from_min_max(pos2(x0, y - 1.5), pos2(x1, y + 1.5));
            p.rect_filled(track, 1.5, Color32::from_white_alpha(9));
            if let Some(v) = value.filter(|v| *v > 0.0) {
                let w = (track.width() * v.min(100.0) / 100.0).max(2.0);
                p.rect_filled(Rect::from_min_size(track.min, vec2(w, track.height())), 1.5, alpha(load_color(&pal, v), 0.55));
            }
        }
        let resp = resp.on_hover_text(tip);
        if list.is_some() { resp.on_hover_cursor(egui::CursorIcon::PointingHand) } else { resp }
    }

    /// New session: a folder field with suggestions under it. A path completes from the disk
    /// (`~/Pro` → `~/Projects`), a word matches recent folders and the folders in home. Tab or a click
    /// on a disk folder goes inside it, ↑↓ pick a row, Enter opens the picked row or the typed folder.
    fn new_dialog(&mut self, ctx: &egui::Context, acts: &mut Vec<Act>) {
        let Some(dlg) = self.v.new_dlg.as_mut() else { return };
        let mut close = false;
        let mut pick: Option<String> = None;
        let field = egui::Id::unique("new-session-folder");
        let resp = egui::Modal::new(egui::Id::unique("new-session")).show(ctx, |ui| {
            ui.set_width(460.0);
            ui.label(egui::RichText::new("New Claude session").size(15.0).color(self.m.pal.fg_strong));
            ui.add_space(4.0);
            // keys for the list, taken before the field sees them
            let none = egui::Modifiers::NONE;
            let (down, up, tab, enter) = ui.input_mut(|i| {
                (i.consume_key(none, Key::ArrowDown), i.consume_key(none, Key::ArrowUp), i.consume_key(none, Key::Tab), i.consume_key(none, Key::Enter))
            });
            let n = dlg.shown.len();
            if down && n > 0 {
                dlg.sel = Some(dlg.sel.map_or(0, |i| (i + 1).min(n - 1)));
            }
            if up {
                dlg.sel = dlg.sel.and_then(|i| i.checked_sub(1));
            }
            if tab && let Some(s) = dlg.sel.or((n > 0).then_some(0)).and_then(|i| dlg.shown.get(i)) {
                dlg.path = format!("{}/", s.path);
                dlg.cursor_end = true;
            }
            if enter {
                pick = match dlg.sel.and_then(|i| dlg.shown.get(i)) {
                    Some(s) => Some(s.path.clone()),
                    None => Some(dlg.path.trim().to_string()).filter(|p| !p.is_empty()),
                };
            }
            if std::mem::take(&mut dlg.cursor_end) {
                let mut st = egui::text_edit::TextEditState::load(ctx, field).unwrap_or_default();
                let end = egui::text::CCursor::new(dlg.path.chars().count());
                st.cursor.set_char_range(Some(egui::text::CCursorRange::one(end)));
                st.store(ctx, field);
            }
            // The field keeps the focus the whole time, as egui's CompletionPopup does it. ↑↓ and Tab are its
            // own (egui otherwise moves the focus to the next widget with them: to a row, and back next frame),
            // and a press on a row doesn't take the focus away. Either made the field blink.
            let surrender = ctx.options(|o| o.input_options.surrender_focus_on);
            ctx.options_mut(|o| o.input_options.surrender_focus_on = egui::SurrenderFocusOn::Never);
            let te = ui.add(
                egui::TextEdit::singleline(&mut dlg.path)
                    .id(field)
                    .event_filter(egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, tab: true, escape: false })
                    .hint_text("Folder: ~/Pro… then Tab, or a word from a recent folder")
                    .desired_width(f32::INFINITY),
            );
            ctx.options_mut(|o| o.input_options.surrender_focus_on = surrender);
            // only when it hasn't the focus: request_focus resets the field's key filter and interrupts the IME
            if !te.has_focus() {
                te.request_focus();
            }
            if dlg.shown_for.as_deref() != Some(dlg.path.as_str()) {
                dlg.shown = cs::folders::suggestions(&dlg.path, &dlg.dirs, &cs::home());
                dlg.shown_for = Some(dlg.path.clone());
                dlg.sel = None;
            }
            ui.add_space(6.0);
            let header = if dlg.path.trim().is_empty() { "RECENT FOLDERS" } else { "FOLDERS" };
            ui.label(egui::RichText::new(header).size(11.0).color(self.m.pal.header));
            let mut inside: Option<String> = None;
            // one height whatever the rows: the dialog is centered, so a list growing or shrinking as you type
            // moved the field up and down
            egui::ScrollArea::vertical().min_scrolled_height(280.0).max_height(280.0).auto_shrink([false, false]).show(ui, |ui| {
                if dlg.shown.is_empty() {
                    ui.label(egui::RichText::new("No folder matches. Type a path (~/…, /…), or Browse… to pick one.").color(self.m.pal.header));
                }
                for (i, s) in dlg.shown.iter().enumerate() {
                    let selected = dlg.sel == Some(i);
                    // a disk folder ends in "/": a click goes inside; a recent folder opens
                    let text = if s.recent { s.path.clone() } else { format!("{}/", s.path) };
                    let r = ui.add(egui::Button::selectable(selected, text).min_size(vec2(ui.available_width(), 0.0)));
                    if selected && (down || up) {
                        r.scroll_to_me(None);
                    }
                    if r.clicked() {
                        if s.recent {
                            pick = Some(s.path.clone());
                        } else {
                            inside = Some(s.path.clone());
                        }
                    }
                }
            });
            if let Some(p) = inside {
                dlg.path = format!("{p}/");
                dlg.cursor_end = true;
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.add(cta(ui, &self.m.pal, "Open")).clicked() && !dlg.path.trim().is_empty() {
                    pick = Some(dlg.path.trim().to_string());
                }
                if ui.add(plain(&self.m.pal, "Cancel")).clicked() {
                    close = true;
                }
                // the system's folder picker, from the typed folder (or its parent, or home)
                if ui.add_enabled(dlg.browse.is_none(), plain(&self.m.pal, "Browse…")).clicked() {
                    let home = cs::home();
                    let typed = PathBuf::from(cs::folders::expand(dlg.path.trim(), &home));
                    let start = [typed.clone(), typed.parent().map(Path::to_path_buf).unwrap_or_default()]
                        .into_iter()
                        .find(|p| p.is_absolute() && p.is_dir())
                        .unwrap_or(home);
                    dlg.browse = Some(pick_folder("Folder for the new Claude session", start.to_string_lossy().into_owned(), ctx.clone()));
                }
                let hint = if dlg.browse.is_some() { "Picking a folder…" } else { "Tab: go inside · ↑↓: pick · Enter: open" };
                ui.label(egui::RichText::new(hint).size(11.0).color(self.m.pal.header));
            });
        });
        if let Some(rx) = &dlg.browse {
            match rx.try_recv() {
                Ok(Picked::Folder(p)) => {
                    pick = Some(p);
                    dlg.browse = None;
                }
                Ok(Picked::Cancelled) | Err(std::sync::mpsc::TryRecvError::Disconnected) => dlg.browse = None,
                Ok(Picked::Unavailable) => {
                    dlg.browse = None;
                    self.v.toast("no folder picker: no tre-filemanager, desktop portal, kdialog or zenity".into(), ctx);
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        if resp.should_close() {
            close = true;
        }
        if let Some(p) = pick {
            let p = cs::folders::expand(&p, &cs::home());
            // "~/Projects/" → "~/Projects" (the session's folder, as recent folders keep it)
            let p = if p.len() > 1 { p.trim_end_matches('/').to_string() } else { p };
            if Path::new(&p).is_dir() {
                acts.push(Act::Open(p, None));
                close = true;
            } else {
                self.v.toast(format!("no such folder: {p}"), ctx);
            }
        }
        if close {
            self.v.new_dlg = None;
        }
    }

    /// one process in its own card: name, CPU, memory; whose it is and its arguments (or its pid); Kill on hover
    fn proc_row(&mut self, ui: &mut egui::Ui, rect: Rect, p: &crate::sysmon::Proc, sort: Sort, acts: &mut Vec<Act>) {
        let pal = self.m.pal;
        let whose = self.m.whose(p);
        let this_app = whose.as_ref().is_some_and(|w| w.this_app);
        let can_kill = p.mine && p.pid > 1 && !this_app;
        let resp = ui.interact(rect, egui::Id::unique(("proc-row", p.pid)), Sense::click());
        // the row's own hover would end over its Kill button: the pointer's position decides
        let over = ui.rect_contains_pointer(rect);
        let painter = ui.painter().clone();
        painter.rect_filled(rect.shrink2(vec2(8.0, 0.0)), 6.0, Color32::from_white_alpha(if over { 10 } else { 4 }));
        let x = rect.left() + LINE_X + 12.0;
        let right = rect.right() - 16.0;
        let pct_right = right - 66.0;
        let (y1, y2) = (rect.top() + 12.0, rect.top() + 27.0);
        let font = FontId::proportional(11.5);
        let cpu = if p.cpu >= 10.0 { format!("{:.0}%", p.cpu) } else { format!("{:.1}%", p.cpu) };
        let (cpu_col, mem_col) = if sort == Sort::Cpu { (pal.fg, pal.fg_muted) } else { (pal.fg_muted, pal.fg) };
        painter.text(pos2(pct_right, y1), Align2::RIGHT_CENTER, cpu, font.clone(), cpu_col);
        painter.text(pos2(right, y1), Align2::RIGHT_CENTER, crate::sysmon::mem_short(p.mem), font, mem_col);
        let kill_w = 40.0;
        let kill_at = pos2(right - kill_w, y2 - 9.0);
        let g = elided(ui, &p.name, FontId::proportional(12.5), pal.fg, pct_right - 46.0 - x);
        painter.galley(pos2(x, y1 - g.size().y / 2.0), g, pal.fg);
        // line 2: whose it is, then its arguments
        let end = if over && can_kill { right - kill_w - 8.0 } else { right };
        let small = FontId::proportional(11.0);
        let mut x2 = x;
        if let Some(w) = &whose {
            let g = elided(ui, &w.label, small.clone(), pal.bg_work, end - x2);
            let gw = g.size().x;
            painter.galley(pos2(x2, y2 - g.size().y / 2.0), g, pal.bg_work);
            x2 += gw + 8.0;
        }
        let rest = if p.args.is_empty() && whose.is_none() { format!("pid {}", p.pid) } else { p.args.clone() };
        if end - x2 > 30.0 && !rest.is_empty() {
            let g = elided(ui, &rest, small.clone(), pal.fg_dim, end - x2);
            painter.galley(pos2(x2, y2 - g.size().y / 2.0), g, pal.fg_dim);
        }
        let mut kill = None;
        if over && can_kill {
            let kr = Rect::from_min_size(kill_at, vec2(kill_w, 18.0));
            let k = ui.interact(kr, egui::Id::unique(("proc-kill", p.pid)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
            painter.rect_filled(kr, 9.0, alpha(pal.danger, if k.hovered() { 0.32 } else { 0.16 }));
            painter.text(kr.center(), Align2::CENTER_CENTER, "Kill", small, pal.danger);
            if k.clicked() {
                kill = Some(false);
            }
        }
        let mut tip = format!("{} · pid {}", p.name, p.pid);
        if !p.args.is_empty() {
            tip += &format!("\n{}", p.args);
        }
        tip += &format!("\nCPU {:.1}% (of one core) · memory {}", p.cpu, crate::sysmon::mem_short(p.mem));
        if let Some(w) = whose.as_ref().filter(|w| !w.note.is_empty()) {
            tip += &format!("\n{}", w.note);
        }
        if this_app {
            tip += "\nThis app: it isn't killed from here.";
        } else if !can_kill {
            tip += "\nIt belongs to another user (root?): this app can't kill it.";
        }
        let resp = resp.on_hover_text(tip);
        let line = format!("{} {}", p.name, p.args).trim().to_string();
        resp.context_menu(|ui| {
            if ui.add_enabled(can_kill, egui::Button::new("Kill…")).clicked() {
                kill = Some(false);
            }
            if ui.add_enabled(can_kill, egui::Button::new("Force kill…")).clicked() {
                kill = Some(true);
            }
            ui.separator();
            if let Some(i) = whose.as_ref().and_then(|w| w.tab) && ui.button("Go to its tab").clicked() {
                acts.push(Act::Select(i));
            }
            if ui.button("Copy command").clicked() {
                ui.ctx().copy_text(line.clone());
            }
            if ui.button("Copy pid").clicked() {
                ui.ctx().copy_text(p.pid.to_string());
            }
        });
        if let Some(force) = kill {
            self.v.kill_ask = Some(KillAsk { p: p.clone(), force });
        }
    }

    /// TOP PROCESSES under the meters: name, CPU, memory, whose it is (a tab, a Claude) and its arguments; Kill on hover
    fn processes(&mut self, ui: &mut egui::Ui, s: &crate::sysmon::Stats, sort: Sort, acts: &mut Vec<Act>) {
        let pal = self.m.pal;
        // held while the pointer is over the list or a menu opened from it is up
        let held = ui.rect_contains_pointer(self.v.proc_rect) || self.v.proc_held && egui::Popup::is_any_open(ui.ctx());
        let fresh = if sort == Sort::Cpu { &s.top_cpu } else { &s.top_mem };
        if !held || self.v.proc_view_sort != Some(sort) || self.v.proc_view.is_empty() {
            self.v.proc_view = fresh.iter().take(crate::sysmon::TOP).cloned().collect();
            self.v.proc_view_sort = Some(sort);
        }
        self.v.proc_held = held;
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::hover());
        let right = r.right() - 16.0;
        let y = r.center().y + 1.0;
        let head = ui.painter().text(pos2(r.left() + LINE_X + 12.0, y), Align2::LEFT_CENTER, "TOP PROCESSES", FontId::proportional(10.5), pal.header);
        if held && !self.v.proc_view.is_empty() {
            ui.painter().text(pos2(head.right() + 6.0, y), Align2::LEFT_CENTER, "· paused", FontId::proportional(10.5), pal.fg_dim);
        }
        // the sort, over the list's own columns: CPU under the %, RAM under the GB
        for (label, key, x) in [("CPU", Sort::Cpu, right - 66.0), ("RAM", Sort::Mem, right)] {
            let on = sort == key;
            let g = ui.painter().layout_no_wrap(label.into(), FontId::proportional(10.5), if on { pal.fg_strong } else { pal.fg_muted });
            let hit = Rect::from_min_max(pos2(x - g.size().x - 6.0, r.top() + 2.0), pos2(x + 6.0, r.bottom()));
            let resp = ui.interact(hit, egui::Id::unique(("proc-sort", label)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
            let at = pos2(x - g.size().x, y - g.size().y / 2.0);
            if on {
                ui.painter().line_segment([pos2(at.x, y + 8.0), pos2(x, y + 8.0)], Stroke::new(1.0, alpha(pal.accent, 0.55)));
            }
            ui.painter().galley(at, g, pal.fg_muted);
            if resp.clicked() {
                self.v.procs = Some(key);
            }
        }
        // a fixed height, whatever is in it: the tabs below stay put
        let (row_h, gap) = (38.0, 4.0);
        let n = crate::sysmon::TOP as f32;
        let (block, _) = ui.allocate_exact_size(vec2(ui.available_width(), n * row_h + (n - 1.0) * gap), Sense::hover());
        self.v.proc_rect = block;
        if self.v.proc_view.is_empty() {
            ui.painter().text(pos2(block.left() + LINE_X + 12.0, block.top() + row_h / 2.0), Align2::LEFT_CENTER, "Reading…", FontId::proportional(11.5), pal.fg_dim);
            return;
        }
        for (k, p) in self.v.proc_view.clone().iter().enumerate() {
            let rect = Rect::from_min_size(pos2(block.left(), block.top() + k as f32 * (row_h + gap)), vec2(block.width(), row_h));
            self.proc_row(ui, rect, p, sort, acts);
        }
    }

    /// Collapsed tree: a narrow rail with the open tabs' icons (status dot, selected bar), » to expand, + new.
    fn rail(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
        let pal = self.m.pal;
        let w = ui.available_width();
        let lights = if MAC { LIGHTS_H } else { 0.0 };
        let (top, resp) = ui.allocate_exact_size(vec2(w, 40.0 + lights), Sense::click_and_drag());
        if resp.drag_started() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        let b = Rect::from_center_size(top.center() + vec2(0.0, lights / 2.0), vec2(30.0, 28.0));
        let br = ui.interact(b, egui::Id::unique("rail-expand"), Sense::click()).on_hover_text(k("Show tree (Ctrl+Shift+B)"));
        if br.hovered() {
            ui.painter().rect_filled(b, 6.0, Color32::from_white_alpha(18));
        }
        ui.painter().text(b.center(), Align2::CENTER_CENTER, "»", FontId::proportional(17.0), pal.fg_muted);
        if br.clicked() {
            acts.push(Act::ToggleTree);
        }
        ui.add_space(6.0);
        for i in 0..self.m.tabs.len() {
            let (rect, r) = ui.allocate_exact_size(vec2(w, 50.0), Sense::click());
            let selected = self.v.sel == Some(i);
            let title = self.m.tab_title(&self.m.tabs[i]);
            let cwd = self.m.tabs[i].cwd.clone();
            let key = self.m.tabs[i].session.clone().unwrap_or_else(|| format!("tab-{}", self.m.tabs[i].id));
            let icon = self.m.icons.for_session(&key, &cwd, &title);
            let kind = self.m.kind(&cwd);
            let cell = Rect::from_center_size(rect.center(), vec2(44.0, 44.0));
            if selected {
                ui.painter().rect_filled(cell, 8.0, alpha(pal.accent, 0.18));
                ui.painter().rect_filled(Rect::from_min_size(pos2(rect.left(), cell.top() + 6.0), vec2(3.0, cell.height() - 12.0)), 2.0, pal.accent);
            } else if r.hovered() {
                ui.painter().rect_filled(cell, 8.0, Color32::from_white_alpha(12));
            }
            let ir = Rect::from_center_size(rect.center(), vec2(ICON, ICON));
            match icon {
                Some(uri) => egui::Image::new(uri).paint_at(ui, ir),
                None => paint_icon(ui.painter(), ir, kind, false),
            }
            let dot = match self.m.tabs[i].state {
                State::Running => Some(pal.run),
                State::Waiting => Some(pal.wait),
                State::Background => Some(pal.bg_work),
                State::Idle => None,
            };
            if let Some(c) = dot {
                let at = ir.right_top() + vec2(-1.0, 1.0);
                ui.painter().circle_filled(at, 5.5, pal.bg_side);
                ui.painter().circle_filled(at, 4.0, c);
            }
            let tip = format!("{title}\n{} · {}", cs::tilde(&cwd), k(&format!("Alt+{}", i + 1)));
            let r = r.on_hover_text(tip);
            if r.clicked() {
                acts.push(Act::Select(i));
            }
            let pinned = self.m.icons.pinned(&key).is_some();
            r.context_menu(|ui| {
                if ui.button("Change icon…").clicked() {
                    acts.push(Act::PickIcon(key.clone(), title.clone(), cwd.clone()));
                }
                if pinned && ui.button("Remove custom icon").clicked() {
                    acts.push(Act::Unpin(key.clone()));
                }
                ui.separator();
                self.token_menu(ui, i, acts);
            });
        }
        let (rect, r) = ui.allocate_exact_size(vec2(w, 44.0), Sense::click());
        let b = Rect::from_center_size(rect.center(), vec2(30.0, 28.0));
        if r.hovered() {
            ui.painter().rect_filled(b, 6.0, Color32::from_white_alpha(18));
        }
        ui.painter().text(b.center(), Align2::CENTER_CENTER, "+", FontId::proportional(18.0), pal.fg_muted);
        if r.on_hover_text(k("New session (Ctrl+Shift+T)")).clicked() {
            acts.push(Act::NewDlg(None));
        }
    }

    /// Returns the row's response, its middle y, and whether its Delete button was clicked.
    fn row(&self, ui: &mut egui::Ui, d: &RowData) -> (egui::Response, f32, bool) {
        let pal = &self.m.pal;
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::click());
        ui.add_space(ROW_GAP);
        let bg = row_bg(rect);
        let mid = rect.center().y;
        let mut right_edge = bg.right() - 10.0;
        // Delete on hover, at the right, over the row (the pointer's position decides: over the button, the row
        // itself isn't hovered)
        let mut del = None;
        if let (Some(id), true) = (d.del, ui.rect_contains_pointer(bg)) {
            let r = Rect::from_center_size(pos2(right_edge - 11.0, mid), vec2(26.0, 26.0));
            let b = ui.interact(r, egui::Id::unique(("row-del", id)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
            right_edge = r.left() - 8.0;
            del = Some((r, b.hovered(), b.on_hover_text("Delete this session…").clicked()));
        }
        let p = ui.painter();
        // selected: the open-tab list draws one card around the row and its details
        if !d.selected && (resp.hovered() || del.is_some_and(|(_, h, _)| h)) {
            p.rect_filled(bg, 8.0, Color32::from_white_alpha(10));
        }
        if let Some((r, hovered, _)) = del {
            if hovered {
                p.rect_filled(r, 6.0, alpha(pal.danger, 0.2));
            }
            paint_trash(p, r, if hovered { pal.danger } else { pal.fg_dim });
        }
        let icon = Rect::from_center_size(pos2(rect.left() + ROW_X + ICON / 2.0 + 2.0, mid), vec2(ICON, ICON));
        match &d.icon {
            Some(uri) => {
                let img = egui::Image::new(uri.clone());
                let img = if d.dim && !d.selected { img.tint(Color32::from_white_alpha(225)) } else { img };
                img.paint_at(ui, icon);
            }
            None => paint_icon(ui.painter(), icon, d.kind, d.dim && !d.selected),
        }
        let p = ui.painter();
        let x = icon.right() + 12.0;
        let (y1, y2) = (mid - 18.0, mid + 3.0);
        // line 1: title … status / time (chip on hover)
        let mut rx = right_edge;
        if let Some((t, col, tag)) = &d.top_right {
            if *tag == Tag::Pill {
                let g = elided(ui, t, FontId::proportional(11.5), *col, 110.0);
                // centred on the title line (14 px text, ~18 px high)
                let r = Rect::from_center_size(pos2(rx - g.size().x / 2.0 - 8.0, y1 + 9.0), vec2(g.size().x + 16.0, 19.0)).round_to_pixels(ui.pixels_per_point());
                p.rect_filled(r, 9.5, alpha(*col, 0.14));
                p.rect_stroke(r, 9.5, Stroke::new(1.0, alpha(*col, 0.6)), egui::StrokeKind::Inside);
                p.galley(pos2(r.left() + 8.0, r.center().y - g.size().y / 2.0), g, *col);
                rx = r.left() - 8.0;
            } else {
                let g = elided(ui, t, FontId::proportional(12.0), *col, 110.0);
                p.galley(pos2(rx - g.size().x, y1 + 1.0), g.clone(), *col);
                rx -= g.size().x;
                if *tag == Tag::Dot {
                    p.circle_filled(pos2(rx - 7.0, y1 + 1.0 + g.size().y / 2.0), 3.5, *col);
                    rx -= 12.0;
                }
                rx -= 10.0;
            }
        }
        if let Some(jobs) = &d.jobs {
            let col = pal.bg_work;
            let g = elided(ui, jobs, FontId::proportional(11.0), col, 70.0);
            let r = Rect::from_center_size(pos2(rx - g.size().x / 2.0 - 6.0, y1 + 9.0), vec2(g.size().x + 12.0, 17.0)).round_to_pixels(ui.pixels_per_point());
            p.rect_stroke(r, 8.5, Stroke::new(1.0, alpha(col, 0.55)), egui::StrokeKind::Inside);
            p.galley(pos2(r.left() + 6.0, r.center().y - g.size().y / 2.0), g, col);
            rx = r.left() - 6.0;
        }
        if let (Some(chip), true) = (&d.chip, resp.hovered()) {
            let g = elided(ui, chip, FontId::proportional(10.5), pal.fg_dim, 60.0);
            let r = Rect::from_min_size(pos2(rx - g.size().x - 8.0, y1 + 1.0), vec2(g.size().x + 8.0, 16.0));
            p.rect_stroke(r, 3.0, Stroke::new(1.0, pal.border_input), egui::StrokeKind::Inside);
            p.galley(r.min + vec2(4.0, (16.0 - g.size().y) / 2.0), g, pal.fg_dim);
            rx = r.left() - 8.0;
        }
        let tcol = if d.dim && !d.selected { pal.fg } else { pal.fg_strong };
        let tg = elided(ui, d.title, FontId::proportional(14.0), tcol, rx - x);
        p.galley(pos2(x, y1), tg, tcol);
        // line 2: dir · branch … ctx
        let mut rx2 = right_edge;
        if let Some((c, window)) = d.ctx {
            let col = pal.ctx_color(c, window);
            let g = elided(ui, &format!("{}k", (c + 500) / 1000), FontId::proportional(12.0), col, 60.0);
            p.galley(pos2(rx2 - g.size().x, y2 + 1.0), g.clone(), col);
            rx2 -= g.size().x + 10.0;
        }
        if let Some(b) = d.size {
            let g = elided(ui, &mb(b), FontId::proportional(12.0), pal.fg_dim, 70.0);
            p.galley(pos2(rx2 - g.size().x, y2 + 1.0), g.clone(), pal.fg_dim);
            rx2 -= g.size().x + 10.0;
        }
        let sg = elided(ui, &d.sub, FontId::proportional(12.0), pal.fg_dim, rx2 - x);
        p.galley(pos2(x, y2 + 1.0), sg, pal.fg_dim);
        (resp, mid, del.is_some_and(|(_, _, clicked)| clicked))
    }

    /// Section header; clicking it folds the section. `action`: a link at its right (in place of the badge).
    /// Returns (bottom y, clicked, action clicked).
    fn section(&self, ui: &mut egui::Ui, label: &str, badge: Option<(String, Color32)>, folded: bool, action: Option<&str>) -> (f32, bool, bool) {
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::click());
        let p = ui.painter();
        if resp.hovered() {
            p.rect_filled(rect.shrink2(vec2(6.0, 2.0)), 6.0, Color32::from_white_alpha(8));
        }
        let c = pos2(rect.left() + LINE_X, rect.center().y);
        let tri = if folded {
            vec![c + vec2(-2.5, -4.0), c + vec2(-2.5, 4.0), c + vec2(2.5, 0.0)]
        } else {
            vec![c + vec2(-4.0, -2.5), c + vec2(4.0, -2.5), c + vec2(0.0, 2.5)]
        };
        p.add(egui::Shape::convex_polygon(tri, self.m.pal.header, Stroke::NONE));
        p.text(pos2(rect.left() + LINE_X + 12.0, rect.center().y), Align2::LEFT_CENTER, label, FontId::proportional(11.5), self.m.pal.header);
        if let Some((t, col)) = badge {
            let g = elided(ui, &t, FontId::proportional(11.0), col, 120.0);
            let r = Rect::from_min_size(pos2(rect.right() - g.size().x - 22.0, rect.center().y - 9.0), vec2(g.size().x + 14.0, 18.0));
            p.rect_filled(r, 9.0, alpha(col, 0.16));
            p.galley(r.min + vec2(7.0, (18.0 - g.size().y) / 2.0), g, col);
        }
        let mut act = false;
        if let Some(a) = action {
            let g = elided(ui, a, FontId::proportional(11.5), self.m.pal.fg_dim, 120.0);
            let r = Rect::from_min_size(pos2(rect.right() - g.size().x - 22.0, rect.center().y - 10.0), vec2(g.size().x + 14.0, 20.0));
            let b = ui.interact(r, egui::Id::unique(("section-action", label)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
            let col = if b.hovered() { self.m.pal.fg_strong } else { self.m.pal.fg_dim };
            if b.hovered() {
                ui.painter().rect_filled(r, 6.0, Color32::from_white_alpha(14));
            }
            ui.painter().galley(r.min + vec2(7.0, (20.0 - g.size().y) / 2.0), g, col);
            act = b.clicked();
        }
        ui.add_space(2.0);
        (rect.bottom() - 6.0, resp.clicked(), act)
    }

    fn shortcuts(&mut self, ctx: &egui::Context, acts: &mut Vec<Act>) {
        // read the terminal before entering egui's input lock: never lock a terminal inside an egui closure
        let plain_shell = self.v.sel.filter(|&s| !self.m.tabs[s].term.alt_screen() && !self.v.covered(self.m, s) && self.v.shell_focus.is_none());
        let tab = self.v.sel.map(|s| &self.m.tabs[s]);
        let shell = tab.filter(|t| t.tools.shown(Tool::Terminal)).and_then(|t| t.shells.focused()).map(|p| p.id);
        ctx.input_mut(|i| {
            if let Some(t) = tab {
                // Terminal: shown and typed in → hidden; shown → typed in; hidden → shown
                if i.consume_key(Modifiers::CTRL, Key::Backtick) {
                    let hide = t.tools.shown(Tool::Terminal) && self.v.shell_focus.is_some();
                    acts.push(Act::Tool(t.id, Tool::Terminal, !hide));
                }
                if hit(i, Key::G) {
                    acts.push(Act::Tool(t.id, Tool::Git, !t.tools.shown(Tool::Git)));
                }
            }
            if let Some(id) = shell {
                // ⌘⇧D before ⌘D: hit() takes an extra Shift too
                let down = if MAC { i.consume_key(Modifiers::MAC_CMD | Modifiers::SHIFT, Key::D) } else { i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::E) };
                if down || hit(i, Key::D) {
                    acts.push(Act::ShellSplit(id, down));
                }
            }
            if hit(i, Key::T) {
                acts.push(Act::NewDlg(None));
            }
            if !MAC && i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::Q) {
                acts.push(Act::Quit);
            }
            // what has the keyboard: the shell, else the diff shown, else the session
            if hit(i, Key::W) && let Some(s) = self.v.sel {
                let diff = self.v.sel.and_then(|s| self.m.tabs.get(s)).map(|t| t.id).filter(|id| self.v.beside.get(id).is_some_and(|b| b.front));
                match (self.v.shell_focus, diff) {
                    (Some(id), _) => acts.push(Act::ShellClose(vec![id])),
                    (None, Some(id)) => {
                        self.v.beside.remove(&id);
                        self.v.refocus_terminal();
                    }
                    // the Git window has it, not Claude's terminal beside it
                    _ if !self.v.claude_focus && self.m.tabs[s].tools.shown(Tool::Git) => acts.push(Act::Tool(self.m.tabs[s].id, Tool::Git, false)),
                    _ => acts.push(Act::Close(s)),
                }
            }
            if hit(i, Key::K) {
                self.v.focus_search = true;
                if self.v.ui.tree_hidden {
                    acts.push(Act::ToggleTree);
                }
            }
            if hit(i, Key::B) {
                acts.push(Act::ToggleTree);
            }
            if hit(i, Key::J) {
                let start = self.v.sel.map_or(0, |s| s + 1);
                let n = self.m.tabs.len();
                if let Some(k) = (0..n).map(|k| (start + k) % n.max(1)).find(|&k| self.m.tabs[k].state == State::Waiting) {
                    acts.push(Act::Select(k));
                }
            }
            let mac_next = MAC && [Key::CloseBracket, Key::CloseCurlyBracket].into_iter().any(|k| i.consume_key(Modifiers::MAC_CMD | Modifiers::SHIFT, k));
            let mac_prev = MAC && [Key::OpenBracket, Key::OpenCurlyBracket].into_iter().any(|k| i.consume_key(Modifiers::MAC_CMD | Modifiers::SHIFT, k));
            if (mac_next || i.consume_key(Modifiers::CTRL, Key::PageDown)) && !self.m.tabs.is_empty() {
                acts.push(Act::Select(self.v.sel.map_or(0, |s| (s + 1) % self.m.tabs.len())));
            }
            if (mac_prev || i.consume_key(Modifiers::CTRL, Key::PageUp)) && !self.m.tabs.is_empty() {
                acts.push(Act::Select(self.v.sel.map_or(0, |s| (s + self.m.tabs.len() - 1) % self.m.tabs.len())));
            }
            let nums = [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6, Key::Num7, Key::Num8, Key::Num9];
            for (k, key) in nums.iter().enumerate() {
                // macOS: ⌘1–9 (Option+digit types a character there)
                let tab_mods = if MAC { Modifiers::MAC_CMD } else { Modifiers::ALT };
                if i.consume_key(tab_mods, *key) && k < self.m.tabs.len() {
                    acts.push(Act::Select(k));
                }
            }
            // scrollback keys only for a plain shell; Claude's fullscreen UI handles them itself
            if let Some(s) = plain_shell {
                if i.consume_key(Modifiers::SHIFT, Key::PageUp) {
                    acts.push(Act::Scroll(s, alacritty_terminal::grid::Scroll::PageUp));
                }
                if i.consume_key(Modifiers::SHIFT, Key::PageDown) {
                    acts.push(Act::Scroll(s, alacritty_terminal::grid::Scroll::PageDown));
                }
            }
        });
    }

    /// A tool window's header: its tabs, its buttons.
    fn tool_header(&mut self, ui: &mut egui::Ui, rect: Rect, tool: Tool, acts: &mut Vec<Act>) {
        let (pal, m) = (self.m.pal, self.m);
        let Some(t) = self.v.sel.and_then(|s| m.tabs.get(s)) else { return };
        ui.painter().hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, pal.border));
        let inner = rect.shrink2(vec2(8.0, 0.0));
        let mut r = ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(egui::Layout::right_to_left(egui::Align::Center)));
        r.spacing_mut().item_spacing.x = 4.0;
        if toolwin::button(&mut r, Glyph::Minus, "Hide", true, false, &pal).clicked() {
            acts.push(Act::Tool(t.id, tool, false));
        }
        let (glyph, tip) = if t.tools.max.is_some() { (Glyph::Restore, "Restore its size") } else { (Glyph::Maximize, "Maximize") };
        if toolwin::button(&mut r, glyph, tip, true, false, &pal).clicked() {
            acts.push(Act::ToolMax(t.id, tool));
        }
        let shown = m.git.data.tab == t.id; // else another tab's, for the moment it takes to read this one's
        if tool == Tool::Git && rect.width() >= gitui::SLIM {
            self.git_repo(&mut r, acts);
        }
        if tool == Tool::Terminal && let Some(p) = t.shells.focused() {
            let (right, down) = if MAC { ("⌘D", "⌘⇧D") } else { ("Ctrl+Shift+D", "Ctrl+Shift+E") };
            if toolwin::button(&mut r, Glyph::SplitDown, &format!("Split down ({down})"), true, false, &pal).clicked() {
                acts.push(Act::ShellSplit(p.id, true));
            }
            if toolwin::button(&mut r, Glyph::SplitRight, &format!("Split right ({right})"), true, false, &pal).clicked() {
                acts.push(Act::ShellSplit(p.id, false));
            }
        }
        let left = Rect::from_min_max(inner.min, pos2(r.min_rect().left() - 6.0, inner.bottom()));
        let mut l = ui.new_child(egui::UiBuilder::new().max_rect(left).layout(egui::Layout::left_to_right(egui::Align::Center)));
        l.set_clip_rect(left.intersect(ui.clip_rect()));
        l.spacing_mut().item_spacing.x = 4.0;
        l.spacing_mut().item_spacing.x = 0.0;
        if tool == Tool::Git && let Some(root) = m.git.data.root.clone().filter(|_| shown) {
            gitui::tabs(&mut l, &m.git.data, self.v.git.entry(root).or_default(), &pal);
        }
        if tool == Tool::Terminal {
            // more tabs than fit scroll, the shown one brought into view; the + stays
            let (id, now) = (egui::Id::unique(("shell tabs", t.id)), (t.shells.sel, t.shells.groups.len()));
            let moved = l.data(|d| d.get_temp(id)) != Some(now);
            l.data_mut(|d| d.insert_temp(id, now));
            let area = egui::ScrollArea::horizontal().id_salt("shell tabs").max_width((left.width() - 34.0).max(0.0)).scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden);
            area.show(&mut l, |l| {
                for (n, g) in t.shells.groups.iter().enumerate() {
                    let panes = g.root.panes();
                    let name = panes.iter().find(|p| p.id == g.focus).map(|p| p.name()).unwrap_or_default();
                    let more = if panes.len() > 1 { panes.len().to_string() } else { String::new() };
                    let (r, close) = l.push_id(g.focus, |ui| toolwin::tab(ui, &name, None, &more, n == t.shells.sel, true, &pal)).inner;
                    if moved && n == t.shells.sel {
                        r.scroll_to_me(None);
                    }
                    if close {
                        acts.push(Act::ShellClose(panes.iter().map(|p| p.id).collect()));
                    } else if r.clicked() {
                        acts.push(Act::ShellSel(t.id, n));
                    }
                }
            });
            l.add_space(4.0);
            if toolwin::button(&mut l, Glyph::Plus, "New shell", true, false, &pal).clicked() {
                acts.push(Act::ShellNew(t.id));
            }
        }
    }

    /// The Git window's repo, Push and patch: in the header, or in a row of their own.
    fn git_repo(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
        let m = self.m;
        let Some(t) = self.v.sel.and_then(|s| m.tabs.get(s)).filter(|t| t.id == m.git.data.tab) else { return };
        let view = m.git.data.root.as_ref().and_then(|r| self.v.git.get(r));
        match gitui::repo(ui, &m.git.data, view, m.git_busy.as_deref(), &m.pal) {
            Some(gitui::Ask::Repo(repo)) => acts.push(Act::GitRepo(t.id, Some(repo))),
            Some(gitui::Ask::Push) => acts.extend(m.git.data.root.clone().map(Act::PushAsk)),
            Some(gitui::Ask::Patch(of, name)) => acts.extend(m.git.data.root.clone().map(|r| Act::PatchAsk(r, of, name))),
            _ => {}
        }
    }

    /// The terminal drawn with the keyboard, when it isn't the one the tab has it in: said first, before what the frame's
    /// other Acts do to them.
    fn keyboard(&mut self, acts: &mut Vec<Act>) {
        let Some(t) = self.v.sel.and_then(|s| self.m.tabs.get(s)) else { return };
        let now = t.shells.focused().map(|p| p.id).filter(|_| t.in_shell);
        let typed = self.v.shell_focus;
        if (typed.is_some() || self.v.claude_focus) && typed != now {
            acts.insert(0, Act::Typing(t.id, typed));
        }
    }

    /// The Git window under its header.
    fn git_window(&mut self, ui: &mut egui::Ui, area: Rect, acts: &mut Vec<Act>) {
        let m = self.m;
        let Some(t) = self.v.sel.and_then(|s| m.tabs.get(s)).filter(|t| t.id == m.git.data.tab) else { return };
        let root = m.git.data.root.clone().unwrap_or_default();
        let open = self.v.beside.get(&t.id).filter(|b| b.front).and_then(Beside::diff).filter(|d| d.root == root).map(|d| &d.of);
        let look = gitui::Look { d: &m.git.data, open, busy: m.git_busy.as_deref(), pal: &m.pal, keys: self.v.esc_free };
        let view = self.v.git.entry(root.clone()).or_default();
        let (ask, dragged) = gitui::window(ui, area, &look, view, &mut self.v.ui.git);
        if dragged {
            self.v.save_ui();
        }
        match ask {
            Some(gitui::Ask::Open(of)) => {
                match self.v.beside.get_mut(&t.id).filter(|b| b.diff().is_some_and(|d| d.root == root && d.of == of)) {
                    Some(b) => b.front = true,
                    None => {
                        // the next .md file is shown as the last one was
                        let mut d = DiffView::new(root, of);
                        d.page = self.v.beside.get(&t.id).and_then(Beside::diff).is_some_and(|d| d.page);
                        self.v.beside.insert(t.id, Beside::new(What::Diff(d)));
                    }
                }
                self.v.drop_panes();
                if t.tools.max.is_some() {
                    acts.push(Act::ToolMax(t.id, Tool::Git)); // it is shown beside it
                }
                ui.memory_mut(|m| m.stop_text_input()); // Claude's terminal isn't drawn: Esc is the diff's
            }
            Some(gitui::Ask::Commit(what, push)) => acts.push(Act::Commit(root, what, push)),
            Some(gitui::Ask::Push) => acts.push(Act::PushAsk(root)),
            Some(gitui::Ask::Patch(of, name)) => acts.push(Act::PatchAsk(root, of, name)),
            Some(gitui::Ask::Repo(r)) => acts.push(Act::GitRepo(t.id, Some(r))),
            None => {}
        }
        // Esc with nothing over Claude's terminal: back to it
        let free = self.v.esc_free && self.v.sel.is_some_and(|s| !self.v.covered(m, s)) && !self.v.dialog_open();
        if esc_release(ui, &mut self.v.git_esc, free) {
            self.v.refocus_terminal();
        }
    }

    /// The tool window's left edge, to drag its width (kept).
    fn tool_edge(&mut self, ui: &mut egui::Ui, area: Rect, left: f32) {
        let line = Rect::from_min_max(pos2(left, area.top()), pos2(left + 1.0, area.bottom()));
        let (at, done) = toolwin::bar(ui, egui::Id::unique("tool edge"), line, false, &self.m.pal);
        if let Some(x) = at {
            self.v.ui.tool_w = toolwin::width((area.right() - x).max(1.0), area.width());
            ui.ctx().request_repaint();
        }
        if done {
            self.v.save_ui();
        }
    }

    /// The line between Git and the shells under it, to drag (their shares are kept).
    fn tools_edge(&mut self, ui: &mut egui::Ui, area: Rect, y: f32) {
        let line = Rect::from_min_max(pos2(area.left(), y), pos2(area.right(), y + 1.0));
        let (at, done) = toolwin::bar(ui, egui::Id::unique("tools edge"), line, true, &self.m.pal);
        if let Some(y) = at {
            self.v.ui.git_share = ((y - area.top()) / area.height()).clamp(0.01, 0.99);
            ui.ctx().request_repaint();
        }
        if done {
            self.v.save_ui();
        }
    }

    /// Returns true when "Restart" (into a new build) was clicked.
    fn status_bar(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>) -> bool {
        let pal = self.m.pal;
        let mut restart = false;
        ui.horizontal_centered(|ui| {
            ui.add_space(6.0);
            ui.spacing_mut().item_spacing.x = 16.0;
            let t = |s: String, c: Color32| egui::RichText::new(s).size(11.5).color(c);
            ui.label(t(format!("{} terminal", self.m.tabs.len()), pal.fg_muted));
            let waiting = self.m.tabs.iter().filter(|t| t.state == State::Waiting).count();
            if waiting > 0 {
                ui.label(t(format!("{waiting} waiting"), pal.wait));
            }
            // the keys, where the window is wide enough for them
            let keys = k("Ctrl+Shift+B tree · Ctrl+Shift+K search · Ctrl+Shift+J next waiting · Ctrl+Shift+T new session · Alt+1–9 switch tab");
            let wide = ui.painter().layout_no_wrap(keys.clone(), FontId::proportional(11.5), pal.fg_dim).size().x;
            if ui.available_width() > wide + 560.0 {
                ui.label(t(keys, pal.fg_dim));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(10.0);
                // a line between each two of them
                ui.spacing_mut().item_spacing.x = 4.0;
                self.token_chip(ui, acts);
                let tab = self.v.sel.map(|s| &self.m.tabs[s]);
                if tab.is_some_and(|t| t.id == self.m.git.data.tab) && self.m.git.data.root.is_some() {
                    toolwin::gap(ui, &pal);
                }
                self.branch_chip(ui, acts);
                for (tool, glyph, name, tip) in TOOLS.into_iter().rev() {
                    let Some(t) = tab else { break };
                    toolwin::gap(ui, &pal);
                    let on = t.tools.shown(tool);
                    if toolwin::chip(ui, glyph, name, &k(tip), on, &pal).clicked() {
                        acts.push(Act::Tool(t.id, tool, !on));
                    }
                }
                toolwin::gap(ui, &pal);
                ui.spacing_mut().item_spacing.x = 16.0;
                ui.label(t(format!("{} sessions", self.m.sessions.len()), pal.fg_muted));
                if self.m.update_ready {
                    let b = egui::Button::new(t("New build · Restart".into(), pal.accent)).fill(alpha(pal.accent, 0.14)).corner_radius(9.0);
                    restart = ui
                        .add(b)
                        .on_hover_text("Restart into the new build. Every tab keeps running, Claude mid-turn included, and comes back as it is.")
                        .clicked();
                }
            });
        });
        restart
    }

    /// The repo and branch Claude works on; a click lists its branches, and one picked there shows its commits in the Git
    /// window.
    fn branch_chip(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
        let m = self.m;
        let (ctx, id, was) = (ui.ctx().clone(), egui::Id::unique("branch menu"), self.v.branch_menu);
        self.v.branch_menu = false;
        if let Some(t) = self.v.sel.map(|s| &m.tabs[s]).filter(|t| t.id == m.git.data.tab)
            && let Some(root) = m.git.data.root.clone()
            && let Some(resp) = gitui::status(ui, &m.git.data, was, &m.pal)
        {
            if self.v.demo_ui.as_deref() == Some("branch") {
                self.v.demo_ui = None;
                egui::Popup::open_id(&ctx, id);
            }
            let view = self.v.git.entry(root.clone()).or_default();
            let menu = egui::Popup::from_toggle_button_response(&resp).id(id).align(egui::RectAlign::TOP_END).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
            menu.show(|ui| {
                if gitui::branch_menu(ui, &m.git.data, view, !was, &m.pal) {
                    acts.push(Act::GitOpen(t.id, root));
                    ui.close();
                }
            });
            self.v.branch_menu = egui::Popup::is_id_open(&ctx, id);
            if was && !self.v.branch_menu {
                gitui::branch_menu_closed(view);
            }
        }
        if was && !self.v.branch_menu {
            self.v.branch_menu_left = true;
            ctx.request_repaint();
        } else if self.v.branch_menu_left {
            // back to the terminal, unless something else was clicked; not while Esc is held: its repeats would interrupt Claude
            let taken = ctx.memory(|m| m.focused().is_some_and(|f| f != gitui::menu_field()));
            if taken || !ctx.input(|i| i.key_down(Key::Escape)) {
                self.v.branch_menu_left = false;
                if !taken {
                    self.v.refocus_terminal();
                }
            }
        }
    }

    /// The whole machine's account in the status bar: its label with a key (Papirus), amber while a token is being
    /// tried or tabs are on an old token. Click: the accounts to switch the machine to, reopening the tabs on the old
    /// token, Add token…
    fn token_chip(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
        let pal = self.m.pal;
        let tk = &self.m.tokens;
        let stale = self.m.stale_tabs().len();
        let (text, col) = match &self.m.switching {
            Some(what) => (format!("{what}…"), pal.wait),
            None if stale > 0 => (format!("{} · {stale} old", tk.label()), pal.wait),
            None => (tk.label(), pal.fg_muted),
        };
        let label = egui::RichText::new(text).size(11.5).color(col);
        let b = match self.m.icons.uri("dialog-password") {
            Some(uri) => egui::Button::new((egui::Image::new(uri).fit_to_exact_size(vec2(14.0, 14.0)), label)),
            None => egui::Button::new(label),
        };
        let mut resp = ui.add(b.frame(false)).on_hover_text("The account every claude on this machine runs on. Click to switch it.");
        resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        if resp.clicked() {
            acts.push(Act::TokensRefresh);
        }
        if self.v.demo_ui.as_deref() == Some("chip") {
            self.v.demo_ui = None;
            egui::Popup::open_id(ui.ctx(), egui::Popup::default_response_id(&resp));
        }
        egui::Popup::menu(&resp).align(egui::RectAlign::TOP_END).show(|ui| {
            ui.set_min_width(230.0);
            ui.label(egui::RichText::new("WHOLE MACHINE").size(10.5).color(pal.header));
            let idle = self.m.switching.is_none();
            let now = &tk.machine;
            let mut rows: Vec<(Option<String>, String, bool)> = vec![(None, tk.login_entry(), *now == tokens::Machine::Login)];
            rows.extend(tk.list.iter().map(|k| (Some(k.name.clone()), format!("{} …{}", k.name, k.last6), *now == tokens::Machine::Token(k.name.clone()))));
            let mut in_use = None;
            for (name, text, on) in rows {
                let r = ui.add_enabled(idle, egui::RadioButton::new(on, text));
                if on {
                    in_use = Some(r.rect);
                }
                if r.clicked() && !on {
                    acts.push(Act::SwitchMachine(name));
                }
            }
            if let tokens::Machine::Other(_) = now {
                in_use = Some(ui.label(egui::RichText::new(tk.label()).size(12.0).color(pal.fg_dim)).rect);
            }
            if stale > 0 {
                ui.separator();
                let n = format!("Reopen {stale} tab{} on {}", if stale == 1 { "" } else { "s" }, tk.label());
                if ui.button(egui::RichText::new(n).color(pal.wait)).on_hover_text("Tabs started before the machine's account changed. Those Claude is working in are skipped.").clicked() {
                    acts.push(Act::ReopenStale);
                }
            }
            ui.separator();
            if ui.add_enabled(idle, egui::Button::new("Add token…")).on_disabled_hover_text("A token is still being tried").clicked() {
                self.v.add_dlg = Some(AddDlg::default());
            }
            mark_in_use(ui, in_use, pal.accent);
        });
    }

    /// Tab `i`'s sub tasks under its row (src/subtasks.rs): a line saying what runs and what is done (a click folds the
    /// rest), one row per task (a click shows it in place of the terminal), newest first, a nested agent under the
    /// agent that started it, and "N earlier" for the tasks of earlier requests (a click lists 10
    /// more of them, newest first). Lists the
    /// tasks running now and those of the latest request, unfolded while one runs; the selected tab also gets the line
    /// when only earlier ones are left.
    /// `icon_x`, `icon_bottom`: the tab's icon, where the connector starts. Returns the bottom of the last line, None
    /// when there is nothing to list.
    fn sub_rows(&self, ui: &mut egui::Ui, i: usize, icon_x: f32, icon_bottom: f32, selected: bool, acts: &mut Vec<Act>) -> Option<f32> {
        use crate::subtasks as st;
        let pal = self.m.pal;
        let id = self.m.tabs[i].id;
        let claude = self.m.claude_since(i);
        let (list, _) = self.m.sub_list(i)?;
        let (mut shown, earlier) = list.shown(claude);
        // the newest `more` of the earlier ones too, in their place
        let more = self.v.sub_more.get(&id).copied().unwrap_or(0).min(earlier);
        if more > 0 {
            let older: Vec<usize> = (0..list.tasks.len()).filter(|k| !shown.contains(k)).collect();
            shown.extend_from_slice(&older[older.len() - more..]);
            list.arrange(&mut shown, claude);
        }
        let left = earlier - more;
        if shown.is_empty() && (earlier == 0 || !selected) {
            return None;
        }
        let status: Vec<Status> = shown.iter().map(|&k| list.now(k, claude)).collect();
        let count = |s: Status| status.iter().filter(|&&x| x == s).count();
        let running = count(Status::Running);
        let open = !shown.is_empty() && self.v.sub_open.get(&id).copied().unwrap_or(running > 0);
        let x0 = icon_x + 14.0;
        let right = ui.max_rect().right() - 8.0;
        let width = ui.available_width();
        let mut mids = vec![];
        let small = |ui: &egui::Ui, t: &str, size: f32, c: Color32, max: f32| elided(ui, t, FontId::proportional(size), c, max.max(0.0));

        // what runs and what is done; a click folds the rest
        let (rect, resp) = ui.allocate_exact_size(vec2(width, SUB_HEAD_H), Sense::click());
        let mid = rect.center().y;
        if resp.hovered() {
            ui.painter().rect_filled(Rect::from_min_max(pos2(x0 - 6.0, rect.top() + 1.0), pos2(right, rect.bottom() - 1.0)), 6.0, Color32::from_white_alpha(10));
        }
        let mut parts = vec![];
        for (s, word) in [(Status::Running, "running"), (Status::Done, "done"), (Status::Failed, "failed"), (Status::Stopped, "stopped"), (Status::Lost, "ended with its claude")] {
            let n = count(s);
            if n > 0 {
                parts.push(format!("{n} {word}"));
            }
        }
        let head = if shown.is_empty() {
            format!("{earlier} earlier task{}", if earlier == 1 { "" } else { "s" })
        } else {
            format!("{} task{} · {}", shown.len(), if shown.len() == 1 { "" } else { "s" }, parts.join(" · "))
        };
        // the caret: ▸ folded, ▾ unfolded
        let c = pos2(x0 + 5.0, mid);
        let tri = if open { vec![c + vec2(-3.5, -2.0), c + vec2(3.5, -2.0), c + vec2(0.0, 2.5)] } else { vec![c + vec2(-2.0, -3.5), c + vec2(2.5, 0.0), c + vec2(-2.0, 3.5)] };
        ui.painter().add(egui::Shape::convex_polygon(tri, pal.fg_muted, Stroke::NONE));
        let hc = if running > 0 { pal.bg_work } else { pal.fg_muted };
        let g = small(ui, &head, 11.5, hc, right - x0 - 18.0);
        ui.painter().galley(pos2(x0 + 16.0, mid - g.size().y / 2.0), g, hc);
        let tip = if shown.is_empty() { "Show this session's earlier sub tasks" } else if open { "Fold the sub tasks" } else { "Show the sub tasks: subagents, background shells, monitors, workflows" };
        if resp.on_hover_text(tip).clicked() {
            acts.push(if shown.is_empty() { Act::SubMore(id, MORE) } else { Act::SubFold(id, !open) });
        }
        mids.push(mid);
        let mut bottom = rect.bottom();

        if open {
            for (n, &k) in shown.iter().enumerate() {
                let t = &list.tasks[k];
                let s = status[n];
                let depth = list.depth(k) as f32;
                let (rect, resp) = ui.allocate_exact_size(vec2(width, SUB_ROW_H), Sense::click());
                let mid = rect.center().y;
                let x = x0 + depth * 14.0;
                let p = ui.painter();
                let viewing = self.v.task_view.as_ref().is_some_and(|v| v.tab == id && v.tool_use == t.tool_use);
                let bg = Rect::from_min_max(pos2(x0 - 6.0, rect.top() + 1.0), pos2(right, rect.bottom() - 1.0));
                if viewing {
                    p.rect_filled(bg, 6.0, alpha(pal.accent, 0.20));
                } else if resp.hovered() {
                    p.rect_filled(bg, 6.0, Color32::from_white_alpha(10));
                }
                if depth > 0.0 {
                    // an elbow from the agent that started it
                    let px = x - 9.0;
                    p.line_segment([pos2(px, rect.top() - 2.0), pos2(px, mid)], Stroke::new(1.0, pal.guide));
                    p.line_segment([pos2(px, mid), pos2(x - 1.0, mid)], Stroke::new(1.0, pal.guide));
                }
                st::paint_status(p, pos2(x + 5.0, mid), s, &pal);
                let mut rx = right - 4.0;
                // an agent's tokens, and how long it ran
                let figures: Vec<String> = t.tokens.map(cs::tokens_short).into_iter().chain(st::duration(t, s)).collect();
                if !figures.is_empty() {
                    let g = small(ui, &figures.join(" · "), 11.0, pal.fg_dim, 120.0);
                    rx -= g.size().x;
                    ui.painter().galley(pos2(rx, mid - g.size().y / 2.0), g, pal.fg_dim);
                    rx -= 8.0;
                }
                let kg = small(ui, t.kind.label(), 10.5, pal.fg_dim, 60.0);
                let kx = x + 15.0;
                let kw = kg.size().x;
                ui.painter().galley(pos2(kx, mid - kg.size().y / 2.0 + 0.5), kg, pal.fg_dim);
                let tc = if s == Status::Running { pal.fg } else { pal.fg_muted };
                let tg = small(ui, &t.title, 12.5, tc, rx - (kx + kw + 6.0));
                ui.painter().galley(pos2(kx + kw + 6.0, mid - tg.size().y / 2.0), tg, tc);
                let resp = resp.on_hover_text(st::tip(t, s));
                if resp.clicked() {
                    acts.push(Act::Task(i, t.tool_use.clone()));
                }
                if depth == 0.0 {
                    mids.push(mid);
                }
                bottom = rect.bottom();
            }
            if earlier > 0 {
                let (rect, resp) = ui.allocate_exact_size(vec2(width, SUB_HEAD_H), Sense::click());
                let mid = rect.center().y;
                if resp.hovered() {
                    ui.painter().rect_filled(Rect::from_min_max(pos2(x0 - 6.0, rect.top() + 1.0), pos2(right, rect.bottom() - 1.0)), 6.0, Color32::from_white_alpha(10));
                }
                let label = match left {
                    0 => "Only the latest request's".to_string(),
                    n if n <= MORE => format!("{n} earlier"),
                    n => format!("{n} earlier · show {MORE} more"),
                };
                let g = small(ui, &label, 11.5, pal.accent, right - x0 - 18.0);
                ui.painter().galley(pos2(x0 + 16.0, mid - g.size().y / 2.0), g, pal.accent);
                let tip = if left == 0 { "List only the tasks running now and the latest request's" } else { "List earlier requests' tasks too, newest first" };
                if resp.on_hover_text(tip).clicked() {
                    acts.push(Act::SubMore(id, if left == 0 { 0 } else { more + MORE }));
                }
                mids.push(mid);
                bottom = rect.bottom();
            }
        }
        // from the tab's icon down to each line
        let p = ui.painter();
        let last = *mids.last()?;
        p.line_segment([pos2(icon_x, icon_bottom + 2.0), pos2(icon_x, last)], Stroke::new(1.0, pal.guide));
        for y in mids {
            p.line_segment([pos2(icon_x, y), pos2(x0 - 3.0, y)], Stroke::new(1.0, pal.guide));
        }
        ui.add_space(ROW_GAP);
        Some(bottom)
    }

    fn tree(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
        let pal = self.m.pal;
        // header: title + buttons; empty space drags the window (no title bar)
        let (hrect, hresp) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::click_and_drag());
        if hresp.drag_started() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        let title_x = if MAC { LIGHTS_W } else { 14.0 };
        ui.painter().text(pos2(hrect.left() + title_x, hrect.center().y), Align2::LEFT_CENTER, "CLAUDE SESSIONS", FontId::proportional(12.0), pal.header);
        let btn = |ui: &mut egui::Ui, r: Rect, label: &str, tip: &str| -> bool {
            let resp = ui.interact(r, egui::Id::unique(("tree-btn", label)), Sense::click()).on_hover_text(tip);
            if resp.hovered() {
                ui.painter().rect_filled(r, 6.0, Color32::from_white_alpha(18));
            }
            ui.painter().text(r.center(), Align2::CENTER_CENTER, label, FontId::proportional(16.0), pal.fg_muted);
            resp.clicked()
        };
        let b0 = Rect::from_center_size(pos2(hrect.right() - 84.0, hrect.center().y), vec2(28.0, 28.0));
        let b1 = Rect::from_center_size(pos2(hrect.right() - 52.0, hrect.center().y), vec2(28.0, 28.0));
        let b2 = Rect::from_center_size(pos2(hrect.right() - 20.0, hrect.center().y), vec2(28.0, 28.0));
        if btn(ui, b0, "«", &k("Hide tree (Ctrl+Shift+B)")) {
            acts.push(Act::ToggleTree);
        }
        if btn(ui, b1, "+", &k("New session (Ctrl+Shift+T)")) {
            acts.push(Act::NewDlg(None));
        }
        if btn(ui, b2, "⟳", "Refresh list") {
            acts.push(Act::Rescan);
        }
        // search
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            let te = egui::TextEdit::singleline(&mut self.v.search)
                .hint_text(k("Search sessions, folders, branches…  (Ctrl+Shift+K)"))
                .desired_width(ui.available_width() - 12.0)
                .margin(vec2(8.0, 5.0));
            let r = ui.add(te);
            if self.v.focus_search {
                r.request_focus();
                self.v.focus_search = false;
            }
            if r.has_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
                self.v.search.clear();
                r.surrender_focus();
            }
        });
        ui.add_space(6.0);

        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.set_max_width(ui.available_width()); // nothing may widen the tree past the panel
            ui.spacing_mut().item_spacing.y = 0.0;
            self.machine(ui, acts);
            self.divider(ui);
            let waiting = self.m.tabs.iter().filter(|t| t.state == State::Waiting).count();
            let badge = (waiting > 0).then(|| (format!("{waiting} waiting"), pal.wait));
            let (top, click, _) = self.section(ui, &format!("OPEN · {}", self.m.tabs.len()), badge, self.v.ui.folded[0], None);
            if click {
                self.v.toggle_fold(0);
            }
            let mut mids = vec![];
            let n = if self.v.ui.folded[0] { 0 } else { self.m.tabs.len() };
            for i in 0..n {
                let (kind, title, sub, ctx, status, selected, sid, cwd) = {
                    let cwd = self.m.tabs[i].cwd.clone();
                    let kind = self.m.kind(&cwd);
                    let t = &self.m.tabs[i];
                    let info = self.m.info(&t.session);
                    let branch = info.and_then(|s| s.branch.clone()).map(|b| format!(" · {b}")).unwrap_or_default();
                    let status = match t.state {
                        State::Running => Some(("Running".to_string(), pal.run, Tag::Pill)),
                        State::Waiting => Some(("Waiting".to_string(), pal.wait, Tag::Pill)),
                        State::Background if t.bg.is_empty() => Some(("Scheduled".to_string(), pal.bg_work, Tag::Pill)),
                        State::Background => Some((format!("Background · {}", t.bg.len()), pal.bg_work, Tag::Pill)),
                        State::Idle => None, // nothing to say: less text
                    };
                    (kind, self.m.tab_title(t), format!("{}{branch}", cs::tilde(&cwd)), info.filter(|s| s.ctx > 0).map(|s| (s.ctx, s.window)), status,
                     self.v.sel == Some(i), t.session.clone(), cwd)
                };
                let jobs = match self.m.tabs[i].jobs() {
                    0 => None,
                    1 => Some("1 job".to_string()),
                    n => Some(format!("{n} jobs")),
                };
                let chip = (i < 9).then(|| k(&format!("Alt {}", i + 1)));
                let key = sid.clone().unwrap_or_else(|| format!("tab-{}", self.m.tabs[i].id));
                let icon = self.m.icons.for_session(&key, &cwd, &title);
                let d = RowData { kind, icon, title: &title, sub, top_right: status, jobs, ctx, chip, del: None, size: None, selected, dim: false };
                // the selected tab's card goes under its row and details, painted once their height is known
                let card = ui.painter().add(egui::Shape::Noop);
                let (resp, mid, _) = self.row(ui, &d);
                let row_rect = resp.rect;
                if selected {
                    self.v.demo_row = Some(row_rect.center());
                }
                let blink = self.m.tabs[i].attention && (term::clock() * 2.0) as i64 % 2 == 0;
                let stub = if selected { pal.accent } else if self.m.tabs[i].state == State::Waiting && (blink || !self.m.tabs[i].attention) { pal.wait } else { pal.guide };
                mids.push((mid, stub));
                if resp.clicked() {
                    acts.push(Act::Select(i));
                }
                let resp = if self.m.tabs[i].bg.is_empty() {
                    resp
                } else {
                    let lines: Vec<String> = self.m.tabs[i].bg.iter().map(|b| format!("{}: {}", b.kind, b.what)).collect();
                    resp.on_hover_text(format!("Running in the background:\n{}", lines.join("\n")))
                };
                let pinned = self.m.icons.pinned(&key).is_some();
                resp.context_menu(|ui| {
                    if ui.button("Change icon…").clicked() {
                        acts.push(Act::PickIcon(key.clone(), title.clone(), cwd.clone()));
                    }
                    if pinned && ui.button("Remove custom icon").clicked() {
                        acts.push(Act::Unpin(key.clone()));
                    }
                    ui.separator();
                    self.token_menu(ui, i, acts);
                    ui.separator();
                    if ui.button(if MAC { "Show in Finder" } else { "Open folder in file manager" }).clicked() {
                        acts.push(Act::OpenDir(cwd.clone()));
                    }
                    if ui.button("Close terminal").clicked() {
                        acts.push(Act::Close(i));
                    }
                    if sid.as_ref().is_some_and(|id| self.m.sessions.iter().any(|s| &s.id == id)) {
                        ui.separator();
                        if ui.button(egui::RichText::new("Close and delete session…").color(pal.danger)).clicked() {
                            acts.push(Act::CloseDelete(i));
                        }
                    }
                });
                let icon_x = row_rect.left() + ROW_X + ICON / 2.0 + 2.0;
                let sub_bottom = self.sub_rows(ui, i, icon_x, row_rect.center().y + ICON / 2.0, selected, acts);
                if selected {
                    let mut bg = row_bg(row_rect);
                    if let Some(b) = sub_bottom {
                        bg.max.y = bg.max.y.max(b + 2.0);
                    }
                    let bottom = self.details(ui, i, bg, acts);
                    let r = Rect::from_min_max(bg.min, pos2(bg.right(), bottom));
                    let stroke = Stroke::new(1.0, alpha(pal.accent, 0.65));
                    ui.painter().set(card, egui::epaint::RectShape::new(r, 8.0, alpha(pal.accent, 0.12), stroke, egui::StrokeKind::Inside));
                }
            }
            self.connectors(ui, top, &mids);
            if self.m.tabs.iter().any(|t| t.attention) {
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
            }

            // recent sessions not open here
            let q: Vec<String> = cs::fold(&self.v.search).split_whitespace().map(String::from).collect();
            let open_ids: Vec<String> = self.m.tabs.iter().filter_map(|t| t.session.clone()).collect();
            let list: Vec<Info> = self
                .m.sessions
                .iter()
                .filter(|s| !open_ids.contains(&s.id))
                .filter(|s| {
                    if q.is_empty() {
                        return true;
                    }
                    let hay = cs::fold(&format!(
                        "{} {} {} {}",
                        cs::title(s),
                        cs::tilde(s.cwd.as_deref().unwrap_or("")),
                        s.branch.as_deref().unwrap_or(""),
                        s.last_prompt.as_deref().unwrap_or("")
                    ));
                    q.iter().all(|t| hay.contains(t.as_str()))
                })
                .take(200)
                .cloned()
                .collect();
            self.divider(ui);
            let (top, click, cleanup) = self.section(ui, &format!("RECENT · {}", list.len()), None, self.v.ui.folded[1], Some("Clean up…"));
            if click {
                self.v.toggle_fold(1);
            }
            if cleanup {
                acts.push(Act::Cleanup);
            }
            let list: Vec<Info> = if self.v.ui.folded[1] { vec![] } else { list };
            let now = jiff::Timestamp::now().as_second();
            let mut mids = vec![];
            for s in &list {
                let cwd = s.cwd.clone().unwrap_or_default();
                let kind = self.m.kind(&cwd);
                let branch = s.branch.clone().map(|b| format!(" · {b}")).unwrap_or_default();
                let elsewhere = self.m.elsewhere.contains_key(&s.path);
                let top_right = if elsewhere {
                    Some(("open".to_string(), pal.run, Tag::Dot))
                } else {
                    Some((cs::ago(&s.last_ts, now), pal.fg_dim, Tag::Plain))
                };
                let title = cs::title(s);
                // context only when it matters (≥200k): less text in the list
                let ctx = (cs::ctx_level(s.ctx, s.window) > 0).then_some((s.ctx, s.window));
                let icon = self.m.icons.for_session(&s.id, &cwd, &title);
                // a claude running it elsewhere would go on writing to it: no Delete then
                let del = (!elsewhere).then_some(s.id.as_str());
                // the big ones (a long session is hundreds of MB): what Clean up would free
                let size = (s.size >= 50_000_000).then_some(s.size);
                let d = RowData { kind, icon, title: &title, sub: format!("{}{branch}", cs::tilde(&cwd)), top_right, jobs: None, ctx, chip: None, del, size, selected: false, dim: true };
                let (resp, mid, delete) = self.row(ui, &d);
                if delete {
                    acts.push(Act::Delete(s.id.clone()));
                }
                mids.push((mid, pal.guide));
                let resp = resp.on_hover_text(s.last_prompt.clone().unwrap_or_default());
                if resp.clicked() {
                    if elsewhere && self.v.confirm.as_deref() != Some(&s.id) {
                        self.v.confirm = Some(s.id.clone());
                        let pid = self.m.elsewhere[&s.path];
                        self.v.toast(format!("This session is open in another window (pid {pid}). Click again to open it anyway."), ui.ctx());
                    } else {
                        self.v.confirm = None;
                        acts.push(Act::Open(cwd.clone(), Some(s.id.clone())));
                    }
                }
                let pinned = self.m.icons.pinned(&s.id).is_some();
                resp.context_menu(|ui| {
                    if ui.button("Change icon…").clicked() {
                        acts.push(Act::PickIcon(s.id.clone(), title.clone(), cwd.clone()));
                    }
                    if pinned && ui.button("Remove custom icon").clicked() {
                        acts.push(Act::Unpin(s.id.clone()));
                    }
                    ui.separator();
                    if ui.button("New session in this folder").clicked() {
                        acts.push(Act::Open(cwd.clone(), None));
                    }
                    if ui.button(if MAC { "Show in Finder" } else { "Open folder in file manager" }).clicked() {
                        acts.push(Act::OpenDir(cwd.clone()));
                    }
                    if del.is_some() {
                        ui.separator();
                        if ui.button(egui::RichText::new("Delete session…").color(pal.danger)).clicked() {
                            acts.push(Act::Delete(s.id.clone()));
                        }
                    }
                });
            }
            self.connectors(ui, top, &mids);
            ui.add_space(12.0);
        });
    }
}

/// room left of the tree title / above the rail for the traffic lights
const LIGHTS_W: f32 = 78.0;
const LIGHTS_H: f32 = 28.0;

/// The tool windows: icon, name, tooltip.
const TOOLS: [(Tool, Glyph, &str, &str); 2] = [
    (Tool::Terminal, Glyph::Terminal, "Terminal", "The session's own shells, in the folder Claude works in (Ctrl+`)"),
    (Tool::Git, Glyph::Commit, "Git", "Log, diff and commit of the repo Claude works in (Ctrl+Shift+G)"),
];

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, shot: Option<PathBuf>) -> Self {
        // the terminal looks like the user's Konsole: same color scheme and font (Claude's dark-ansi theme uses its 16 colors)
        let konsole = term::KonsoleLook::load().or_else(term::KonsoleLook::load_ghostty);
        #[cfg(target_os = "macos")]
        if let Some(w) = cc.winit_window() {
            use winit::platform::macos::{OptionAsAlt, WindowExtMacOS as _};
            // ⌥ as Meta for the shell and Claude (⌥B/⌥F by word, ⌥D, ⌥.) instead of typing ∫ ƒ ∂ ≥: which ⌥ as in
            // Ghostty's macos-option-as-alt, the left one when it doesn't say; the other ⌥ still types them
            w.set_option_as_alt(match term::ghostty_option_as_alt().as_deref() {
                Some("false") => OptionAsAlt::None,
                Some("right") => OptionAsAlt::OnlyRight,
                Some("true") => OptionAsAlt::Both,
                _ => OptionAsAlt::OnlyLeft,
            });
        }
        theme::install_fonts(&cc.egui_ctx, konsole.as_ref().and_then(|k| k.font.as_deref()));
        egui_extras::install_image_loaders(&cc.egui_ctx);
        theme::apply(&cc.egui_ctx, &Palette::default());
        let demo = shot.is_some() || std::env::var_os("CSA_DEMO").is_some();
        let real_tasks = std::env::var("CSA_TASKS").as_deref() == Ok("real");
        let ui = std::fs::read(ui_file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let mut app = Self {
            m: Model::new(&cc.egui_ctx, konsole.as_ref(), Outside::user(demo), demo, real_tasks),
            v: View::new(ui, (!demo).then(ui_file), demo),
            shot: shot.map(|path| Shot { path, frame: 0, requested: false }),
        };
        app.rescan();
        if let Some(m) = app.m.icons.migrated.take() {
            app.v.toast = Some((m, term::clock()));
        }
        if demo {
            app.v.ui = UiPrefs {
                git: gitui::Cols::default(),
                drafts: HashMap::new(),
                patch_dir: None,
                tool_w: std::env::var("CSA_TOOL_W").ok().and_then(|v| v.parse().ok()).unwrap_or(0.0),
                git_share: 0.0,
                tree_hidden: std::env::var("CSA_TREE").as_deref() == Ok("hidden"),
                machine_folded: std::env::var("CSA_MACHINE").as_deref() == Ok("folded"),
                // CSA_FOLD=open,recent folds those sections
                folded: ["open", "recent"].map(|n| std::env::var("CSA_FOLD").is_ok_and(|v| v.split(',').any(|x| x == n))),
            };
            // CSA_PROCS=cpu or mem opens the process list
            app.v.demo_ui = std::env::var("CSA_TOKEN_UI").ok();
            if app.v.demo_ui.as_deref() == Some("add") {
                app.v.add_dlg = Some(AddDlg { name: "personal".into(), token: "fake-oat-demo".into() });
            }
            app.v.procs = match std::env::var("CSA_PROCS").as_deref() {
                Ok("cpu") => Some(Sort::Cpu),
                Ok("mem" | "ram") => Some(Sort::Mem),
                _ => None,
            };
        }
        #[cfg(target_os = "macos")]
        quit_guard::install(&cc.egui_ctx);
        if !demo && std::env::var_os("CSA_OPEN").is_none() {
            crate::notify::init(&cc.egui_ctx);
            crate::tray::set_window(Some(&cc.egui_ctx));
        }
        if demo {
            app.demo_tabs(&cc.egui_ctx);
            // screenshots of a sub task in place of the terminal: CSA_TASK=N (the Nth task listed under the selected
            // demo tab, from 0; CSA_SEL); CSA_TASK_OPEN=1 shows its last step in the View more popup
            app.m.demo_task = std::env::var("CSA_TASK").ok().and_then(|v| v.parse::<usize>().ok());
            // CSA_SUB_MORE=N: the selected demo tab's sub tasks unfolded, with N of its earlier ones
            if let (Some(n), Some(t)) = (std::env::var("CSA_SUB_MORE").ok().and_then(|v| v.parse::<usize>().ok()), app.v.sel.and_then(|i| app.m.tabs.get(i))) {
                let id = t.id;
                app.v.sub_open.insert(id, true);
                if n > 0 {
                    app.v.sub_more.insert(id, n);
                }
            }
            // screenshots of the session log: CSA_LOG=1 (the selected demo tab's real session file, read only; CSA_SEL);
            // CSA_LOG_OPEN=1 shows its last row in the View more popup
            if std::env::var_os("CSA_LOG").is_some() && !app.m.tabs.is_empty() {
                let i = app.v.sel.unwrap_or(0);
                app.v.sel = Some(i);
                app.v.open_log(&app.m, i, &cc.egui_ctx);
            }
            // screenshots of a .md file clicked in Claude's terminal: CSA_PAGE=its path as written there
            if let (Ok(name), Some(t)) = (std::env::var("CSA_PAGE"), app.v.sel.and_then(|s| app.m.tabs.get(s))) {
                let id = t.id;
                app.apply(&cc.egui_ctx, vec![Act::Page(id, name, None)]);
            }
            // screenshots of the tool window: CSA_TOOL=terminal|git|both, CSA_SPLIT=N (N more shells: right, down, right…), CSA_TOOL_MAX=1
            let tools = match std::env::var("CSA_TOOL").as_deref() {
                Ok("terminal") => &[Tool::Terminal][..],
                Ok("git") => &[Tool::Git],
                Ok("both") => &[Tool::Git, Tool::Terminal],
                _ => &[],
            };
            if let Some(id) = app.v.sel.and_then(|s| app.m.tabs.get(s)).map(|t| t.id).filter(|_| !tools.is_empty()) {
                app.apply(&cc.egui_ctx, tools.iter().map(|&t| Act::Tool(id, t, true)).collect());
                for n in 0..std::env::var("CSA_SPLIT").ok().and_then(|v| v.parse::<usize>().ok()).unwrap_or(0) {
                    let last = app.m.tabs.iter().find(|t| t.id == id).and_then(|t| t.shells.focused()).map(|p| p.id);
                    app.apply(&cc.egui_ctx, last.map(|p| Act::ShellSplit(p, n % 2 == 1)).into_iter().collect());
                }
                // CSA_REPO=path: the Git window's repo; CSA_GIT=local: its Local Changes; CSA_DIFF=1: the first file's diff,
                // =page: drawn, if it is a .md file
                if let (Ok(r), Some(t)) = (std::env::var("CSA_REPO"), app.m.tabs.iter_mut().find(|t| t.id == id)) {
                    app.v.git.insert(r.clone(), GitView::on(std::env::var("CSA_GIT").as_deref() == Ok("local"), std::env::var_os("CSA_DIFF").is_some()));
                    if std::env::var("CSA_DIFF").as_deref() == Ok("page") {
                        let of = git::DiffOf::Local { file: git::File { path: String::new(), old: None, change: git::Change::Modified, lines: None } };
                        let mut d = DiffView::new(r.clone(), of);
                        d.page = true;
                        app.v.beside.insert(id, Beside::new(What::Diff(d)));
                    }
                    t.git_pick = Some(r.clone());
                    // CSA_PATCH="hash hash": these commits picked, CSA_PATCH_ASK=1: with the Create Patch dialog
                    if let Ok(list) = std::env::var("CSA_PATCH") {
                        let list: Vec<String> = list.split_whitespace().map(str::to_string).collect();
                        app.v.git.insert(r.clone(), GitView::picking(&list));
                        if std::env::var_os("CSA_PATCH_ASK").is_some() {
                            app.apply(&cc.egui_ctx, vec![Act::PatchAsk(r, git::PatchOf::Commits(list), "demo".into())]);
                        }
                    }
                }
                if std::env::var_os("CSA_TOOL_MAX").is_some() {
                    app.apply(&cc.egui_ctx, vec![Act::ToolMax(id, tools[0])]);
                }
            }
            if let (Ok(q), Some(t)) = (std::env::var("CSA_PICK"), app.m.tabs.first()) {
                let title = app.m.tab_title(t);
                let mut pick = IconPick::new("demo".into(), title, t.cwd.clone(), q);
                // CSA_PICK_TAB=all: its All icons tab; CSA_PICK_CAT=apps|folders|devices|files|status, one category
                pick.all_tab = std::env::var("CSA_PICK_TAB").as_deref() == Ok("all");
                if pick.all_tab {
                    let mut all = crate::icon_grid::AllTab::new(&cc.egui_ctx);
                    let cat = std::env::var("CSA_PICK_CAT").unwrap_or_default();
                    all.cat = crate::icon_grid::Cat::ALL.into_iter().find(|c| c.label().to_lowercase().starts_with(&cat.to_lowercase()) && !cat.is_empty());
                    pick.all = Some(all);
                }
                app.v.icon_pick = Some(pick);
            }
            // screenshots of the New session dialog: CSA_NEW="~/Pro" (what is typed in its field),
            // CSA_NEW_SEL=N (the row picked with ↑↓, from 0)
            if let Ok(typed) = std::env::var("CSA_NEW") {
                let dirs: Vec<String> = ["~/android.repo/blood-sugar", "~/Projects/claude-sessions", "~/Desktop/DE/linux_distro"].map(String::from).into();
                let shown = cs::folders::suggestions(&typed, &dirs, &cs::home());
                let sel = std::env::var("CSA_NEW_SEL").ok().and_then(|v| v.parse().ok());
                app.v.new_dlg = Some(NewDlg { path: typed.clone(), dirs, shown, shown_for: Some(typed), sel, cursor_end: true, browse: None });
            }
            // screenshots of the confirmations: CSA_ASK=quit, close (the first tab), delete (the first recent session;
            // a demo never deletes), close-delete (the same, as the first tab's), kill or force (a made-up process of the
            // second tab; nothing is sent without a click). CSA_CLEANUP=sessions|trash: the Clean up dialog (a made-up
            // trash), CSA_UNDO=1: the Undo after a delete.
            if let Ok(tab) = std::env::var("CSA_CLEANUP") {
                let trash = app.m.sessions.iter().take(3).enumerate().map(|(i, s)| cs::trash::Entry {
                    id: s.id.clone(),
                    title: cs::title(s),
                    cwd: s.cwd.clone().unwrap_or_default(),
                    size: s.size,
                    deleted: jiff::Timestamp::now().as_second() as u64 - 3600 * (i as u64 * 20 + 2),
                    ..Default::default()
                });
                let mut c = app.cleanup_for();
                c.trash = trash.collect();
                c.trash_tab = tab == "trash";
                c.picked = app.m.sessions.iter().filter(|s| s.prompts <= 1).map(|s| s.id.clone()).collect();
                app.v.cleanup = Some(c);
            }
            if std::env::var_os("CSA_UNDO").is_some() {
                let e = app.m.sessions.first().map(|s| cs::trash::Entry { id: s.id.clone(), title: cs::title(s), ..Default::default() });
                app.v.undo = Some((e.into_iter().collect(), 0.0));
            }
            let ask = std::env::var("CSA_ASK");
            match ask.as_deref() {
                Ok("quit") => app.v.quit_ask = true,
                Ok("close") => app.v.close_ask = app.m.tabs.first().map(|t| t.id),
                Ok("delete") => app.v.delete_ask = app.m.sessions.first().map(|s| DeleteAsk { id: s.id.clone(), tab: None }),
                Ok("close-delete") => {
                    app.v.delete_ask = app.m.tabs.first().and_then(|t| Some(DeleteAsk { id: app.m.sessions.first()?.id.clone(), tab: Some(t.id) }))
                }
                Ok("kill" | "force") => {
                    let p = crate::sysmon::Proc {
                        pid: 48213,
                        name: "python3".into(),
                        args: "train.py --epochs 40".into(),
                        mine: true,
                        ancestors: app.m.tabs.get(1).map(|t| vec![t.term.pid]).unwrap_or_default(),
                        ..Default::default()
                    };
                    app.v.kill_ask = Some(KillAsk { p, force: ask.as_deref() == Ok("force") });
                }
                _ => {}
            }
        } else if let Some((dir, id)) = std::env::var("CSA_OPEN").ok().as_deref().and_then(|v| v.split_once('|')) {
            // testing aid: open just this session (DIR|ID; empty ID = new session), tabs.json untouched
            let resume = (!id.is_empty()).then(|| id.to_string());
            app.m.demo = true; // before open(): it saves tabs.json, which a test must not touch
            app.open(&cc.egui_ctx, dir.to_string(), resume, true);
        } else {
            *app.m.keeper.get() = crate::ptyd::client();
            let saved: Vec<Saved> = std::fs::read(state_file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
            // the sessions the app before left running (a restart for an update, a crash) come back as they were;
            // the other saved tabs are resumed as before
            let mut kept = app.m.keeper.get().and_then(|k| k.adopt().map_err(|e| eprintln!("claude-sessions: adopting sessions: {e}")).ok()).unwrap_or_default();
            app.m.next_id = kept.iter().map(|a| a.tab).chain(saved.iter().map(|s| s.tab)).max().unwrap_or(0) + 1;
            let shell_sids: Vec<u64> = saved.iter().flat_map(|s| s.window.shells.sids()).collect();
            for mut s in saved {
                if let Some(i) = s.sid.and_then(|sid| kept.iter().position(|a| a.sid == sid)) {
                    let a = kept.remove(i);
                    // a fresh "New session" tab (Claude never started): drop its shell instead of bringing
                    // it back — it would show every launch, only to be closed by hand
                    if s.session.is_none() && !s.seen && s.window.shells.is_empty() {
                        if let Some(k) = *app.m.keeper.get() {
                            k.close(a.sid);
                        }
                        continue;
                    }
                    app.take_back(&cc.egui_ctx, a, Some(s), &mut kept);
                } else if s.session.is_some() && Path::new(&s.cwd).is_dir() {
                    let (window, n) = (std::mem::take(&mut s.window), app.m.tabs.len());
                    app.open_as(&cc.egui_ctx, s.cwd, s.session, false, s.account);
                    if app.m.tabs.len() > n {
                        // its shells may have outlived its claude's
                        app.window_back(&cc.egui_ctx, n, window, &mut kept);
                    }
                }
            }
            // a shell whose tab didn't come back has no place
            kept.retain(|a| {
                let shell = shell_sids.contains(&a.sid);
                if shell && let Some(k) = *app.m.keeper.get() {
                    k.close(a.sid);
                }
                !shell
            });
            for a in kept {
                app.take_back(&cc.egui_ctx, a, None, &mut vec![]); // opened just before a crash, not saved yet
            }
            crate::ptyd::clear_snapshots();
            let taken: Vec<u64> = app.m.tabs.iter().filter(|t| t.sid.is_some()).map(|t| t.id).collect();
            app.m.tail = Tail::kept(!taken.is_empty());
            app.m.backlog_only = Some(taken);
            if !app.m.tabs.is_empty() {
                app.v.sel = Some(0);
                app.save_tabs();
            }
        }
        app
    }
}

/// used of total, %
fn share(used: u64, total: u64) -> f32 {
    if total == 0 { 0.0 } else { (used as f64 / total as f64 * 100.0) as f32 }
}

/// a load's color: calm, getting busy (60%), near the limit (85%)
fn load_color(pal: &Palette, pct: f32) -> Color32 {
    if pct >= 85.0 {
        pal.danger
    } else if pct >= 60.0 {
        pal.wait
    } else {
        pal.accent
    }
}

/// a temperature's color: normal, warm (80°C), hot (90°C)
fn temp_color(pal: &Palette, c: f32) -> Color32 {
    if c >= 90.0 {
        pal.danger
    } else if c >= 80.0 {
        pal.wait
    } else {
        pal.fg_muted
    }
}

/// Bytes as "0.4 MB", "216 MB"
fn mb(bytes: u64) -> String {
    let m = bytes as f64 / 1e6;
    if m < 10.0 { format!("{m:.1} MB") } else { format!("{m:.0} MB") }
}

fn elided(ui: &egui::Ui, text: &str, font: FontId, color: Color32, max_w: f32) -> Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::single_section(text.to_string(), egui::TextFormat::simple(font, color));
    job.wrap.max_width = max_w.max(10.0);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    job.wrap.overflow_character = Some('…');
    ui.fonts_mut(|f| f.layout_job(job))
}

/// A row of the Clean up dialog: a check box (`on`; None: none, for a session that can't be picked or the trash's
/// rows), the title, under it `sub`, and `right` at its right. A click anywhere on it toggles the box.
fn pick_row(ui: &mut egui::Ui, pal: &Palette, on: Option<bool>, title: &str, sub: &str, right: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 46.0), if on.is_some() { Sense::click() } else { Sense::hover() });
    let resp = resp.on_hover_cursor(if on.is_some() { egui::CursorIcon::PointingHand } else { egui::CursorIcon::Default });
    let p = ui.painter();
    if resp.hovered() {
        p.rect_filled(rect.shrink2(vec2(0.0, 2.0)), 6.0, Color32::from_white_alpha(8));
    }
    let mut x = rect.left() + 8.0;
    if let Some(on) = on {
        let b = Rect::from_center_size(pos2(x + 8.0, rect.center().y), vec2(16.0, 16.0));
        if on {
            p.rect_filled(b, 4.0, pal.accent);
            p.line(vec![b.left_center() + vec2(3.5, 0.5), b.center_bottom() + vec2(-1.0, -4.0), b.right_top() + vec2(-3.5, 4.0)], Stroke::new(2.0, Color32::WHITE));
        } else {
            p.rect_stroke(b, 4.0, Stroke::new(1.2, pal.fg_dim), egui::StrokeKind::Inside);
        }
        x += 28.0;
    }
    let rg = elided(ui, right, FontId::proportional(12.0), pal.fg_dim, 200.0);
    let rw = if right.is_empty() { 96.0 } else { rg.size().x + 16.0 };
    p.galley(pos2(rect.right() - 8.0 - rg.size().x, rect.center().y - rg.size().y / 2.0), rg, pal.fg_dim);
    let w = rect.right() - rw - x;
    let tcol = if on == Some(false) || on.is_none() { pal.fg } else { pal.fg_strong };
    let tg = elided(ui, title, FontId::proportional(13.5), tcol, w);
    p.galley(pos2(x, rect.top() + 6.0), tg, tcol);
    let sg = elided(ui, sub, FontId::proportional(12.0), pal.fg_dim, w);
    p.galley(pos2(x, rect.top() + 25.0), sg, pal.fg_dim);
    resp
}

/// What Enter (and Space) does in a `confirm`.
pub(super) enum Enter {
    Confirms,
    /// keeps things as they are
    Cancels,
    /// it comes up by itself, maybe while the person is typing to Claude
    Nothing,
}

/// A confirmation: title, body, a muted hint, then Cancel and the action. Some(true) = confirmed, Some(false) =
/// cancelled (Cancel, Esc, a click outside), None = still open.
#[allow(clippy::too_many_arguments)]
pub(super) fn confirm(ctx: &egui::Context, pal: &Palette, id: &str, title: &str, body: &str, hint: &str, action: &str, enter: Enter) -> Option<bool> {
    let mut answer = None;
    let resp = egui::Modal::new(egui::Id::unique(("confirm", id))).show(ctx, |ui| {
        ui.set_width(420.0);
        let head = ui.add(egui::Label::new(egui::RichText::new(title).size(15.0).color(pal.fg_strong)).sense(Sense::focusable_noninteractive()));
        ui.add_space(4.0);
        ui.label(egui::RichText::new(body).color(pal.fg));
        ui.label(egui::RichText::new(hint).size(12.0).color(pal.fg_muted));
        ui.add_space(10.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let go = ui.add(cta(ui, pal, action).min_size(vec2(72.0, 26.0)));
            let cancel = ui.add(plain(pal, "Cancel").min_size(vec2(72.0, 26.0)));
            // something in it holds the keyboard focus: the terminal under the dialog gets no keys
            match enter {
                Enter::Confirms => go.request_focus(),
                Enter::Cancels => cancel.request_focus(),
                // until Tab goes to a button
                Enter::Nothing if go.has_focus() || cancel.has_focus() || head.has_focus() => {}
                Enter::Nothing => head.request_focus(),
            }
            if go.clicked() {
                answer = Some(true);
            }
            if cancel.clicked() {
                answer = Some(false);
            }
        });
    });
    if answer.is_none() && resp.should_close() {
        answer = Some(false);
    }
    answer
}

/// "claude-opus-5-5" → "Opus 5.5", "claude-sonnet-5-20261101" → "Sonnet 5"
fn model_name(id: &str) -> String {
    let parts: Vec<&str> = id.trim_start_matches("claude-").split('-').collect();
    let name: Vec<String> = parts.iter().take_while(|p| !p.chars().all(|c| c.is_ascii_digit())).map(|w| {
        let mut c = w.chars();
        c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
    }).collect();
    let ver: Vec<&str> = parts.iter().skip(name.len()).filter(|p| p.len() <= 2 && p.chars().all(|c| c.is_ascii_digit())).copied().collect();
    format!("{} {}", name.join(" "), ver.join(".")).trim().to_string()
}

fn kind_color(k: Kind) -> Color32 {
    match k {
        Kind::Rust => theme::hex(0xe0896b),
        Kind::Android => theme::hex(0x3fb27f),
        Kind::Web => theme::hex(0x3d8bfd),
        Kind::Home => theme::hex(0x8e9aa6),
        Kind::Folder => theme::hex(0x5294e2),
    }
}

fn paint_icon(p: &egui::Painter, r: Rect, k: Kind, dim: bool) {
    let bg = kind_color(k);
    p.rect_filled(r, 7.0, if dim { bg.gamma_multiply(0.72) } else { bg });
    let s = Stroke::new(1.8, Color32::WHITE);
    let c = r.center();
    let u = r.width() / 24.0;
    let at = |x: f32, y: f32| pos2(r.left() + x * u, r.top() + y * u);
    match k {
        Kind::Home => {
            p.line(vec![at(5.0, 12.0), at(12.0, 5.5), at(19.0, 12.0)], s);
            p.line(vec![at(7.0, 10.5), at(7.0, 18.5), at(17.0, 18.5), at(17.0, 10.5)], s);
        }
        Kind::Rust => {
            p.circle_stroke(c, 3.2 * u, s);
            for k in 0..8 {
                let a = k as f32 * std::f32::consts::TAU / 8.0;
                let d = vec2(a.cos(), a.sin());
                p.line_segment([c + d * 5.6 * u, c + d * 8.4 * u], s);
            }
        }
        Kind::Android => {
            let pts: Vec<_> = (0..=16).map(|k| {
                let a = std::f32::consts::PI * (1.0 + k as f32 / 16.0);
                at(12.0 + 7.0 * a.cos(), 16.0 + 7.0 * a.sin())
            }).collect();
            let mut head = pts.clone();
            head.push(at(5.0, 16.0));
            p.line(head, s);
            p.line_segment([at(8.0, 9.0), at(6.4, 6.4)], s);
            p.line_segment([at(16.0, 9.0), at(17.6, 6.4)], s);
        }
        Kind::Web => {
            p.line(vec![at(9.0, 7.0), at(4.5, 12.0), at(9.0, 17.0)], s);
            p.line(vec![at(15.0, 7.0), at(19.5, 12.0), at(15.0, 17.0)], s);
        }
        Kind::Folder => {
            p.line(vec![at(4.5, 7.0), at(10.0, 7.0), at(11.5, 9.0), at(19.5, 9.0), at(19.5, 17.5), at(4.5, 17.5), at(4.5, 7.0)], s);
        }
    }
}

/// A trash can (the Delete button of a recent session), drawn in a 24-unit grid like paint_icon
fn paint_trash(p: &egui::Painter, r: Rect, col: Color32) {
    let u = r.width() / 24.0;
    let at = |x: f32, y: f32| pos2(r.left() + x * u, r.top() + y * u);
    let s = Stroke::new(1.5, col);
    p.line_segment([at(6.0, 8.0), at(18.0, 8.0)], s);
    p.line(vec![at(10.0, 8.0), at(10.5, 6.0), at(13.5, 6.0), at(14.0, 8.0)], s);
    p.line(vec![at(7.5, 8.0), at(8.5, 18.5), at(15.5, 18.5), at(16.5, 8.0)], s);
    p.line_segment([at(10.6, 11.0), at(10.9, 16.0)], s);
    p.line_segment([at(13.4, 11.0), at(13.1, 16.0)], s);
}

/// A row's box (hover, selection) inside its allocated rect
fn row_bg(rect: Rect) -> Rect {
    Rect::from_min_max(pos2(rect.left() + ROW_X - 7.0, rect.top() + 2.0), pos2(rect.right() - 8.0, rect.bottom() - 2.0))
}

/// How a row's top-right text is drawn
#[derive(Clone, Copy, PartialEq)]
enum Tag {
    /// muted text (the time of a recent session)
    Plain,
    /// text after a dot in its color
    Dot,
    /// a pill: text in its color on a faint fill of it, in a rounded border
    Pill,
}

struct RowData<'a> {
    kind: Kind,
    /// Papirus icon (file:// URI); the vector fallback is drawn without it
    icon: Option<String>,
    title: &'a str,
    sub: String,
    /// line 1, right: status ("Running" pill, "Waiting" with a dot) or the time for recent sessions
    top_right: Option<(String, Color32, Tag)>,
    /// line 1, left of the status: background jobs still running ("1 job")
    jobs: Option<String>,
    /// line 2, right: context size when worth showing
    /// context tokens and the session's auto-compact window
    ctx: Option<(u64, u64)>,
    /// shown on hover only (Alt+N)
    chip: Option<String>,
    /// a recent session's id: a Delete button on hover
    del: Option<&'a str>,
    /// line 2, right: the transcript's size, bytes, when big enough to matter
    size: Option<u64>,
    selected: bool,
    dim: bool,
}

impl App {
    /// While a tab's claude starts (seconds for a long session), a spinner line where its output will begin,
    /// as a Node CLI shows while it works, instead of an empty black terminal. Keys typed meanwhile still go
    /// to the terminal; the line goes as soon as anything is drawn.
    fn loading(&self, ui: &egui::Ui, rect: Rect, t: &Tab, font: &FontId) {
        const DOTS: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
        let now = term::clock();
        let p = ui.painter_at(rect);
        // over the whole terminal: the cursor block isn't drawn at the line's start
        p.rect_filled(rect, 0.0, self.m.tpal.bg);
        let what = match &t.session {
            _ if t.reopening.is_some() => {
                let to = t.reopening.as_ref().map_or(String::new(), |r| tokens::label_of(&r.account, &self.m.tokens));
                format!("Reopening {} on {to}", self.m.tab_title(t))
            }
            Some(_) => format!("Resuming {}", self.m.tab_title(t)),
            None => "Starting Claude Code".to_string(),
        };
        let mut details = vec![cs::tilde(&t.cwd)];
        if let Some(i) = self.m.info(&t.session).filter(|i| i.ctx > 0) {
            details.push(format!("{}k tokens", (i.ctx + 500) / 1000));
        }
        let secs = (now - t.opened).max(0.0);
        if secs >= 1.0 {
            details.push(format!("{}s", secs as u64));
        }
        let (cw, lh) = ui.fonts_mut(|f| (f.glyph_width(font, 'M'), f.row_height(font)));
        let origin = (rect.min + vec2(term::PAD, term::PAD)).round_to_pixels(ui.pixels_per_point());
        // the spinner: the "dots" frames of Node's cli-spinners, drawn as dots on whole pixels (fonts draw braille
        // small and high). Braille bits 0–2 are the left column top to bottom, 3–5 the right one.
        let bits = DOTS[(now * 12.5) as usize % DOTS.len()] as u32 - 0x2800;
        let ppp = ui.pixels_per_point();
        let px = |v: f32| (v * ppp).floor() / ppp + 0.5 / ppp;
        let step = ((lh * 0.27 * ppp).round() / ppp).max(4.0 / ppp);
        let center = pos2(px(origin.x + cw * 0.5), px(origin.y + lh * 0.5));
        for bit in (0..6).filter(|b| bits & (1 << b) != 0) {
            let (col, row) = ((bit / 3) as f32, (bit % 3) as f32);
            p.circle_filled(center + vec2((col - 0.5) * step, (row - 1.0) * step), step * 0.36, self.m.pal.accent);
        }
        let fmt = |c: Color32| egui::TextFormat { font_id: font.clone(), color: c, ..Default::default() };
        let mut job = egui::text::LayoutJob::default();
        job.append(&what, 0.0, fmt(self.m.tpal.fg));
        job.append(&format!("\n{}", details.join(" · ")), 0.0, fmt(self.m.pal.fg_dim));
        let left = 2.0 * cw;
        job.wrap = egui::text::TextWrapping { max_width: rect.width() - 2.0 * term::PAD - left, max_rows: 2, break_anywhere: true, overflow_character: Some('…') };
        p.galley(origin + vec2(left, 0.0), ui.painter().layout_job(job), self.m.tpal.fg);
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(80));
    }
}

impl App {
    /// The selected tab's terminal (or a hint with no tab), and files dropped on it pasted as their paths.
    fn term_panel(&mut self, ui: &mut egui::Ui, pal: &Palette, acts: &mut Vec<Act>) {
        egui::CentralPanel::default().frame(egui::Frame::new().fill(self.m.tpal.bg)).show(ui, |ui| {
            let font = theme::mono(self.m.term_font);
            let bold = theme::mono_bold(self.m.term_font);
            match self.v.sel {
                Some(s) if s < self.m.tabs.len() => {
                    let tpal = &self.m.tpal;
                    let r = self.m.tabs[s].term.ui(ui, &font, &bold, tpal, self.m.term_thicken);
                    self.v.claude_focus = r.has_focus();
                    if r.has_focus() {
                        self.v.shell_focus = None; // it took it from a shell drawn before it in this frame
                    }
                    if let Some(name) = self.m.tabs[s].term.take_page() {
                        acts.push(Act::Page(self.m.tabs[s].id, name, None));
                    }
                    let rect = r.rect;
                    if !self.m.tabs[s].loaded || self.m.tabs[s].reopening.is_some() {
                        self.loading(ui, rect, &self.m.tabs[s], &font);
                    }
                }
                _ => {
                    let r = ui.max_rect();
                    ui.painter().text(r.center(), Align2::CENTER_CENTER, k("Pick a session on the left, or Ctrl+Shift+T for a new one"), FontId::proportional(14.0), pal.fg_dim);
                }
            }
        });
    }
}

impl App {
    /// The frame's drawing, lent the model (shared) and the view.
    fn d(&mut self) -> Draw<'_> {
        Draw { m: &self.m, v: &mut self.v }
    }

    /// The tabs over the terminal while a file is open beside it: Claude's, and the file's.
    fn beside_strip(&mut self, ui: &mut egui::Ui, id: u64, pal: &Palette) {
        let Some(b) = self.v.beside.get_mut(&id) else { return };
        let (was, mut close) = (b.front, false);
        egui::Panel::top("beside tabs").exact_size(32.0).show_separator_line(false).frame(egui::Frame::new().fill(pal.bg_title).stroke(Stroke::new(1.0, pal.border))).show(ui, |ui| close = beside::strip(ui, b, pal));
        let front = b.front;
        if close {
            self.v.beside.remove(&id);
        }
        if was && (close || !front) {
            self.v.refocus_terminal();
        } else if front && !was {
            ui.memory_mut(|m| m.stop_text_input()); // Claude's terminal isn't drawn: Esc is the file's
        }
    }

    /// What the selected tab has open beside Claude: Git, its shells, or the one over the other.
    fn tool_windows(&mut self, ui: &mut egui::Ui, tools: Tools, acts: &mut Vec<Act>) {
        let area = ui.max_rect();
        let both = tools.shown(Tool::Git) && tools.shown(Tool::Terminal);
        let y = area.top() + toolwin::upper(self.v.ui.git_share, area.height());
        for tool in [Tool::Git, Tool::Terminal].into_iter().filter(|t| tools.shown(*t)) {
            let rect = match tool {
                _ if !both => area,
                Tool::Git => Rect::from_min_max(area.min, pos2(area.right(), y)),
                Tool::Terminal => Rect::from_min_max(pos2(area.left(), y + 1.0), area.max),
            };
            // ids of its own: what is typed or scrolled in one stays as the other opens and goes
            let place = egui::UiBuilder::new().max_rect(rect).scope_id(egui::Id::unique(("tool", tool)));
            ui.scope_builder(place, |ui| {
                ui.set_clip_rect(rect.intersect(ui.clip_rect()));
                self.tool_window(ui, rect, tool, acts);
            });
        }
        if both {
            self.d().tools_edge(ui, area, y);
        }
    }

    /// One of them: its header, and the tool.
    fn tool_window(&mut self, ui: &mut egui::Ui, rect: Rect, tool: Tool, acts: &mut Vec<Act>) {
        let head = Rect::from_min_size(rect.min, vec2(rect.width(), toolwin::HEADER));
        self.d().tool_header(ui, head, tool, acts);
        let mut body = Rect::from_min_max(pos2(rect.left(), head.bottom()), rect.max);
        match tool {
            Tool::Terminal => self.shells_panel(ui, body, acts),
            Tool::Git => {
                if rect.width() < gitui::SLIM {
                    let row = Rect::from_min_size(body.min, vec2(body.width(), toolwin::HEADER));
                    ui.painter().hline(row.x_range(), row.bottom() - 0.5, Stroke::new(1.0, self.m.pal.border));
                    let mut row_ui = ui.new_child(egui::UiBuilder::new().max_rect(row.shrink2(vec2(8.0, 0.0))).layout(egui::Layout::left_to_right(egui::Align::Center)));
                    self.d().git_repo(&mut row_ui, acts);
                    body.min.y = row.bottom();
                }
                self.d().git_window(ui, body, acts)
            }
        }
    }

    /// The selected tab's shown shells: like term_panel, terminals drawn with the model lent mutably.
    fn shells_panel(&mut self, ui: &mut egui::Ui, area: Rect, acts: &mut Vec<Act>) {
        let (font, bold) = (theme::mono(self.m.term_font), theme::mono_bold(self.m.term_font));
        let pal = self.m.pal;
        let Some(t) = self.v.sel.and_then(|s| self.m.tabs.get_mut(s)) else { return };
        let Some((places, bars)) = t.shells.shown().map(|g| crate::shells::rects(&g.root, area)) else { return };
        ui.painter().rect_filled(area, 0.0, self.m.tpal.bg);
        let several = places.len() > 1;
        for &(id, rect) in &places {
            let Some(p) = t.shells.get_mut(id) else { continue };
            // an id of its own: the keyboard stays with it when the panes around it change
            let place = egui::UiBuilder::new().max_rect(rect).scope_id(egui::Id::unique(("shell", id)));
            let r = ui.scope_builder(place, |ui| {
                ui.set_clip_rect(rect.intersect(ui.clip_rect()));
                p.term.ui(ui, &font, &bold, &self.m.tpal, self.m.term_thicken)
            });
            if let Some(name) = p.term.take_page() {
                acts.push(Act::Page(t.id, name, Some(p.term.cwd().unwrap_or_else(|| p.cwd.clone()))));
            }
            if r.inner.has_focus() {
                self.v.shell_focus = Some(id);
            }
        }
        for b in bars {
            let (at, _) = toolwin::bar(ui, egui::Id::unique(("shell bar", t.id, &b.path)), b.rect, b.down, &pal);
            if let Some(at) = at {
                let share = if b.down { (at - b.area.top()) / b.area.height() } else { (at - b.area.left()) / b.area.width() };
                acts.push(Act::ShellBar(t.id, b.path, share));
            }
        }
        // which of them has the keyboard
        if several && let Some((_, r)) = places.iter().find(|(id, _)| self.v.shell_focus == Some(*id)) {
            ui.painter().hline(r.x_range(), r.top() + 0.5, Stroke::new(1.0, pal.accent));
        }
    }

    /// Files dropped from the file manager → their paths, quoted, into the terminal that has the keyboard (Claude's, or
    /// a shell).
    fn file_drops(&mut self, ui: &mut egui::Ui, area: Rect, pal: &Palette) {
        let (hovering, dropped) = ui.input(|i| (!i.raw.hovered_files.is_empty(), i.raw.dropped_files.iter().map(|f| f.path().to_string_lossy().to_string()).collect::<Vec<_>>()));
        if !hovering && dropped.is_empty() {
            return;
        }
        let Some(s) = self.v.sel.filter(|&s| s < self.m.tabs.len()) else { return };
        let covered = self.v.covered(&self.m, s);
        let t = &mut self.m.tabs[s];
        let shell = t.shells.focused().map(|p| p.id).filter(|_| t.tools.shown(Tool::Terminal) && (t.in_shell || covered));
        let term = match shell.and_then(|id| t.shells.get_mut(id)) {
            Some(p) => &mut p.term,
            None if covered => return,
            None => &mut t.term,
        };
        if hovering {
            let r = area.shrink(12.0);
            ui.painter().rect_filled(r, 10.0, alpha(pal.accent, 0.14));
            ui.painter().rect_stroke(r, 10.0, Stroke::new(1.5, pal.accent), egui::StrokeKind::Inside);
            ui.painter().text(r.center(), Align2::CENTER_CENTER, "Drop to paste the path into the terminal", FontId::proportional(16.0), pal.fg_strong);
        }
        if !dropped.is_empty() {
            let quoted: Vec<String> = dropped.iter().map(|p| format!("'{}'", p.replace('\'', "'\\''"))).collect();
            term.paste(&(quoted.join(" ") + " "));
            term.focus_next = true;
        }
    }

    /// View::refocus (a dialog closed, the tray's Show) → the selected tab's terminal takes the keyboard.
    fn pass_refocus(&mut self, ctx: &egui::Context) {
        if std::mem::take(&mut self.v.refocus) && let Some(t) = self.v.sel.and_then(|s| self.m.tabs.get_mut(s)) {
            // the shell of the tool window when the keyboard was there last (or nothing else is shown), else Claude's terminal
            let shell = t.shells.focused().map(|p| p.id()).filter(|_| t.tools.shown(Tool::Terminal) && (t.in_shell || t.tools.max.is_some()));
            let shell = shell.and_then(|id| t.shells.get_mut(id));
            t.term.focus_next = shell.is_none(); // one of the two: both would leave it to the one drawn last
            if let Some(p) = shell {
                p.term.focus_next = true;
            }
            ctx.request_repaint();
        }
    }
}

impl eframe::App for App {
    /// egui's memory (the tree's width) is saved with the window; demo and test runs keep the user's untouched
    fn persist_egui_memory(&self) -> bool {
        !self.m.demo
    }

    /// Wayland (KWin's text-input-v3): egui-winit sets the IME cursor area again on every frame that had any input
    /// event, KWin answers each with an empty preedit, and that event asks for the next frame: an endless 60 fps
    /// loop (~15 % of a core with nothing on screen changing). An empty preedit means nothing while no tab is
    /// composing, so it's dropped before egui sees it; one that ends a composition still goes through.
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        #[cfg(target_os = "macos")]
        whole_notches(&mut raw_input.events);
        drop_idle_preedits(&mut raw_input.events, self.m.tabs.iter().any(|t| t.term.composing() || t.shells.panes().iter().any(|p| p.term.composing())));
        // screenshots of the tab menu (CSA_TOKEN_UI, CSA_SEL=N): a right click on the selected tab's row, where it was
        // drawn (its sub tasks, listed as they load, move it down)
        if matches!(self.v.demo_ui.as_deref(), Some("menu" | "submenu")) && self.shot.as_ref().is_some_and(|s| s.frame == 8)
            && let Some(pos) = self.v.demo_row
        {
            raw_input.events.push(egui::Event::PointerMoved(pos));
            for pressed in [true, false] {
                raw_input.events.push(egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
            }
        }
    }

    /// Runs before every ui() and also while the window is hidden (covered, minimized, another Space on macOS),
    /// when eframe skips ui(): hook events, notifications and tab cleanup must not wait for the window to show.
    /// Times from the wall clock: egui's input time stands still while the window is hidden.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.tick(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.draw(ui);
    }
}

/// The app for one window. eframe drops what it's given when its window closes, while the App outlives the
/// window (closed to the tray, main.rs): the window gets it by reference.
pub struct Window<'a>(pub &'a mut App);

impl eframe::App for Window<'_> {
    fn persist_egui_memory(&self) -> bool {
        eframe::App::persist_egui_memory(&*self.0)
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        eframe::App::raw_input_hook(&mut *self.0, ctx, raw_input);
    }

    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.0.tick(ctx);
        let _ = frame;
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.0.draw(ui);
    }
}

impl App {
    /// One frame: the drawing (Draw, holding the model shared) records Acts, then `apply` does them. The selected
    /// terminal is the one thing drawn with the model lent mutably (term_panel): it is a widget with state of its
    /// own (selection, scroll, input).
    fn draw(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let now = term::clock();
        self.pass_refocus(&ctx);
        let mut acts = vec![];
        self.d().shortcuts(&ctx, &mut acts);
        let pal = self.m.pal;

        egui::Panel::bottom("status")
            .exact_size(26.0)
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(pal.bg_title).stroke(Stroke::new(1.0, pal.border)))
            .show(ui, |ui| {
                if self.d().status_bar(ui, &mut acts) {
                    acts.push(Act::Restart);
                }
            });
        if self.v.ui.tree_hidden {
            egui::Panel::left("rail")
                .exact_size(if MAC { 72.0 } else { 56.0 })
                .resizable(false)
                .frame(egui::Frame::new().fill(pal.bg_side))
                .show(ui, |ui| self.d().rail(ui, &mut acts));
        } else {
            egui::Panel::left("tree")
                .resizable(true)
                .default_size(340.0)
                .size_range(260.0..=560.0)
                .frame(egui::Frame::new().fill(pal.bg_side))
                .show(ui, |ui| self.d().tree(ui, &mut acts));
        }
        (self.v.shell_focus, self.v.claude_focus) = (None, false); // shells_panel and term_panel say again
        let area = ui.available_rect_before_wrap();
        let tools = self.v.sel.and_then(|s| self.m.tabs.get(s)).map(|t| t.tools).filter(|t| t.git || t.terminal);
        if let Some(tools) = tools {
            let w = if tools.max.is_some() { area.width() } else { toolwin::width(self.v.ui.tool_w, area.width()) };
            egui::Panel::right("tool").exact_size(w).resizable(false).show_separator_line(false).frame(egui::Frame::new().fill(pal.bg_main)).show(ui, |ui| self.tool_windows(ui, tools, &mut acts));
        }
        let beside = tools.is_none_or(|t| t.max.is_none());
        self.v.log_follow(&self.m, &ctx);
        self.v.task_follow(&self.m);
        // log_follow keeps the log on the selected tab
        let log_tab = self.v.sel.filter(|_| self.v.log_view.is_some()).map(|s| (self.m.tab_title(&self.m.tabs[s]), self.m.tabs[s].state));
        // task_follow keeps the task view on the selected tab
        let task_tab = self.v.sel.filter(|_| self.v.task_view.is_some()).map(|s| {
            let found = self.v.task_view.as_ref().and_then(|v| {
                let (l, _) = self.m.sub_list(s)?;
                let k = l.find(&v.tool_use)?;
                Some((l.tasks[k].clone(), l.now(k, self.m.claude_since(s))))
            });
            (self.m.tab_title(&self.m.tabs[s]), found)
        });
        if !beside {
            // the maximized tool window takes the place of all of it
        } else if let (Some(v), Some((title, found))) = (self.v.task_view.as_mut(), task_tab) {
            let mut close = false;
            let esc_free = self.v.esc_free;
            let (task, status) = match &found {
                Some((t, st)) => (Some(t), *st),
                None => (None, Status::Lost),
            };
            egui::CentralPanel::default().frame(log_frame(&pal)).show(ui, |ui| close = crate::subtasks::pane(ui, v, task, status, &title, &pal, esc_free));
            crate::subtasks::popup(&ctx, v, &pal);
            if close {
                self.v.drop_task_view();
                if !self.v.dialog_open() {
                    self.v.refocus_terminal();
                }
            }
        } else if let (Some(v), Some((title, state))) = (self.v.log_view.as_mut(), log_tab) {
            let mut close = false;
            let esc_free = self.v.esc_free;
            egui::CentralPanel::default().frame(log_frame(&pal)).show(ui, |ui| close = log_list(ui, v, &title, Some(state), &pal, esc_free));
            log_detail(&ctx, v, &title, &pal);
            if close {
                self.v.drop_log_view();
                // a dialog opened meanwhile keeps the keyboard (its focused button)
                if !self.v.dialog_open() {
                    self.v.refocus_terminal();
                }
            }
        } else {
            let tab = self.v.sel.and_then(|s| self.m.tabs.get(s)).map(|t| t.id).filter(|id| self.v.beside.contains_key(id));
            if let Some(id) = tab {
                self.beside_strip(ui, id, &pal);
            }
            match tab.and_then(|id| self.v.beside.get_mut(&id)).filter(|b| b.front) {
                Some(b) => {
                    let mut ask = None;
                    let free = self.v.esc_free;
                    egui::CentralPanel::default().frame(egui::Frame::new().fill(pal.bg_main)).show(ui, |ui| ask = beside::pane(ui, b, &self.m.git.data, &pal, free));
                    match ask {
                        Some(beside::Ask::Close) => {
                            self.v.beside.remove(&tab.unwrap_or_default());
                            if !self.v.dialog_open() {
                                self.v.refocus_terminal();
                            }
                        }
                        Some(beside::Ask::Open(path)) => acts.push(Act::OpenFile(path)),
                        None => {}
                    }
                }
                None => self.term_panel(ui, &pal, &mut acts),
            }
        }
        if beside && tools.is_some() {
            // over what is beside it: half of the strip that takes the pointer is there
            let left = area.right() - toolwin::width(self.v.ui.tool_w, area.width());
            self.d().tool_edge(ui, area, left);
        }
        self.d().keyboard(&mut acts);
        self.file_drops(ui, area, &pal);
        self.d().new_dialog(&ctx, &mut acts);
        self.d().icon_picker(&ctx, &mut acts);
        self.d().cleanup_dialog(&ctx, &mut acts);
        self.d().confirm_dialogs(&ctx, &mut acts);
        self.d().add_dialog(&ctx, &mut acts);
        self.d().patch_dialog(&ctx, &mut acts);
        // the Undo of the last delete, with the toast above it when both show
        let undo_shown = self.v.undo.as_ref().is_some_and(|(_, t)| now - t < UNDO_SECS);
        if let Some((entries, _)) = self.v.undo.as_ref().filter(|_| undo_shown) {
            let what = match entries.as_slice() {
                [e] => format!("Deleted “{}”", short(&e.title)),
                es => format!("Deleted {} sessions", es.len()),
            };
            egui::Area::new(egui::Id::unique("undo")).anchor(Align2::CENTER_BOTTOM, vec2(0.0, -40.0)).show(&ctx, |ui| {
                egui::Frame::new().fill(pal.bg_menu).stroke(Stroke::new(1.0, pal.border_input)).corner_radius(8).inner_margin(egui::Margin::symmetric(12, 7)).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(what).color(pal.fg_strong));
                        ui.add_space(10.0);
                        if ui.add(egui::Button::new(egui::RichText::new("Undo").color(pal.accent)).min_size(vec2(56.0, 24.0))).clicked() {
                            acts.push(Act::Undo);
                        }
                    });
                });
            });
            ctx.request_repaint_after(std::time::Duration::from_millis(300));
        } else {
            self.v.undo = None;
        }
        if let Some((msg, t)) = &self.v.toast {
            if now - t < 4.0 {
                let y = if undo_shown { -96.0 } else { -40.0 };
                egui::Area::new(egui::Id::unique("toast")).anchor(Align2::CENTER_BOTTOM, vec2(0.0, y)).show(&ctx, |ui| {
                    egui::Frame::new().fill(pal.bg_menu).stroke(Stroke::new(1.0, pal.border_input)).corner_radius(8).inner_margin(10).show(ui, |ui| {
                        ui.label(egui::RichText::new(msg).color(pal.fg_strong));
                    });
                });
                ctx.request_repaint_after(std::time::Duration::from_millis(300));
            } else {
                self.v.toast = None;
            }
        }
        self.apply(&ctx, acts);
        self.pass_refocus(&ctx);
        // what held Esc as this frame ended (a focused field, an open menu, a dialog): the next Esc is theirs, not
        // the log's. egui lets a field or a menu go on Esc before anything is drawn, so the next frame can't tell.
        self.v.esc_free = ctx.memory(|m| m.focused().is_none()) && !egui::Popup::is_any_open(&ctx) && !self.v.dialog_open();

        if let Some(shot) = &mut self.shot {
            shot.frame += 1;
            if shot.frame < 40 || now < 2.5 {
                ctx.request_repaint();
            } else if !shot.requested {
                shot.requested = true;
                let path = shot.path.clone();
                let c = ctx.clone();
                ctx.request_screenshot(move |img| {
                    let [w, h] = img.size;
                    let bytes: Vec<u8> = img.pixels.iter().flat_map(|p| p.to_array()).collect();
                    if let Some(buf) = image::RgbaImage::from_raw(w as u32, h as u32, bytes) && let Err(e) = buf.save(&path) {
                        eprintln!("screenshot failed: {e}");
                    }
                    c.send_viewport_cmd(egui::ViewportCommand::Close);
                    c.request_repaint();
                });
                ctx.request_repaint();
            } else {
                // until the pixels are in: wgpu reads them back only when polled, which a frame does
                ctx.request_repaint();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn model_names() {
        assert_eq!(super::model_name("claude-opus-5-5"), "Opus 5.5");
        assert_eq!(super::model_name("claude-sonnet-5-20261101"), "Sonnet 5");
        assert_eq!(super::model_name("claude-haiku-5-5"), "Haiku 5.5");
    }
}
