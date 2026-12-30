//! The terminal as a widget: the pointer, the wheel, the selection and the keys, then its drawing (paint.rs).
use crate::term::{PAD, Size, Terminal, clock};
use crate::term::keys::{Button, click_bytes, drags_to_program, key_bytes, left_button_bytes, notch_lines, wheel_bytes};
use crate::term::links::{To, link_at, open_url};
use crate::term::look::Palette;
use crate::term::paint::right_trunc_chars;
use alacritty_terminal::event::WindowSize;
use alacritty_terminal::event_loop::Msg;
use alacritty_terminal::grid::Scroll;
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::TermMode;
use eframe::egui::{self, Color32, FontId, Pos2, Rect, Sense, pos2, vec2};

/// Rows that move this soon (s) after the wheel turned are its doing, and slide (src/glide.rs). Claude answers in 3 to
/// 5 ms, a busy machine later.
pub(super) const WHEEL_ANSWER: f64 = 0.3;

/// A selection dragged past the top or bottom scrolls the view this often (s): one line, plus one per cell
/// height the pointer is beyond the edge.
const DRAG_SCROLL_EVERY: f64 = 0.03;

#[cfg(target_os = "macos")]
fn wl_paste() -> Option<String> {
    let s = arboard::Clipboard::new().ok()?.get_text().ok()?;
    (!s.is_empty()).then_some(s)
}

#[cfg(not(target_os = "macos"))]
fn wl_paste() -> Option<String> {
    use std::io::Read;
    use wl_clipboard_rs::paste::{ClipboardType, MimeType, Seat, get_contents};
    let (mut pipe, _) = get_contents(ClipboardType::Regular, Seat::Unspecified, MimeType::Text).ok()?;
    let mut s = String::new();
    pipe.read_to_string(&mut s).ok()?;
    (!s.is_empty()).then_some(s)
}

impl Terminal {
    fn point_at(&self, rect: Rect, pos: Pos2, offset: usize) -> (Point, Side) {
        let x = ((pos.x - rect.left() - PAD) / self.cell.x).max(0.0);
        let col = (x as usize).min(self.size.0.saturating_sub(1));
        let row = (((pos.y - rect.top() - PAD) / self.cell.y).max(0.0) as usize).min(self.size.1.saturating_sub(1));
        let side = if x.fract() < 0.5 { Side::Left } else { Side::Right };
        (Point::new(Line(row as i32 - offset as i32), Column(col)), side)
    }

    /// The screen cell (1-based col, row) under `pos`, held to the grid: past the top it is row 1, past the
    /// bottom the last row, as other terminals report a drag that left the window.
    pub(super) fn cell_at(&self, rect: Rect, pos: Pos2) -> (usize, usize) {
        let (pt, _) = self.point_at(rect, pos, 0);
        (pt.column.0 + 1, pt.line.0.max(0) as usize + 1)
    }

    /// Hands the left button to the program (`drags_to_program`): the press on the terminal, each move to
    /// another cell while it is held (also outside the window: past the top as row 1, so Claude keeps
    /// scrolling up while the selection grows), and the release wherever it happens.
    fn forward_left_button(&mut self, ui: &egui::Ui, resp: &egui::Response, rect: Rect, mode: TermMode, alt: bool) {
        let events = ui.input(|i| i.events.clone());
        let mut released = false;
        for e in events {
            match e {
                egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: true, .. }
                    if self.app_drag.is_none() && resp.hovered() =>
                {
                    let cell = self.cell_at(rect, pos);
                    self.term.lock().selection = None;
                    if let Some(b) = left_button_bytes(mode, Button::Press, cell.0, cell.1, alt) {
                        self.write(b);
                    }
                    self.app_drag = Some(cell);
                }
                egui::Event::PointerMoved(pos) => {
                    if let Some(last) = self.app_drag {
                        let cell = self.cell_at(rect, pos);
                        if cell != last {
                            if let Some(b) = left_button_bytes(mode, Button::Drag, cell.0, cell.1, alt) {
                                self.write(b);
                            }
                            self.app_drag = Some(cell);
                        }
                    }
                }
                egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: false, .. }
                    if self.app_drag.is_some() =>
                {
                    self.app_drag = None;
                    let cell = self.cell_at(rect, pos);
                    if let Some(b) = left_button_bytes(mode, Button::Release, cell.0, cell.1, alt) {
                        self.write(b);
                    }
                    released = true;
                }
                _ => {}
            }
        }
        // the release went elsewhere (another tab took the frame, the window lost the pointer): end the drag
        // where it was, so the program doesn't wait for it
        if !released
            && !ui.input(|i| i.pointer.primary_down())
            && let Some((col, row)) = self.app_drag.take()
            && let Some(b) = left_button_bytes(mode, Button::Release, col, row, alt)
        {
            self.write(b);
        }
    }

    /// Draws the terminal into the remaining space and feeds it input while focused.
    /// `thicken`: heavier glyphs, as Ghostty's font-thicken.
    pub fn ui(&mut self, ui: &mut egui::Ui, font: &FontId, bold: &FontId, pal: &Palette, thicken: bool) -> egui::Response {
        let ctx = ui.ctx().clone();
        self.drain_events(&ctx, pal);
        let rect = ui.available_rect_before_wrap();
        let resp = ui.allocate_rect(rect, Sense::click_and_drag());
        let id = resp.id;

        // cell size from the font, grid size from the rect
        let (cw, cwb, ch) = ui.fonts_mut(|f| (f.glyph_width(font, 'M'), f.glyph_width(bold, 'M'), f.row_height(font)));
        // whole device pixels per cell, like Ghostty and Konsole: every glyph then starts on a pixel boundary
        // (a 9.6 px cell put glyphs at fractional positions: blurry, uneven text on a 1x screen)
        let ppp = ui.ctx().pixels_per_point();
        let snap = |v: f32| ((v * ppp).round() / ppp).max(1.0);
        self.cell = vec2(snap(cw), snap(ch));
        self.advance = (cw, cwb);
        let cols = (((rect.width() - 2.0 * PAD) / self.cell.x) as usize).max(10);
        let lines = (((rect.height() - 2.0 * PAD) / self.cell.y) as usize).max(3);
        if (cols, lines) != self.size {
            self.size = (cols, lines);
            self.term.lock().resize(Size { cols, lines });
            let _ = self.sender.send(Msg::Resize(WindowSize {
                num_lines: lines as u16,
                num_cols: cols as u16,
                cell_width: self.cell.x as u16,
                cell_height: self.cell.y as u16,
            }));
        }

        if self.focus_next || resp.clicked() || resp.drag_started() {
            resp.request_focus();
            self.focus_next = false;
        }
        ui.memory_mut(|m| {
            m.set_focus_lock_filter(id, egui::EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true })
        });
        let focused = resp.has_focus();

        // selection: drag, double-click = word, triple-click = line. Local (selecting works without Shift),
        // except in a program on the alternate screen that asked for drag reports (`drags_to_program`: Claude's
        // full-screen view selects, scrolls the conversation when the drag reaches the top or bottom, and copies
        // on release by itself): there the left button goes to it, and Shift still selects here. A local
        // selection is copied as soon as the mouse is released, because Claude redraws all the time and a
        // selection may not survive until a key press. A plain click (no drag) does go to a program that asked
        // for mouse reports: Claude's "Jump to bottom" pill, etc.
        let offset = self.term.lock().grid().display_offset();
        // this window's time (reset by `rebind` for the next window)
        let now = ui.input(|i| i.time);
        let mode = *self.term.lock().mode();
        let mods = ui.input(|i| i.modifiers);
        // a press here ends the program's selection too (Claude clears its highlight on a click); with Ctrl/⌘ (a link)
        // or Shift (a selection here) the press never reaches the program
        if resp.hovered() && !mods.shift && !mods.command && ui.input(|i| i.pointer.primary_pressed()) {
            self.program_copy = None;
        }
        if self.app_drag.is_some() || (drags_to_program(mode) && !mods.shift && !mods.command) {
            self.forward_left_button(ui, &resp, rect, mode, mods.alt);
        } else if resp.triple_clicked() || resp.double_clicked() {
            if let Some(p) = resp.interact_pointer_pos() {
                let (pt, side) = self.point_at(rect, p, offset);
                let ty = if resp.triple_clicked() { SelectionType::Lines } else { SelectionType::Semantic };
                self.term.lock().selection = Some(Selection::new(ty, pt, side));
                self.copy_selection(&ctx, now);
            }
        } else if resp.drag_started_by(egui::PointerButton::Primary) {
            if let Some(p) = resp.interact_pointer_pos() {
                let (pt, side) = self.point_at(rect, p, offset);
                self.term.lock().selection = Some(Selection::new(SelectionType::Simple, pt, side));
            }
        } else if resp.dragged_by(egui::PointerButton::Primary) {
            if let Some(p) = resp.interact_pointer_pos() {
                // dragged past the top or bottom (into the padding or beyond): the view scrolls through the
                // scrollback and the selection follows, faster the farther the pointer is, also while it stays
                let over = if p.y < rect.top() + PAD {
                    p.y - (rect.top() + PAD)
                } else if p.y > rect.bottom() - PAD {
                    p.y - (rect.bottom() - PAD)
                } else {
                    0.0
                };
                let mut offset = offset;
                if over != 0.0 {
                    if now - self.drag_scrolled >= DRAG_SCROLL_EVERY {
                        let n = 1 + (over.abs() / self.cell.y) as i32;
                        let mut t = self.term.lock();
                        t.scroll_display(Scroll::Delta(if over < 0.0 { n } else { -n }));
                        offset = t.grid().display_offset();
                        self.drag_scrolled = now;
                    }
                    ctx.request_repaint_after(std::time::Duration::from_secs_f64(DRAG_SCROLL_EVERY));
                }
                let (pt, side) = self.point_at(rect, p, offset);
                if let Some(sel) = self.term.lock().selection.as_mut() {
                    sel.update(pt, side);
                }
            }
        } else if resp.drag_stopped_by(egui::PointerButton::Primary) {
            self.copy_selection(&ctx, now);
        } else if resp.clicked() && ui.input(|i| i.modifiers.command) {
            // ⌘+click (Ctrl+click elsewhere) opens the link under the pointer
            if let Some(p) = resp.interact_pointer_pos() {
                let (pt, _) = self.point_at(rect, p, offset);
                let link = link_at(&self.term.lock(), pt); // not locked as the link is opened
                match link.map(|l| l.to) {
                    Some(To::Url(url)) => {
                        open_url(&url);
                        self.notice = Some((format!("Opening {}", right_trunc_chars(&url, 60)), now));
                    }
                    Some(To::Page(path)) => self.page_asked = Some(path),
                    None => {}
                }
            }
        } else if resp.clicked() {
            self.term.lock().selection = None;
            let (mode, mods) = (*self.term.lock().mode(), ui.input(|i| i.modifiers));
            if let (Some(p), 0, false) = (resp.interact_pointer_pos(), offset, mods.shift) {
                let (pt, _) = self.point_at(rect, p, 0);
                if let Some(bytes) = click_bytes(mode, pt.column.0 + 1, pt.line.0.max(0) as usize + 1, mods.alt) {
                    self.write(bytes);
                }
            }
        }
        // link under the pointer while the modifier is held: underline + hand cursor
        self.hover_link.clear();
        if ui.input(|i| i.modifiers.command) && let Some(p) = resp.hover_pos() {
            let (pt, _) = self.point_at(rect, p, offset);
            if let Some(link) = link_at(&self.term.lock(), pt) {
                self.hover_link = link.cells;
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
        }
        resp.context_menu(|ui| {
            // the selection here, else what the program copied of its own (Claude's full-screen view)
            let local = self.term.lock().selection_to_string().is_some_and(|s| !s.is_empty());
            if ui.add_enabled(local || self.program_copy.is_some(), egui::Button::new("Copy")).clicked() {
                if local {
                    self.copy_selection(&ctx, now);
                } else if let Some(t) = self.program_copy.clone() {
                    self.notice = Some((format!("Copied {} characters", t.chars().count()), now));
                    ctx.copy_text(t);
                }
                self.focus_next = true;
                ui.close();
            }
            if ui.button("Paste").clicked() {
                if let Some(t) = wl_paste() {
                    self.paste(&t);
                }
                self.focus_next = true;
                ui.close();
            }
        });

        if focused {
            self.handle_input(&ctx, rect);
        }
        if resp.hovered() {
            // wheel → scrollback (or arrow keys in full-screen apps)
            let turned: Vec<_> = ui.input(|i| i.events.iter().filter_map(|e| if let egui::Event::MouseWheel { unit, delta, .. } = e { Some((*unit, delta.y)) } else { None }).collect());
            let program = !turned.is_empty() && self.term.lock().mode().intersects(TermMode::MOUSE_MODE);
            let lines: f32 = turned.into_iter().map(|(unit, y)| match unit {
                egui::MouseWheelUnit::Line => notch_lines(y, cfg!(target_os = "macos"), program),
                egui::MouseWheelUnit::Page => y * self.size.1 as f32,
                egui::MouseWheelUnit::Point => y / self.cell.y, // a trackpad: with the finger
            }).sum();
            self.scroll_acc += lines;
            let n = self.scroll_acc.trunc() as i32;
            if n != 0 {
                self.scroll_acc -= n as f32;
                self.wheeled = clock();
                let mode = *self.term.lock().mode();
                let pos = ui.input(|i| i.pointer.hover_pos()).unwrap_or(rect.center());
                let (pt, _) = self.point_at(rect, pos, 0);
                if let Some(bytes) = wheel_bytes(mode, n, pt.column.0 + 1, pt.line.0.max(0) as usize + 1) {
                    self.write(bytes);
                } else {
                    self.term.lock().scroll_display(Scroll::Delta(n));
                }
            }
        }

        self.paint(ui, rect, font, bold, pal, focused, thicken);
        if let Some((msg, t)) = &self.notice {
            if now - t < 1.6 {
                let pos = rect.right_top() + vec2(-14.0, 10.0);
                let g = ui.painter().layout_no_wrap(msg.clone(), FontId::proportional(12.5), pal.fg);
                let r = egui::Rect::from_min_size(pos - vec2(g.size().x + 20.0, 0.0), g.size() + vec2(20.0, 10.0));
                ui.painter().rect_filled(r, 6.0, Color32::from_rgb(0x26, 0x26, 0x28));
                ui.painter().galley(r.min + vec2(10.0, 5.0), g, pal.fg);
                ctx.request_repaint_after(std::time::Duration::from_millis(200));
            } else {
                self.notice = None;
            }
        }
        resp
    }

    fn handle_input(&mut self, ctx: &egui::Context, rect: Rect) {
        let (events, mods) = ctx.input(|i| (i.events.clone(), i.modifiers));
        let mode = *self.term.lock().mode();
        let mut out: Vec<u8> = Vec::new();
        for e in events {
            match e {
                egui::Event::Text(t) => {
                    // Alt+key = ESC key. On macOS the ⌥ set as Alt (App::new) arrives here as the plain key ("b"),
                    // the other ⌥ as the character it types ("∫"), which goes out as is
                    if mods.alt && !mods.ctrl && (!cfg!(target_os = "macos") || t.is_ascii()) {
                        out.push(0x1b);
                    }
                    out.extend(t.as_bytes());
                }
                egui::Event::Ime(egui::ImeEvent::Commit(t)) => {
                    self.preedit.clear();
                    out.extend(t.as_bytes());
                }
                egui::Event::Ime(egui::ImeEvent::Preedit { text, .. }) => self.preedit = text,
                egui::Event::Ime(egui::ImeEvent::DeleteSurrounding { before_chars, .. }) => {
                    out.extend(std::iter::repeat_n(0x7f, before_chars));
                }
                egui::Event::Paste(t) => {
                    if mode.contains(TermMode::BRACKETED_PASTE) {
                        out.extend(format!("\x1b[200~{}\x1b[201~", t.replace('\x1b', "")).as_bytes());
                    } else {
                        out.extend(t.replace("\r\n", "\r").replace('\n', "\r").as_bytes());
                    }
                }
                egui::Event::Copy => {
                    let sel = self.term.lock().selection_to_string().filter(|s| !s.is_empty());
                    match sel {
                        Some(s) => {
                            ctx.copy_text(s);
                            self.term.lock().selection = None;
                        }
                        None if cfg!(target_os = "macos") => {}
                        None => out.push(0x03),
                    }
                }
                egui::Event::Cut if cfg!(target_os = "macos") => {
                    if let Some(s) = self.term.lock().selection_to_string().filter(|s| !s.is_empty()) {
                        ctx.copy_text(s);
                    }
                }
                egui::Event::Cut => out.push(0x18),
                egui::Event::MiddleClickPaste { text, .. } => {
                    if mode.contains(TermMode::BRACKETED_PASTE) {
                        out.extend(format!("\x1b[200~{}\x1b[201~", text.replace('\x1b', "")).as_bytes());
                    } else {
                        out.extend(text.replace('\n', "\r").as_bytes());
                    }
                }
                // only an image on the clipboard: Claude Code reads it itself on ^V
                egui::Event::PasteImage(_) => out.push(0x16),
                egui::Event::Key { key: egui::Key::C, pressed: true, modifiers, .. } if modifiers.ctrl && modifiers.shift => {
                    if let Some(s) = self.term.lock().selection_to_string().filter(|s| !s.is_empty()) {
                        ctx.copy_text(s);
                    }
                }
                egui::Event::Key { key: egui::Key::V, pressed: true, modifiers, .. } if modifiers.ctrl && modifiers.shift => {
                    if let Some(t) = wl_paste() {
                        if mode.contains(TermMode::BRACKETED_PASTE) {
                            out.extend(format!("\x1b[200~{}\x1b[201~", t.replace('\x1b', "")).as_bytes());
                        } else {
                            out.extend(t.replace('\n', "\r").as_bytes());
                        }
                    }
                }
                egui::Event::Key { key, pressed: true, modifiers, .. } => {
                    if let Some(b) = key_bytes(key, modifiers, mode) {
                        out.extend(b);
                    }
                }
                _ => {}
            }
        }
        if !out.is_empty() {
            self.program_copy = None;
            let mut t = self.term.lock();
            if t.grid().display_offset() != 0 {
                t.scroll_display(Scroll::Bottom);
            }
            drop(t);
            self.write(out);
        }
        // IME window follows the cursor
        let cur = self.term.lock().renderable_content().cursor.point;
        let off = self.term.lock().grid().display_offset() as i32;
        let pos = pos2(
            rect.left() + PAD + cur.column.0 as f32 * self.cell.x,
            rect.top() + PAD + (cur.line.0 + off) as f32 * self.cell.y,
        );
        let cursor_rect = Rect::from_min_size(pos, vec2(2.0, self.cell.y));
        ctx.output_mut(|o| {
            o.ime = Some(egui::output::IMEOutput {
                purpose: Default::default(),
                rect,
                cursor_rect,
                should_interrupt_composition: false,
            })
        });
    }

    fn copy_selection(&mut self, ctx: &egui::Context, now: f64) {
        let text = self.term.lock().selection_to_string().filter(|s| !s.trim().is_empty());
        if let Some(t) = text {
            let n = t.chars().count();
            ctx.copy_text(t.clone());
            ctx.output_mut(|o| o.commands.push(egui::OutputCommand::TextSelectionSettled(t)));
            self.notice = Some((format!("Copied {n} characters"), now));
        }
    }
}
