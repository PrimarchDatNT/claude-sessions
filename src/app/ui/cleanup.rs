//! The Clean up dialog: sessions to move to the trash, and the trash.
use crate::app::act::Act;
use crate::app::model::SessionFilter;
use crate::app::ui::Draw;
use crate::app::ui::parts::{mb, pick_row};
use crate::widgets::{cta, plain};
use cs::Info;
use eframe::egui::{self, Rect, pos2, vec2};
use std::collections::HashSet;

impl Draw<'_> {
    /// Clean up: the recent sessions with their size and age, picked with a quick filter or one by one, moved to the
    /// trash at once (then Undo, as for one); the trash, to restore a session from or to empty.
    pub(in crate::app) fn cleanup_dialog(&mut self, ctx: &egui::Context, acts: &mut Vec<Act>) {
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
}
