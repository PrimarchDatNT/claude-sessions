//! Drawing the grid: cells to shapes row by row, the rows that didn't change from a cache.
use crate::term::{PAD, Terminal, clock};
use crate::term::input::WHEEL_ANSWER;
use crate::term::look::Palette;
use alacritty_terminal::grid::Dimensions as _;
use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::vte::ansi::CursorShape;
use eframe::egui::{self, Color32, FontId, Rect, Vec2, pos2, vec2};
use eframe::emath::GuiRounding as _;
use std::collections::HashMap;

/// The braille spinner (Node's ora `dots`) drawn in place of the star of Claude's spinner line.
pub(super) const SPINNER: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];

/// Whether a row has the shape of Claude's spinner line (`✻ Calculating… (12s · ↓ 300 tokens)`): at its start a
/// star of the animation (`*` in place of `✳` off macOS), a space, then a word. Whether it is live is `Spin`'s.
pub(super) fn is_claude_spinner(row: &[CellLook]) -> bool {
    match row {
        [star, word, ..] => star.col == 0 && "·✢✳*✶✻✽".contains(star.c) && word.col == 2 && word.c.is_alphabetic(),
        _ => false,
    }
}

/// Claude's spinner line as seen over the frames: its words (up to the ellipsis or the parenthesis) and its star,
/// and when that star last changed.
pub(super) struct Spin {
    word: String,
    star: char,
    /// the times of the star's last two changes, older first
    changed: [f64; 2],
}

impl Default for Spin {
    fn default() -> Self {
        Self { word: String::new(), star: ' ', changed: [f64::NEG_INFINITY; 2] }
    }
}

impl Spin {
    /// The braille frame to draw in place of the star of a spinner-shaped `row` at `now`, or None: its star
    /// hasn't changed twice since its words were first seen, the last time within the last second, so Claude
    /// isn't animating it (the line that closes a turn,
    /// a claude stopped or gone mid-turn, another program's line of that shape, reduced motion).
    pub(super) fn frame(&mut self, row: &[CellLook], now: f64) -> Option<char> {
        let word: String = row[1..].iter().map(|c| c.c).take_while(|&c| c != '…' && c != '(').collect();
        if word != self.word {
            *self = Self { word, star: row[0].c, ..Self::default() };
        } else if row[0].c != self.star {
            self.star = row[0].c;
            self.changed = [self.changed[1], now];
        }
        (self.changed[0].is_finite() && now - self.changed[1] < 1.0).then(|| SPINNER[(now / 0.08) as usize % SPINNER.len()])
    }
}

/// One cell as the row cache sees it: everything that decides its pixels. Blank cells on the default
/// background are left out.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct CellLook {
    pub(super) col: u16,
    pub(super) c: char,
    /// combining characters drawn on it
    pub(super) zw: Option<Box<[char]>>,
    pub(super) fg: Color32,
    pub(super) bg: Color32,
    pub(super) bold: bool,
    pub(super) underline: bool,
    pub(super) wide: bool,
}

/// What turns a row's cells into shapes besides the cells: when any of it changes, every cached row goes.
#[derive(Clone, PartialEq)]
struct RowParams {
    cell: Vec2,
    advance: (f32, f32),
    font: FontId,
    bold: FontId,
    /// the second, half-opacity pass of font-thicken, this far right (0: none)
    thick: f32,
    bg: Color32,
    ppp: f32,
}

/// The shapes of the rows on screen, keyed by their cells. A row that didn't change, or only moved (output
/// scrolling up), is drawn from here: only new rows are laid out. While Claude works that is the spinner
/// line and the few lines below it, not the whole screen every frame.
#[derive(Default)]
pub(super) struct RowCache {
    params: Option<RowParams>,
    rows: HashMap<u64, CachedRow, rustc_hash::FxBuildHasher>,
    /// the pass that last drew this terminal, and egui's glyph atlas fill after it
    pass: u64,
    fill: f32,
    /// cells per screen row, reused every frame, and each row's key (0: empty)
    grid: Vec<Vec<CellLook>>,
    pub(super) keys: Vec<u64>,
    /// the rows the wheel moved, on their way
    pub(super) glide: crate::glide::Glide,
}

struct CachedRow {
    cells: Vec<CellLook>,
    /// relative to the row's top-left corner
    shapes: Vec<egui::Shape>,
    pass: u64,
}

/// A cached row shape at its place on screen. Not Shape::translate: on text that copies the galley and moves
/// every glyph in it, which cost more than laying the row out again.
pub(super) fn moved(s: &egui::Shape, d: Vec2) -> egui::Shape {
    use egui::Shape;
    match s {
        Shape::Text(t) => Shape::Text(egui::epaint::TextShape { pos: t.pos + d, ..t.clone() }),
        Shape::Rect(r) => Shape::Rect(egui::epaint::RectShape { rect: r.rect.translate(d), ..r.clone() }),
        Shape::LineSegment { points, stroke } => Shape::LineSegment { points: points.map(|p| p + d), stroke: *stroke },
        other => {
            let mut s = other.clone();
            s.translate(d);
            s
        }
    }
}

/// `row_shapes`' text run being gathered: first cell's x, the column after its last cell, color, bold
type TextRun = Option<(f32, u16, Color32, bool)>;

/// `row_shapes`' `draw`: text, x, the width to center it in, bold, color
type DrawText<'a> = dyn FnMut(&str, f32, Option<f32>, bool, Color32) + 'a;

/// One row's shapes, relative to its top-left corner: background spans, underlines, then text.
/// Text goes in runs of one color and weight, the blanks between words included, every glyph advanced by
/// exactly one cell (letter spacing makes up the font's advance to the whole-pixel cell). A glyph whose
/// advance isn't the font's own (a fallback font: ⏺ ✻, icons, wide characters) is drawn alone, centered in
/// its cell(s), so it can't push the rest of the line off the grid.
fn row_shapes(painter: &egui::Painter, cells: &[CellLook], p: &RowParams) -> Vec<egui::Shape> {
    use egui::Shape;
    let cell = p.cell;
    let width = |c: &CellLook| if c.wide { 2.0 * cell.x } else { cell.x };
    let mut out = Vec::new();

    // backgrounds and underlines: one shape per span of one color
    let mut spans: Vec<(f32, f32, Color32)> = Vec::new();
    let span = |spans: &mut Vec<(f32, f32, Color32)>, x0: f32, x1: f32, c: Color32| match spans.last_mut() {
        Some(last) if last.2 == c && (last.1 - x0).abs() < 0.01 => last.1 = x1,
        _ => spans.push((x0, x1, c)),
    };
    for c in cells.iter().filter(|c| c.bg != p.bg) {
        let x = c.col as f32 * cell.x;
        span(&mut spans, x, x + width(c), c.bg);
    }
    out.extend(spans.drain(..).map(|(x0, x1, c)| Shape::rect_filled(Rect::from_min_max(pos2(x0, 0.0), pos2(x1, cell.y)), 0.0, c)));
    for c in cells.iter().filter(|c| c.underline) {
        let x = c.col as f32 * cell.x;
        span(&mut spans, x, x + width(c), c.fg);
    }
    out.extend(spans.drain(..).map(|(x0, x1, c)| Shape::hline(x0..=x1, cell.y - 1.5, egui::Stroke::new(1.0, c))));

    // `text` with its first glyph's left edge at x (or centered in `center_w`); with p.thick, a second time
    // that far right at half opacity (sub-pixel, as the galley's leading space: galley positions are rounded
    // to pixels) to widen stems, like Ghostty's font-thicken
    let mut draw = |text: &str, x: f32, center_w: Option<f32>, bold: bool, c: Color32| {
        let (font_id, adv) = if bold { (&p.bold, p.advance.1) } else { (&p.font, p.advance.0) };
        let job = |lead: f32, c: Color32| {
            let format = egui::TextFormat { font_id: font_id.clone(), color: c, extra_letter_spacing: cell.x - adv, ..Default::default() };
            let mut j = egui::text::LayoutJob::default();
            j.append(text, lead, format);
            painter.layout_job(j)
        };
        let g = job(0.0, c);
        let x = match center_w {
            Some(w) => x + (w - (g.size().x - (cell.x - adv))) / 2.0,
            None => x,
        };
        if p.thick > 0.0 {
            out.push(Shape::galley(pos2(x, 0.0), job(p.thick, c.gamma_multiply(0.5)), c));
        }
        out.push(Shape::galley(pos2(x, 0.0), g, c));
    };
    // the run being gathered: its text, first cell's x, the column after its last cell, color, bold
    let mut run = String::new();
    let mut at: TextRun = None;
    let flush = |run: &mut String, at: &mut TextRun, draw: &mut DrawText<'_>| {
        if let Some((x, _, c, b)) = at.take() {
            draw(run.as_str(), x, None, b, c);
        }
        run.clear();
    };
    for c in cells.iter().filter(|c| c.c != ' ') {
        let (font_id, adv) = if c.bold { (&p.bold, p.advance.1) } else { (&p.font, p.advance.0) };
        let fits = !c.wide && (c.c.is_ascii() || (painter.ctx().fonts_mut(|f| f.glyph_width(font_id, c.c)) - adv).abs() < 0.01);
        if fits {
            match &mut at {
                Some((_, next, fg, b)) if *fg == c.fg && *b == c.bold && c.col >= *next => {
                    run.extend(std::iter::repeat_n(' ', (c.col - *next) as usize));
                    *next = c.col + 1;
                }
                _ => {
                    flush(&mut run, &mut at, &mut draw);
                    at = Some((c.col as f32 * cell.x, c.col + 1, c.fg, c.bold));
                }
            }
            run.push(c.c);
            run.extend(c.zw.iter().flat_map(|z| z.iter()));
        } else {
            flush(&mut run, &mut at, &mut draw);
            let mut s = String::from(c.c);
            s.extend(c.zw.iter().flat_map(|z| z.iter()));
            draw(&s, c.col as f32 * cell.x, Some(width(c)), c.bold, c.fg);
        }
    }
    flush(&mut run, &mut at, &mut draw);
    out
}

pub(super) fn right_trunc_chars(s: &str, n: usize) -> String {
    if s.chars().count() <= n { s.to_string() } else { s.chars().take(n - 1).collect::<String>() + "…" }
}

impl Terminal {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn paint(&mut self, ui: &egui::Ui, rect: Rect, font: &FontId, bold: &FontId, pal: &Palette, focused: bool, thicken: bool) {
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, pal.bg);
        let ctx = ui.ctx();
        let ppp = ctx.pixels_per_point();
        let origin = (rect.min + vec2(PAD, PAD)).round_to_pixels(ppp);
        let cell = self.cell;

        // the cells, copied out under the lock (the PTY thread waits on it); laid out after it is released
        let mut grid = std::mem::take(&mut self.rows.grid);
        let (cursor, mode, offset) = {
            let term = self.term.lock();
            let lines = term.screen_lines();
            grid.resize_with(lines, Vec::new);
            grid.iter_mut().for_each(Vec::clear);
            let content = term.renderable_content();
            let offset = content.display_offset as i32;
            let colors = content.colors;
            let sel = content.selection;
            for item in content.display_iter {
                let p = item.point;
                let Some(row) = usize::try_from(p.line.0 + offset).ok().filter(|&r| r < lines) else { continue };
                let flags = item.cell.flags;
                if flags.contains(Flags::WIDE_CHAR_SPACER) {
                    continue;
                }
                let bold = flags.contains(Flags::BOLD);
                let mut fg = pal.resolve(item.cell.fg, colors, bold);
                let mut bg = pal.resolve(item.cell.bg, colors, false);
                if flags.contains(Flags::INVERSE) {
                    std::mem::swap(&mut fg, &mut bg);
                }
                if flags.contains(Flags::DIM) {
                    fg = pal.resolve_faint(item.cell.fg, colors).unwrap_or_else(|| fg.gamma_multiply(0.66));
                }
                if sel.is_some_and(|s| s.contains(p)) {
                    bg = pal.selection;
                }
                let underline = flags.intersects(Flags::ALL_UNDERLINES);
                let mut c = item.cell.c;
                if flags.contains(Flags::HIDDEN) || c == '\0' {
                    c = ' ';
                }
                if c == ' ' && bg == pal.bg && !underline {
                    continue;
                }
                let zw = if c == ' ' { None } else { item.cell.zerowidth().map(Into::into) };
                let wide = flags.contains(Flags::WIDE_CHAR);
                grid[row].push(CellLook { col: p.column.0 as u16, c, zw, fg, bg, bold, underline, wide });
            }
            (content.cursor, content.mode, offset)
        };
        // Claude's spinner line, the lowest on screen and not in the scrollback: its star drawn as a braille
        // spinner, turning on the app's own clock, while Claude animates it
        if offset == 0 && let Some(row) = grid.iter_mut().rev().find(|r| is_claude_spinner(r)) && let Some(frame) = self.spin.frame(row, clock()) {
            row[0].c = frame;
            ctx.request_repaint_after(std::time::Duration::from_millis(80));
        }

        // second pass half a device pixel right at half opacity: against Ghostty with font-thicken (same text,
        // 1x screen) the same ink and contrast per glyph; at full opacity it looked too heavy
        let thick = if thicken { 0.5 / ppp } else { 0.0 };
        let params = RowParams { cell, advance: self.advance, font: font.clone(), bold: bold.clone(), thick, bg: pal.bg, ppp };
        let pass = ctx.cumulative_pass_nr();
        let fill = ctx.fonts(|f| f.font_atlas_fill_ratio());
        let cache = &mut self.rows;
        // Galleys point into egui's glyph atlas, which egui empties when it gets full (the fill drops). It may
        // also have been emptied during passes that didn't draw this terminal (another tab on screen).
        if cache.params.as_ref() != Some(&params) || pass != cache.pass + 1 || fill < cache.fill {
            cache.rows.clear();
            cache.glide.forget();
            cache.params = Some(params.clone());
        }
        cache.keys.clear();
        for cells in &grid {
            if cells.is_empty() {
                cache.keys.push(0);
                continue;
            }
            let key = {
                use std::hash::{Hash as _, Hasher as _};
                let mut h = rustc_hash::FxHasher::default();
                cells.hash(&mut h);
                h.finish().max(1)
            };
            cache.keys.push(key);
            if !cache.rows.get(&key).is_some_and(|r| r.cells == *cells) {
                let shapes = row_shapes(&painter, cells, &params);
                cache.rows.insert(key, CachedRow { cells: cells.clone(), shapes, pass });
            }
        }
        let RowCache { rows, keys, glide, .. } = cache;
        glide.step(keys, clock() - self.wheeled < WHEEL_ANSWER, ctx.input(|i| i.stable_dt).min(0.05));
        if glide.sliding() {
            ctx.request_repaint();
        }
        // (whole pixels: text between two of them is blurred)
        let slid = |lines: f32| (lines * cell.y * ppp).round() / ppp;
        let part = glide.part();
        let edge = |row: usize| origin.y + row as f32 * cell.y;
        let sliding = painter.with_clip_rect(rect.intersect(Rect::from_x_y_ranges(rect.x_range(), edge(part.start)..=edge(part.end))));
        let still = keys.iter().enumerate().map(|(i, key)| (*key, i as f32, if part.contains(&i) { &sliding } else { &painter }, glide.offset(i)));
        for (key, line, painter, off) in still.chain(glide.leaving().map(|(key, line)| (key, line, &sliding, 0.0))) {
            let Some(row) = rows.get_mut(&key) else { continue };
            row.pass = pass;
            let at = vec2(origin.x, origin.y + slid(line + off));
            for s in &row.shapes {
                painter.add(moved(s, at));
            }
        }
        cache.rows.retain(|_, r| r.pass == pass);
        cache.pass = pass;
        cache.fill = ctx.fonts(|f| f.font_atlas_fill_ratio());
        cache.grid = grid;

        for p in &self.hover_link {
            let row = p.line.0 + offset;
            let x = origin.x + p.column.0 as f32 * cell.x;
            let y = origin.y + (row as f32 + cache.glide.offset(row as usize)) * cell.y + cell.y - 1.5;
            painter.hline(x..=x + cell.x, y, egui::Stroke::new(1.0, pal.ansi[12]));
        }

        // cursor (Claude Code mostly hides it and draws its own) and IME preedit
        let cur = cursor;
        let crow = cur.point.line.0 + offset;
        let cpos = origin + vec2(cur.point.column.0 as f32 * cell.x, (crow as f32 + cache.glide.offset(crow as usize)) * cell.y);
        if !self.preedit.is_empty() {
            let g = painter.text(cpos, egui::Align2::LEFT_TOP, &self.preedit, font.clone(), pal.fg);
            painter.hline(g.left()..=g.right(), g.bottom() - 1.0, egui::Stroke::new(1.0, pal.fg));
        } else if mode.contains(TermMode::SHOW_CURSOR) && cur.shape != CursorShape::Hidden {
            let r = Rect::from_min_size(cpos, cell);
            match (focused, cur.shape) {
                (true, CursorShape::Beam) => {
                    painter.rect_filled(Rect::from_min_size(cpos, vec2(2.0, cell.y)), 0.0, pal.cursor);
                }
                (true, CursorShape::Underline) => {
                    painter.hline(r.x_range(), r.bottom() - 1.0, egui::Stroke::new(2.0, pal.cursor));
                }
                (true, _) => {
                    painter.rect_filled(r, 0.0, pal.cursor.gamma_multiply(0.75));
                }
                (false, _) => {
                    painter.rect_stroke(r, 0.0, egui::Stroke::new(1.0, pal.cursor), egui::StrokeKind::Inside);
                }
            }
        }
        if offset > 0 {
            let t = format!("↑ {offset} lines · Shift+PgDn or type to jump to the bottom");
            painter.text(rect.right_top() + vec2(-12.0, 8.0), egui::Align2::RIGHT_TOP, t, FontId::proportional(12.0), pal.ansi[8]);
        }
    }
}
