//! The dialog that picks a session's icon.
use crate::app::act::Act;
use crate::app::ui::Draw;
use crate::widgets::plain;
use eframe::egui::{self, Key, vec2};

impl Draw<'_> {
    pub(in crate::app) fn icon_picker(&mut self, ctx: &egui::Context, acts: &mut Vec<Act>) {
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
}
