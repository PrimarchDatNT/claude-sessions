//! The session log in place of the terminal: its reader on a thread, the list, a row in full.
use crate::app::tab::State;
use crate::md::Md;
use crate::theme::Palette;
use crate::widgets::{LOG_ROW_H, esc_release, log_dot, plain};
use eframe::egui::{self, Color32, Sense, vec2};

/// The session log (Act::Log), drawn in place of its tab's terminal (App::draw): Close, Esc or a click on a tab (that
/// one too) brings the terminal back. "View more" shows a row whole in a popup over it (log_detail). The app opens no
/// window of its own besides the main one: TRE shows one window of a desk at a time, and the main one hidden stood
/// still (and the whole app with it).
pub(super) struct LogView {
    /// the tab it was opened from: a /clear there moves the log to the tab's new session
    pub(super) tab: u64,
    pub(super) sid: String,
    pub(super) path: String,
    /// the newest copy from its reader (read_log), and whether one came yet
    pub(super) log: cs::log::Log,
    pub(super) loaded: bool,
    pub(super) err: Option<String>,
    pub(super) reader: LogReader,
    /// scroll to the newest row on the next frame (egui keeps a scroll area's position from the last open)
    pub(super) to_end: bool,
    /// the row shown whole in the popup ("View more"), and the popup to scroll back to its top
    pub(super) detail: Option<usize>,
    pub(super) detail_top: bool,
    /// Claude's reply in it, as markdown
    pub(super) md: Md,
    /// screenshots (CSA_LOG_OPEN): the last row in the popup once read
    pub(super) demo_detail: bool,
    /// an Esc press was the log's: it closes on that Esc's release (log_list)
    pub(super) esc_armed: bool,
}

impl LogView {
    /// Takes the newest copy its reader left.
    fn poll(&mut self) {
        let Some((log, err)) = self.reader.take() else {
            if self.reader.thread.is_finished() && self.err.is_none() {
                self.err = Some(format!("reading {} failed", cs::tilde(&self.path)));
            }
            return;
        };
        // another file, read again from the start: the old row numbers mean nothing
        let reset = self.loaded && log.resets != self.log.resets;
        let first = !self.loaded;
        (self.log, self.err, self.loaded) = (log, err, true);
        if first && self.demo_detail {
            self.detail = self.log.rows.len().checked_sub(1);
        }
        if reset {
            self.detail = None;
            self.to_end = true;
        }
    }
}

/// The log's reader (src/reader.rs): a thread of its own owns the Log, reads what Claude appends once a second, and
/// leaves a copy in its slot after each change. It runs until `stop` gets a message (App::drop_log_view) or is dropped.
type LogReader = crate::reader::Reader<cs::log::Log>;

pub(super) fn read_log(path: String, ctx: egui::Context) -> LogReader {
    crate::reader::read(path, ctx, cs::log::Log::update)
}

/// A log row's status dot: its colour, what it means, filled or a ring (None: no dot, a message typed mid-turn).
/// `current`: the row Claude's replies go to now; `state`: its session's tab (None: no tab open for it).
fn log_status(r: &cs::log::Row, current: bool, state: Option<State>, pal: &Palette) -> Option<(Color32, &'static str, bool)> {
    if r.kind == cs::log::Kind::MidTurn {
        return None;
    }
    // a turn no prompt started (a task finished, a wakeup) answers into the last row, interrupted or not
    Some(match (current, state) {
        (true, Some(State::Running)) => (pal.run, "Running", true),
        (true, Some(State::Background)) => (pal.bg_work, "Claude's agents or a scheduled wakeup are still working", true),
        _ if r.interrupted => (pal.danger, "Interrupted", true),
        _ if r.reply.is_some() => (pal.fg_muted, "Answered", true),
        _ => (pal.fg_muted, "No reply", false),
    })
}

/// A log row's mark: #N for a request, + for a message typed mid-turn, ! for a `! command`, – for replies that
/// came before any request
fn log_mark(r: &cs::log::Row, pal: &Palette) -> (String, Color32) {
    match r.kind {
        cs::log::Kind::Ask if r.n == 0 => ("–".into(), pal.fg_dim),
        cs::log::Kind::Ask => (format!("#{}", r.n), pal.fg_strong),
        cs::log::Kind::MidTurn => ("+".into(), pal.accent),
        cs::log::Kind::Bang => ("!".into(), pal.accent),
    }
}

/// One row of the log, LOG_ROW_H tall: mark and time, status dot, the request, under it the first line of
/// the reply. Returns true when its View more was clicked.
fn log_row(ui: &mut egui::Ui, r: &cs::log::Row, status: Option<(Color32, &str, bool)>, today: jiff::civil::Date, pal: &Palette) -> bool {
    let mut more_clicked = false;
    // the time alone today, with its date (dd/mm) on earlier days
    let shown = r.ts.parse::<jiff::Timestamp>()
        .map(|t| t.to_zoned_datetime(jiff::tz::TimeZone::system()))
        .map(|t| t.strftime(if t.date() == today { "%H:%M" } else { "%d/%m %H:%M" }).to_string())
        .unwrap_or_default();
    let (mark, col) = log_mark(r, pal);
    let text_col = if r.kind == cs::log::Kind::Ask { pal.fg_strong } else { pal.fg };
    ui.allocate_ui_with_layout(vec2(ui.available_width(), LOG_ROW_H), egui::Layout::left_to_right(egui::Align::Min), |ui| {
        ui.set_min_height(LOG_ROW_H);
        ui.spacing_mut().item_spacing = vec2(8.0, 2.0);
        ui.allocate_ui_with_layout(vec2(76.0, LOG_ROW_H), egui::Layout::top_down(egui::Align::Max), |ui| {
            ui.set_width(76.0);
            ui.label(egui::RichText::new(mark).size(12.5).color(col));
            ui.label(egui::RichText::new(shown).size(11.0).color(pal.fg_dim));
        });
        let (dot, dot_resp) = ui.allocate_exact_size(vec2(10.0, 16.0), Sense::hover());
        if let Some((c, what, filled)) = status {
            log_dot(ui, dot, c, filled);
            dot_resp.on_hover_text(what);
        }
        // "View more" where the two lines may not show it all: a reply of several lines, a long request or reply
        let long = |t: &str| t.chars().count() > 80;
        let more = r.reply_full.as_deref().is_some_and(|f| f.lines().filter(|l| !l.trim().is_empty()).nth(1).is_some())
            || long(&r.text)
            || r.reply.as_deref().is_some_and(long);
        let w = ui.available_width() - if more { 76.0 } else { 0.0 };
        ui.allocate_ui_with_layout(vec2(w, LOG_ROW_H), egui::Layout::top_down(egui::Align::Min), |ui| {
            ui.set_width(w);
            // a `! command` in the terminal's font, as typed
            let label = egui::RichText::new(&r.text).size(12.5).color(text_col);
            ui.add(egui::Label::new(if r.kind == cs::log::Kind::Bang { label.monospace() } else { label }).truncate());
            if let Some(line) = &r.reply {
                ui.add(egui::Label::new(egui::RichText::new(format!("→ {line}")).size(12.0).color(pal.fg_muted)).truncate());
            }
        });
        if more {
            let link = egui::Label::new(egui::RichText::new("View more").size(12.0).color(pal.accent)).sense(Sense::click());
            more_clicked = ui.add(link).on_hover_cursor(egui::CursorIcon::PointingHand).clicked();
        }
    });
    more_clicked
}

pub(super) fn log_frame(pal: &Palette) -> egui::Frame {
    egui::Frame::new().fill(pal.bg_main).inner_margin(egui::Margin { left: 14, right: 14, top: 12, bottom: 10 })
}

/// The log, in place of its tab's terminal (`title`, `state`: that tab's): every request with its mark, time and
/// status dot, under it the first line of Claude's last reply; the messages typed mid-turn (+) and the `! commands`
/// run (!). Follows the file (polls once a second); opens at the latest. "View more" shows a row whole in a popup.
/// Returns true when it closes: Close, or Esc while its View more popup is closed and nothing else held Esc
/// (`esc_free`: a focused field, a menu, a dialog, as the last frame ended). Esc closes it once released: while held,
/// its repeats would go to the terminal that comes back, and interrupt Claude.
pub(super) fn log_list(ui: &mut egui::Ui, v: &mut LogView, title: &str, state: Option<State>, pal: &Palette, esc_free: bool) -> bool {
    v.poll();
    let mut close = esc_release(ui, &mut v.esc_armed, esc_free && v.detail.is_none());
    let current = v.log.current();
    let n = v.log.requests();
    let sub = if !v.loaded { "Reading the session file…".to_string() } else { format!("{n} request{} · newest at the bottom", if n == 1 { "" } else { "s" }) };
    ui.label(egui::RichText::new(format!("Log · {title}")).size(15.0).color(pal.fg_strong));
    ui.label(egui::RichText::new(sub).size(12.0).color(pal.fg_muted));
    if let Some(err) = &v.err {
        ui.label(egui::RichText::new(err).color(pal.danger));
    }
    ui.add_space(6.0);
    let gap = 8.0;
    ui.spacing_mut().item_spacing.y = gap;
    let mut area = egui::ScrollArea::vertical().max_height(ui.available_height() - 34.0).stick_to_bottom(true).auto_shrink([false, false]);
    if v.to_end && v.loaded && !v.log.rows.is_empty() {
        area = area.vertical_scroll_offset(v.log.rows.len() as f32 * (LOG_ROW_H + gap));
        v.to_end = false;
    }
    let today = jiff::ZonedDateTime::now().date();
    let mut clicked = None;
    area.show_rows(ui, LOG_ROW_H, v.log.rows.len(), |ui, range| {
        for i in range {
            let r = &v.log.rows[i];
            if log_row(ui, r, log_status(r, Some(i) == current, state, pal), today, pal) {
                clicked = Some(i);
            }
        }
    });
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        for (c, what, filled) in [(pal.run, "running", true), (pal.bg_work, "agents working", true), (pal.fg_muted, "answered", true), (pal.danger, "interrupted", true), (pal.fg_muted, "no reply", false)] {
            let (r, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
            log_dot(ui, r, c, filled);
            ui.label(egui::RichText::new(what).size(11.5).color(pal.fg_dim));
            ui.add_space(4.0);
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            close |= ui.add(plain(pal, "Close")).on_hover_text("Back to the terminal (Esc)").clicked();
        });
    });
    if let Some(i) = clicked {
        (v.detail, v.detail_top) = (Some(i), true);
    }
    close
}

/// "View more": one row whole, the request and Claude's last reply to it, selectable, in a popup over the log.
/// Esc, Close or a click beside it closes it.
pub(super) fn log_detail(ctx: &egui::Context, v: &mut LogView, title: &str, pal: &Palette) {
    let top = std::mem::take(&mut v.detail_top);
    let Some(r) = v.detail.and_then(|i| v.log.rows.get(i)) else { return };
    let screen = ctx.content_rect();
    let (w, h) = ((screen.width() - 120.0).clamp(320.0, 820.0), (screen.height() - 140.0).clamp(220.0, 700.0));
    let mut close = false;
    let resp = egui::Modal::new(egui::Id::unique("log-detail")).show(ctx, |ui| {
        ui.set_width(w);
        ui.horizontal(|ui| {
            let (mark, col) = log_mark(r, pal);
            ui.label(egui::RichText::new(mark).size(14.0).color(col));
            ui.label(egui::RichText::new(cs::local(&Some(r.ts.clone()))).size(12.0).color(pal.fg_muted));
            ui.label(egui::RichText::new(title).size(12.0).color(pal.fg_dim));
        });
        ui.add_space(6.0);
        let mut area = egui::ScrollArea::vertical().max_height(h - 80.0).auto_shrink([false, true]);
        if top {
            area = area.vertical_scroll_offset(0.0);
            v.md = Md::default();
        }
        area.show(ui, |ui| {
            let text = egui::RichText::new(&r.text).size(13.5).color(pal.fg_strong);
            ui.add(egui::Label::new(if r.kind == cs::log::Kind::Bang { text.monospace() } else { text }).wrap().selectable(true));
            if let Some(full) = &r.reply_full {
                ui.add_space(10.0);
                egui::Frame::new().fill(pal.bg_side).corner_radius(6).inner_margin(10).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    v.md.reply(ui, "log reply", full, 13.0, pal);
                });
            }
        });
        ui.add_space(8.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            close = ui.add(plain(pal, "Close")).clicked();
            if let Some(full) = &r.reply_full && ui.add(plain(pal, "Copy reply")).on_hover_text("As Claude wrote it, in markdown").clicked() {
                ui.ctx().copy_text(full.clone());
            }
        });
    });
    if close || resp.should_close() {
        v.detail = None;
    }
}

#[cfg(test)]
mod log_reader_tests {
    use super::*;
    use eframe::egui::{Key, Rect};

    /// The log closed (Close, Esc, another tab, the tray), its reader ends when told.
    #[test]
    fn the_reader_leaves_one_copy_and_stops_when_told() {
        let path = Gone(std::env::temp_dir().join(format!("csa-reader-{}", std::process::id())));
        std::fs::write(&path.0, "{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":\"hi\"}}\n").unwrap();
        let r = read_log(path.0.to_string_lossy().into(), egui::Context::default());
        let t = std::time::Instant::now();
        let wait = |done: &dyn Fn() -> bool, what: &str| {
            while !done() {
                assert!(t.elapsed() < std::time::Duration::from_secs(5), "{what}");
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        };
        wait(&|| r.slot.lock().unwrap().as_ref().is_some_and(|(log, _)| log.requests() == 1), "the first copy");
        r.stop.send(()).unwrap();
        wait(&|| r.thread.is_finished(), "the reader still runs after stop");
    }

    /// A test's temp file, removed even when the test fails.
    struct Gone(std::path::PathBuf);
    impl Drop for Gone {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    /// The log's frames take the slot every frame: a reader that kept it locked through its one-second wait (nothing
    /// new to copy) held the whole UI thread up to a second a frame, and scrolling the log stood still.
    #[test]
    fn the_reader_never_holds_the_slot_while_it_waits() {
        let path = Gone(std::env::temp_dir().join(format!("csa-hold-{}", std::process::id())));
        std::fs::write(&path.0, "{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":\"hi\"}}\n").unwrap();
        let r = read_log(path.0.to_string_lossy().into(), egui::Context::default());
        let t = std::time::Instant::now();
        while r.slot.lock().unwrap().take().is_none() {
            assert!(t.elapsed() < std::time::Duration::from_secs(5), "no copy came");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        // its second pass finds nothing new and waits a second: the slot stays free all along
        std::thread::sleep(std::time::Duration::from_millis(1300));
        let held = (0..10).filter(|_| {
            std::thread::sleep(std::time::Duration::from_millis(40));
            r.slot.try_lock().is_err()
        });
        let held = held.count();
        let _ = r.stop.send(());
        assert_eq!(held, 0, "the reader held the slot while it waited");
    }

    /// Esc goes to the topmost: the View more popup first, then the log (which would else close under it); one held
    /// by a field, a menu or a dialog (App::esc_free) is theirs. The log closes on the release: a held Esc's repeats
    /// would else reach the terminal back in its place, and interrupt Claude.
    #[test]
    fn esc_closes_the_popup_then_the_log() {
        let path = Gone(std::env::temp_dir().join(format!("csa-esc-{}", std::process::id())));
        std::fs::write(&path.0, "{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":\"hi\"}}\n").unwrap();
        let reader = read_log(path.0.to_string_lossy().into(), egui::Context::default());
        let t = std::time::Instant::now();
        while reader.slot.lock().unwrap().is_none() {
            assert!(t.elapsed() < std::time::Duration::from_secs(5), "no copy came");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let mut v = LogView {
            tab: 1, sid: "s".into(), path: path.0.to_string_lossy().into(), log: cs::log::Log::default(), loaded: false, err: None,
            reader, to_end: true, detail: None, detail_top: false,
            md: Md::default(), demo_detail: false, esc_armed: false,
        };
        let (ctx, pal) = (egui::Context::default(), Palette::default());
        // egui itself tells a held key's repeats: a press while the key is still down
        let esc = |pressed| egui::Event::Key { key: Key::Escape, physical_key: None, pressed, repeat: false, modifiers: Default::default() };
        let frame = |v: &mut LogView, events: Vec<egui::Event>, free: bool| {
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1200.0, 800.0))), events, ..Default::default() };
            let mut closed = false;
            // FullOutput's textures must be taken: a debug build panics on unapplied deltas
            ctx.run_ui(input, |ui| {
                closed = log_list(ui, v, "t", None, &pal, free);
                log_detail(ui.ctx(), v, "t", &pal);
            })
            .textures_delta
            .clear();
            closed
        };
        frame(&mut v, vec![], true);
        assert!(v.loaded, "the log took no copy");
        (v.detail, v.detail_top) = (Some(0), true);
        frame(&mut v, vec![], true);
        assert!(!frame(&mut v, vec![esc(true)], true), "Esc for the popup closed the log under it");
        assert!(v.detail.is_none(), "Esc left the popup open");
        assert!(!frame(&mut v, vec![esc(true)], true), "Esc held on the popup closed the log too");
        assert!(!frame(&mut v, vec![esc(false)], true), "the popup's Esc, released, closed the log");
        assert!(!frame(&mut v, vec![esc(true), esc(false)], false), "Esc held by a field, a menu or a dialog closed the log");
        assert!(!frame(&mut v, vec![esc(true)], true), "the log closed with Esc still down: its repeats would reach the terminal");
        assert!(!frame(&mut v, vec![esc(true)], true), "a held Esc's repeat closed the log");
        // armed, then View more opened while Esc is held: the repeats close the popup, the release leaves the log
        (v.detail, v.detail_top) = (Some(0), true);
        frame(&mut v, vec![], true);
        assert!(!frame(&mut v, vec![esc(true)], true), "a held Esc's repeat closed the log");
        assert!(v.detail.is_none(), "this test expects egui's Modal to close on a held Esc's repeat");
        assert!(!frame(&mut v, vec![esc(false)], true), "an Esc held while View more came and went closed the log on its release");
        // an arm whose release was lost (focus went to another window mid-press): the popup's own Esc leaves the log
        assert!(!frame(&mut v, vec![esc(true)], true), "Esc with nothing open closed the log on its press");
        frame(&mut v, vec![egui::Event::WindowFocused(false)], true);
        assert!(!frame(&mut v, vec![esc(false)], true), "an Esc released after the window lost focus closed the log");
        (v.detail, v.detail_top) = (Some(0), true);
        frame(&mut v, vec![], true);
        assert!(!frame(&mut v, vec![esc(true)], true));
        assert!(v.detail.is_none(), "Esc left the popup open");
        assert!(!frame(&mut v, vec![esc(false)], true), "an Esc pressed before the window lost focus closed the log under the popup");
        // one frame with Esc #1's release and Esc #2's press: closed only once #2 is up
        assert!(!frame(&mut v, vec![esc(true)], true));
        assert!(!frame(&mut v, vec![esc(false), esc(true)], true), "the log closed with the next Esc still down");
        // a dialog came during the hold, and a repeat closed it: the release leaves the log
        assert!(!frame(&mut v, vec![esc(true)], false));
        assert!(!frame(&mut v, vec![esc(true)], true));
        assert!(!frame(&mut v, vec![esc(false)], true), "an Esc held while a dialog came and went closed the log on its release");
        assert!(!frame(&mut v, vec![esc(true)], true));
        assert!(frame(&mut v, vec![esc(false)], true), "Esc with nothing open, released, left the log open");
        let _ = v.reader.stop.send(());
    }
}
