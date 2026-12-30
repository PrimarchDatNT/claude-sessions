//! A session's row in the tree, and its sub tasks under it.
use eframe::emath::GuiRounding as _;
use crate::app::act::Act;
use crate::app::tab::Kind;
use crate::app::ui::Draw;
use crate::app::ui::parts::{elided, mb, paint_icon, paint_trash, row_bg};
use crate::app::ui::tree::ROW_GAP;
use crate::theme::alpha;
use cs::tasks::Status;
use eframe::egui::{self, Color32, FontId, Rect, Sense, Stroke, pos2, vec2};

const ROW_H: f32 = 56.0;

pub(super) const ROW_X: f32 = 32.0; // icon column

pub(super) const ICON: f32 = 34.0;

/// a tab's sub tasks under its row: the line saying what runs (and "N earlier"), and each task's row
const SUB_HEAD_H: f32 = 22.0;

const SUB_ROW_H: f32 = 24.0;

/// earlier sub tasks listed per click on "N earlier"
const MORE: usize = 10;

/// How a row's top-right text is drawn
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Tag {
    /// muted text (the time of a recent session)
    Plain,
    /// text after a dot in its color
    Dot,
    /// a pill: text in its color on a faint fill of it, in a rounded border
    Pill,
}

pub(super) struct RowData<'a> {
    pub(super) kind: Kind,
    /// Papirus icon (file:// URI); the vector fallback is drawn without it
    pub(super) icon: Option<String>,
    pub(super) title: &'a str,
    pub(super) sub: String,
    /// line 1, right: status ("Running" pill, "Waiting" with a dot) or the time for recent sessions
    pub(super) top_right: Option<(String, Color32, Tag)>,
    /// line 1, left of the status: background jobs still running ("1 job")
    pub(super) jobs: Option<String>,
    /// line 2, right: context size when worth showing
    /// context tokens and the session's auto-compact window
    pub(super) ctx: Option<(u64, u64)>,
    /// shown on hover only (Alt+N)
    pub(super) chip: Option<String>,
    /// a recent session's id: a Delete button on hover
    pub(super) del: Option<&'a str>,
    /// line 2, right: the transcript's size, bytes, when big enough to matter
    pub(super) size: Option<u64>,
    pub(super) selected: bool,
    pub(super) dim: bool,
}

impl Draw<'_> {
    /// Returns the row's response, its middle y, and whether its Delete button was clicked.
    pub(super) fn row(&self, ui: &mut egui::Ui, d: &RowData) -> (egui::Response, f32, bool) {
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

    /// Tab `i`'s sub tasks under its row (src/subtasks.rs): a line saying what runs and what is done (a click folds the
    /// rest), one row per task (a click shows it in place of the terminal), newest first, a nested agent under the
    /// agent that started it, and "N earlier" for the tasks of earlier requests (a click lists 10
    /// more of them, newest first). Lists the
    /// tasks running now and those of the latest request, unfolded while one runs; the selected tab also gets the line
    /// when only earlier ones are left.
    /// `icon_x`, `icon_bottom`: the tab's icon, where the connector starts. Returns the bottom of the last line, None
    /// when there is nothing to list.
    pub(super) fn sub_rows(&self, ui: &mut egui::Ui, i: usize, icon_x: f32, icon_bottom: f32, selected: bool, acts: &mut Vec<Act>) -> Option<f32> {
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
}
