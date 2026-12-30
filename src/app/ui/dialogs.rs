//! Dialogs that ask before something is done: delete, close, kill, quit, push; a patch file; a new token.
use crate::app::act::Act;
use crate::app::folder_dialog::{Picked, pick_folder};
use crate::app::tab::{Pane, short};
use crate::app::ui::Draw;
use crate::app::ui::parts::{Enter, confirm, mb};
use crate::app::view::DeleteAsk;
use crate::git;
use crate::gitui;
use crate::tokens;
use crate::widgets::{cta, plain};
use eframe::egui::{self, Key, vec2};
use std::path::{Path, PathBuf};

/// The Add token dialog's token field
const TOKEN_FIELD: &str = "add-token-field";

fn token_field() -> egui::Id {
    egui::Id::unique(TOKEN_FIELD)
}

impl Draw<'_> {
    /// "Quit?" and "Close this terminal?" while Claude is working: Enter confirms, Esc or Cancel keeps it running.
    /// What a confirmation decides goes into `acts`.
    pub(in crate::app) fn confirm_dialogs(&mut self, ctx: &egui::Context, acts: &mut Vec<Act>) {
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
    pub(in crate::app) fn patch_dialog(&mut self, ctx: &egui::Context, acts: &mut Vec<Act>) {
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
    pub(in crate::app) fn add_dialog(&mut self, ctx: &egui::Context, acts: &mut Vec<Act>) {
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
}
