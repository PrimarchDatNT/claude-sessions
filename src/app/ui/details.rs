//! The selected tab's details under its row: model, context, folder, branch.
use crate::app::act::Act;
use crate::app::keys::{MAC, k};
use crate::app::ui::Draw;
use crate::app::ui::parts::model_name;
use crate::theme::alpha;
use eframe::egui::{self, Align2, Color32, FontId, Rect, Sense, Stroke, pos2, vec2};

impl Draw<'_> {
    /// The selected tab's details, under its row in the same card (`bg` = the row's box; the caller paints the
    /// card from its top to the returned bottom): a hairline, then model, context bar and buttons.
    pub(super) fn details(&self, ui: &mut egui::Ui, i: usize, bg: Rect, acts: &mut Vec<Act>) -> f32 {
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
}
