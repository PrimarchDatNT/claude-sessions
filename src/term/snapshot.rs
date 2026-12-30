//! The screen and its scrollback as the bytes that draw them again, for a restart.
use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::Dimensions as _;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::{Term, TermMode};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::vte::ansi::{Color as AColor, NamedColor, Rgb};

/// The look of a run of cells, as one SGR sequence.
#[derive(Clone, PartialEq)]
struct Sgr {
    fg: AColor,
    bg: AColor,
    flags: Flags,
    underline: Option<AColor>,
}

impl Sgr {
    const FLAGS: [(Flags, &'static str); 11] = [
        (Flags::BOLD, "1"),
        (Flags::DIM, "2"),
        (Flags::ITALIC, "3"),
        (Flags::UNDERLINE, "4"),
        (Flags::DOUBLE_UNDERLINE, "4:2"),
        (Flags::UNDERCURL, "4:3"),
        (Flags::DOTTED_UNDERLINE, "4:4"),
        (Flags::DASHED_UNDERLINE, "4:5"),
        (Flags::INVERSE, "7"),
        (Flags::HIDDEN, "8"),
        (Flags::STRIKEOUT, "9"),
    ];

    fn of(cell: &alacritty_terminal::term::cell::Cell) -> Self {
        let mask = Self::FLAGS.iter().fold(Flags::empty(), |m, (f, _)| m | *f);
        Sgr { fg: cell.fg, bg: cell.bg, flags: cell.flags & mask, underline: cell.underline_color() }
    }

    fn write(&self, out: &mut Vec<u8>) {
        use std::io::Write as _;
        out.extend_from_slice(b"\x1b[0");
        for (f, code) in Self::FLAGS {
            if self.flags.contains(f) {
                let _ = write!(out, ";{code}");
            }
        }
        let color = |out: &mut Vec<u8>, c: AColor, base: u16, bright: u16, ext: u16| {
            let _ = match c {
                AColor::Named(n) => match n as u16 {
                    i @ 0..=7 => write!(out, ";{}", base + i),
                    i @ 8..=15 => write!(out, ";{}", bright + i - 8),
                    i @ 259..=266 => write!(out, ";{}", base + i - 259), // DimBlack…: dim is a flag of its own
                    _ => Ok(()),                                       // the default color
                },
                AColor::Indexed(i) => write!(out, ";{ext};5;{i}"),
                AColor::Spec(Rgb { r, g, b }) => write!(out, ";{ext};2;{r};{g};{b}"),
            };
        };
        color(out, self.fg, 30, 90, 38);
        color(out, self.bg, 40, 100, 48);
        if let Some(c) = self.underline {
            color(out, c, 58, 58, 58);
        }
        out.push(b'm');
    }
}

/// The screen and scrollback of `term` as bytes that draw them again in a fresh Term of the same size, as VS
/// Code revives its terminals: every row with its colors and attributes (wrapped rows written in full, so they
/// wrap again), then the cursor and the modes the program set (bracketed paste, mouse, focus reports…).
pub fn ansi_snapshot<L: EventListener>(term: &Term<L>) -> Vec<u8> {
    use std::io::Write as _;
    let g = term.grid();
    let mode = *term.mode();
    let mut out = Vec::new();
    if mode.contains(TermMode::ALT_SCREEN) {
        out.extend_from_slice(b"\x1b[?1049h");
    }
    let (top, bottom, cols) = (-(g.history_size() as i32), g.screen_lines() as i32 - 1, g.columns());
    let blank = |c: &alacritty_terminal::term::cell::Cell| {
        c.c == ' ' && c.bg == AColor::Named(NamedColor::Background) && c.zerowidth().is_none() && !c.flags.intersects(Flags::INVERSE | Flags::ALL_UNDERLINES | Flags::STRIKEOUT)
    };
    let plain = Sgr { fg: AColor::Named(NamedColor::Foreground), bg: AColor::Named(NamedColor::Background), flags: Flags::empty(), underline: None };
    let mut cur = plain.clone();
    for line in top..=bottom {
        let row = &g[Line(line)];
        let wrapped = row[Column(cols - 1)].flags.contains(Flags::WRAPLINE);
        let end = if wrapped { cols } else { (0..cols).rev().find(|&c| !blank(&row[Column(c)])).map_or(0, |c| c + 1) };
        for col in 0..end {
            let cell = &row[Column(col)];
            if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            let sgr = Sgr::of(cell);
            if sgr != cur {
                sgr.write(&mut out);
                cur = sgr;
            }
            let mut buf = [0u8; 4];
            out.extend_from_slice((if cell.c == '\0' { ' ' } else { cell.c }).encode_utf8(&mut buf).as_bytes());
            for z in cell.zerowidth().unwrap_or_default() {
                out.extend_from_slice(z.encode_utf8(&mut buf).as_bytes());
            }
        }
        if line < bottom && !wrapped {
            // plain first: a line scrolled in takes the background in effect
            if cur != plain {
                out.extend_from_slice(b"\x1b[0m");
                cur = plain.clone();
            }
            out.extend_from_slice(b"\r\n");
        }
    }
    let cursor = g.cursor.point;
    let _ = write!(out, "\x1b[0m\x1b[{};{}H", cursor.line.0 + 1, cursor.column.0 + 1);
    let modes = [
        (TermMode::SHOW_CURSOR, "?25"),
        (TermMode::APP_CURSOR, "?1"),
        (TermMode::ORIGIN, "?6"),
        (TermMode::LINE_WRAP, "?7"),
        (TermMode::MOUSE_REPORT_CLICK, "?1000"),
        (TermMode::MOUSE_DRAG, "?1002"),
        (TermMode::MOUSE_MOTION, "?1003"),
        (TermMode::FOCUS_IN_OUT, "?1004"),
        (TermMode::UTF8_MOUSE, "?1005"),
        (TermMode::SGR_MOUSE, "?1006"),
        (TermMode::ALTERNATE_SCROLL, "?1007"),
        (TermMode::URGENCY_HINTS, "?1042"),
        (TermMode::BRACKETED_PASTE, "?2004"),
        (TermMode::INSERT, "4"),
        (TermMode::LINE_FEED_NEW_LINE, "20"),
    ];
    for (m, code) in modes {
        if mode.contains(m) != TermMode::default().contains(m) {
            let _ = write!(out, "\x1b[{code}{}", if mode.contains(m) { 'h' } else { 'l' });
        }
    }
    if mode.contains(TermMode::APP_KEYPAD) {
        out.extend_from_slice(b"\x1b=");
    }
    let kitty = [TermMode::DISAMBIGUATE_ESC_CODES, TermMode::REPORT_EVENT_TYPES, TermMode::REPORT_ALTERNATE_KEYS, TermMode::REPORT_ALL_KEYS_AS_ESC, TermMode::REPORT_ASSOCIATED_TEXT]
        .iter()
        .enumerate()
        .filter(|(_, m)| mode.contains(**m))
        .fold(0, |n, (i, _)| n | 1 << i);
    if kitty != 0 {
        let _ = write!(out, "\x1b[>{kitty}u");
    }
    out
}

#[cfg(test)]
mod snapshot_tests {
    use super::*;
    use crate::term::Size;
    use alacritty_terminal::term::Config;
    use alacritty_terminal::event::VoidListener;

    fn term(cols: usize, lines: usize, bytes: &[u8]) -> Term<VoidListener> {
        let mut t = Term::new(Config::default(), &Size { cols, lines }, VoidListener);
        let mut p: alacritty_terminal::vte::ansi::Processor = alacritty_terminal::vte::ansi::Processor::new();
        p.advance(&mut t, bytes);
        t
    }

    /// Every cell (scrollback too) as "line,column: what it holds".
    fn cells(t: &Term<VoidListener>) -> Vec<String> {
        let g = t.grid();
        (-(g.history_size() as i32)..g.screen_lines() as i32)
            .flat_map(|l| {
                (0..g.columns()).map(move |c| {
                    let cell = &g[Line(l)][Column(c)];
                    format!("{l},{c}: {:?} {:?} {:?} {:?} {:?} {:?}", cell.c, cell.fg, cell.bg, cell.flags, cell.zerowidth(), cell.underline_color())
                })
            })
            .collect()
    }

    fn same(a: &Term<VoidListener>, b: &Term<VoidListener>) {
        let (ca, cb) = (cells(a), cells(b));
        if let Some(i) = (0..ca.len().max(cb.len())).find(|&i| ca.get(i) != cb.get(i)) {
            panic!("first difference:\n  before {:?}\n  after  {:?}", ca.get(i), cb.get(i));
        }
    }

    /// Snapshot, then draw it in a fresh terminal: the same cells (scrollback too), cursor and modes.
    #[test]
    fn a_snapshot_draws_the_same_screen_again() {
        let mut input = Vec::new();
        for i in 0..30 {
            input.extend(format!("line {i} \x1b[1;31mbold red\x1b[0m \x1b[38;5;208m208\x1b[48;2;1;2;3m rgb bg\x1b[0m\r\n").bytes());
        }
        input.extend("\x1b[3;4:3;58;5;99mcurly\x1b[0m 中文 e\u{301} \x1b[7minv\x1b[0m\r\n".bytes());
        input.extend(format!("{}\r\n", "w".repeat(25)).bytes()); // wraps once at 20 columns
        input.extend(b"\x1b[2mdim\x1b[0m\x1b[?2004h\x1b[?1004h\x1b[?1006h\x1b[?1000h\x1b[?25l\x1b[5;7H");
        let a = term(20, 8, &input);
        let b = term(20, 8, &ansi_snapshot(&a));
        same(&a, &b);
        assert_eq!(a.grid().cursor.point, b.grid().cursor.point);
        assert_eq!(*a.mode(), *b.mode());
        assert!(a.grid().history_size() > 10, "the scrollback is part of it");
    }

    #[test]
    fn the_alternate_screen_comes_back_on_the_alternate_screen() {
        let a = term(20, 5, b"main\r\n\x1b[?1049h\x1b[Hfull screen app");
        let b = term(20, 5, &ansi_snapshot(&a));
        assert!(b.mode().contains(TermMode::ALT_SCREEN));
        same(&a, &b);
    }
}
