//! The New session dialog: a folder typed, picked from the list or browsed for.
use crate::app::act::Act;
use crate::app::folder_dialog::{Picked, pick_folder};
use crate::app::ui::Draw;
use crate::widgets::{cta, plain};
use eframe::egui::{self, Key, vec2};
use std::path::{Path, PathBuf};

impl Draw<'_> {
    /// New session: a folder field with suggestions under it. A path completes from the disk
    /// (`~/Pro` → `~/Projects`), a word matches recent folders and the folders in home. Tab or a click
    /// on a disk folder goes inside it, ↑↓ pick a row, Enter opens the picked row or the typed folder.
    pub(in crate::app) fn new_dialog(&mut self, ctx: &egui::Context, acts: &mut Vec<Act>) {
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
}
