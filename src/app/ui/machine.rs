//! The machine's load at the foot of the tree, and the list of processes over it.
use crate::app::act::Act;
use crate::app::saved::Sort;
use crate::app::ui::Draw;
use crate::app::ui::parts::{elided, load_color, share, temp_color};
use crate::app::ui::tree::LINE_X;
use crate::app::view::KillAsk;
use crate::theme::alpha;
use eframe::egui::{self, Align2, Color32, FontId, Rect, Sense, Stroke, pos2, vec2};

impl Draw<'_> {
    /// MACHINE: the computer's CPU, memory, swap and GPU load and temperatures; folded, a one-line summary
    pub(super) fn machine(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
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
}
