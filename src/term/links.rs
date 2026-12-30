//! Links in the text: web pages for the system to open, .md files for the app to draw.
use crate::term::Listener;
use crate::term::process::launch;
use alacritty_terminal::grid::Dimensions as _;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::Term;
use alacritty_terminal::term::cell::Flags;

#[derive(Clone, PartialEq, Debug)]
pub enum To {
    /// for the system to open
    Url(String),
    /// a .md file, as written: the app draws it
    Page(String),
}

impl To {
    fn url(url: String) -> To {
        let path = url.get(..7).filter(|s| s.eq_ignore_ascii_case("file://")).and_then(|_| file_path(&url[7..]));
        path.filter(|p| crate::md::is_page(p)).map_or(To::Url(url), To::Page)
    }
}

/// The path in what follows `file://` (a host, then the path, its odd characters as %20).
fn file_path(rest: &str) -> Option<String> {
    let path = rest[rest.find('/')?..].split(['#', '?']).next()?.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    while i < path.len() {
        let hex = path.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok());
        match hex.filter(|_| path[i] == b'%') {
            Some(c) => (out.push(c), i += 3),
            None => (out.push(path[i]), i += 1),
        };
    }
    String::from_utf8(out).ok()
}

pub struct Link {
    pub to: To,
    /// grid points of its characters (line as in the grid: negative = scrollback)
    pub cells: Vec<Point>,
}

/// Schemes ⌘+click may open: web pages and local files, nothing that launches other apps.
fn openable(url: &str) -> bool {
    ["https://", "http://", "file://"].iter().any(|s| url.len() > s.len() && url[..s.len()].eq_ignore_ascii_case(s))
}

pub(super) fn open_url(url: &str) {
    let opener = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    let mut cmd = std::process::Command::new(opener);
    cmd.arg(url);
    launch(cmd);
}

/// The link at a grid point: the cell's OSC 8 hyperlink, else an http(s)/file URL or the path of a .md file written in
/// the text of its line (soft-wrapped rows joined, so one the terminal wrapped is found whole).
pub fn link_at(term: &Term<Listener>, pt: Point) -> Option<Link> {
    let grid = term.grid();
    let (top, bottom) = (-(grid.history_size() as i32), grid.screen_lines() as i32 - 1);
    let cols = grid.columns();
    if pt.line.0 < top || pt.line.0 > bottom || pt.column.0 >= cols {
        return None;
    }
    let wraps = |l: i32| grid[Line(l)][Column(cols - 1)].flags.contains(Flags::WRAPLINE);
    if let Some(h) = grid[pt.line][pt.column].hyperlink() {
        let uri = h.uri().to_string();
        if !openable(&uri) {
            return None;
        }
        // every cell around it carrying the same link
        let mut cells = vec![];
        let (mut l0, mut l1) = (pt.line.0, pt.line.0);
        while l0 > top && wraps(l0 - 1) {
            l0 -= 1;
        }
        while l1 < bottom && wraps(l1) {
            l1 += 1;
        }
        for l in l0..=l1 {
            for c in 0..cols {
                if grid[Line(l)][Column(c)].hyperlink().is_some_and(|x| x.uri() == uri) {
                    cells.push(Point::new(Line(l), Column(c)));
                }
            }
        }
        return Some(Link { to: To::url(uri), cells });
    }
    // the logical line around the point, one char per cell (wide-char spacers skipped)
    let (mut l0, mut l1) = (pt.line.0, pt.line.0);
    while l0 > top && wraps(l0 - 1) {
        l0 -= 1;
    }
    while l1 < bottom && wraps(l1) {
        l1 += 1;
    }
    let mut chars: Vec<char> = vec![];
    let mut at: Vec<Point> = vec![];
    let mut click = None;
    for l in l0..=l1 {
        for c in 0..cols {
            let cell = &grid[Line(l)][Column(c)];
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            if l == pt.line.0 && c == pt.column.0 {
                click = Some(chars.len());
            }
            chars.push(cell.c);
            at.push(Point::new(Line(l), Column(c)));
        }
    }
    let click = click?;
    let link = |(a, b): (usize, usize), to: fn(String) -> To| Link { to: to(chars[a..b].iter().collect()), cells: at[a..b].to_vec() };
    url_span(&chars, click).map(|s| link(s, To::url)).or_else(|| page_span(&chars, click).map(|s| link(s, To::Page)))
}

/// The path of a .md file in `chars` that covers index `i`, as a char range: "docs/guide.md" of `(docs/guide.md:17)`.
fn page_span(chars: &[char], i: usize) -> Option<(usize, usize)> {
    let stop = |c: char| c.is_whitespace() || c == '\0' || "<>\"'`|(){}[]*,;:=#…“”‘’".contains(c) || ('\u{2500}'..='\u{259f}').contains(&c);
    if stop(*chars.get(i)?) {
        return None;
    }
    let mut start = chars[..i].iter().rposition(|&c| stop(c)).map_or(0, |k| k + 1);
    let mut end = chars[i..].iter().position(|&c| stop(c)).map_or(chars.len(), |k| i + k);
    // Claude's @docs/guide.md; the end of a sentence
    start += chars[start..end].iter().take_while(|&&c| c == '@').count();
    end -= chars[start..end].iter().rev().take_while(|&&c| ".!?".contains(c)).count();
    let path: String = chars.get(start..end)?.iter().collect();
    let named = path.rsplit('/').next().is_some_and(|n| !n.starts_with('.'));
    ((start..end).contains(&i) && named && crate::md::is_page(&path)).then_some((start, end))
}

/// The http(s)/file URL in `chars` that covers index `i`, as a char range.
fn url_span(chars: &[char], i: usize) -> Option<(usize, usize)> {
    let stop = |c: char| c.is_whitespace() || c == '\0' || "<>\"'`|{}^\\".contains(c) || ('\u{2500}'..='\u{259f}').contains(&c);
    let mut start = i;
    while start > 0 && !stop(chars[start - 1]) {
        start -= 1;
    }
    let mut end = i;
    while end < chars.len() && !stop(chars[end]) {
        end += 1;
    }
    if start >= end {
        return None;
    }
    // the scheme may sit after other text in the same word, e.g. (https://…) or url=https://…
    let word: String = chars[start..end].iter().collect::<String>().to_ascii_lowercase();
    let off = ["https://", "http://", "file://"].iter().filter_map(|s| word.find(s)).min()?;
    let start = start + word[..off].chars().count();
    if i < start {
        return None;
    }
    // trailing punctuation belongs to the sentence; a closing paren only when it has no partner in the URL
    while end > start {
        let c = chars[end - 1];
        let count = |x: char| chars[start..end].iter().filter(|&&y| y == x).count();
        if ".,;:!?".contains(c) || (c == ')' && count(')') > count('(')) || (c == ']' && count(']') > count('[')) {
            end -= 1;
        } else {
            break;
        }
    }
    (i < end && end - start > 8).then_some((start, end))
}

#[cfg(test)]
mod link_tests {
    use super::url_span;

    fn url(text: &str, at: &str) -> Option<String> {
        let chars: Vec<char> = text.chars().collect();
        let i = text[..text.find(at).unwrap()].chars().count();
        url_span(&chars, i).map(|(a, b)| chars[a..b].iter().collect())
    }

    #[test]
    fn links_on_a_real_grid() {
        use super::{Listener, To, link_at};
        use crate::term::Size;
        use alacritty_terminal::index::{Column, Line, Point};
        use alacritty_terminal::term::{Config, Term};
        use alacritty_terminal::vte::ansi::Processor;
        use std::sync::atomic::AtomicBool;
        use std::sync::{Arc, mpsc::channel};
        let (tx, _rx) = channel();
        let (wake, _wrx) = channel();
        let listener = Listener { tx, wake, shown: Arc::new(AtomicBool::new(false)) };
        let mut term = Term::new(Config::default(), &Size { cols: 20, lines: 6 }, listener);
        let mut vt: Processor = Processor::new();
        // a URL the terminal soft-wraps over two rows, then an OSC 8 hyperlink on plain text
        vt.advance(&mut term, b"see https://example.com/path/x ok\r\n\x1b]8;;https://a.dev/doc\x1b\\the docs\x1b]8;;\x1b\\ here");
        let at = |l: i32, c: usize| link_at(&term, Point::new(Line(l), Column(c))).map(|k| (k.to, k.cells.len()));
        let web = |u: &str, n: usize| Some((To::Url(u.into()), n));
        assert_eq!(at(1, 3), web("https://example.com/path/x", 26));
        assert_eq!(at(0, 6), web("https://example.com/path/x", 26));
        assert_eq!(at(0, 1), None);
        assert_eq!(at(2, 2), web("https://a.dev/doc", 8));
        assert_eq!(at(2, 12), None);
        // a .md file: its path wrapped, and as Claude Code links the files it names
        vt.advance(&mut term, b"\r\nread docs/long/guide.md:7\r\n\x1b]8;;file:///r/My%20notes.md\x1b\\notes\x1b]8;;\x1b\\ \x1b]8;;file:///r/a.png\x1b\\pic\x1b]8;;\x1b\\");
        let at = |l: i32, c: usize| link_at(&term, Point::new(Line(l), Column(c))).map(|k| (k.to, k.cells.len()));
        assert_eq!(at(4, 1), Some((To::Page("docs/long/guide.md".into()), 18)));
        assert_eq!(at(3, 6), Some((To::Page("docs/long/guide.md".into()), 18)));
        assert_eq!((at(3, 1), at(4, 4)), (None, None));
        assert_eq!(at(5, 2), Some((To::Page("/r/My notes.md".into()), 5)));
        assert_eq!(at(5, 7), web("file:///r/a.png", 3));
    }

    #[test]
    fn md_files_in_terminal_text() {
        let page = |text: &str, at: &str| {
            let chars: Vec<char> = text.chars().collect();
            super::page_span(&chars, text[..text.find(at).unwrap()].chars().count()).map(|(a, b)| chars[a..b].iter().collect::<String>())
        };
        for (text, path) in [
            ("xem `docs/guide.md`.", "docs/guide.md"),
            ("sửa xong README.md.", "README.md"),
            ("⏺ Update(~/x/CLAUDE.md)", "~/x/CLAUDE.md"),
            ("(/r/a b/../c.MD:17:3)", "b/../c.MD"),
            ("[guide](docs/guide.md#wheel)", "docs/guide.md"),
            ("@docs/ghi-chú.md, …", "docs/ghi-chú.md"),
            ("│ **notes.md** │", "notes.md"),
            (" src/app.rs, plan.markdown", "plan.markdown"),
        ] {
            assert_eq!(page(text, path).as_deref(), Some(path), "{text}");
            assert_eq!(page(text, path.rsplit('.').next().unwrap()).as_deref(), Some(path), "{text}: at its end");
        }
        for (text, at) in [("*.md", "md"), (".md", "md"), ("docs/.md", "md"), ("a.md ", " "), ("src/md.rs", "md"), ("cmd", "md"), ("x.md:17", "17"), ("x.mdown", "x")] {
            assert_eq!(page(text, at), None, "{text}");
        }
    }

    #[test]
    fn urls_in_terminal_text() {
        assert_eq!(url("xem https://example.com/a?b=1. rồi", "example").as_deref(), Some("https://example.com/a?b=1"));
        assert_eq!(url("(https://x.dev/foo(bar)) ok", "x.dev").as_deref(), Some("https://x.dev/foo(bar)"));
        assert_eq!(url("url=https://a.dev/c,", "a.dev").as_deref(), Some("https://a.dev/c"));
        assert_eq!(url("url=https://a.dev/c", "url"), None);
        assert_eq!(url("│ https://a.dev/c │", "a.dev").as_deref(), Some("https://a.dev/c"));
        assert_eq!(url("mở file:///Users/x/a.png đi", "Users").as_deref(), Some("file:///Users/x/a.png"));
        assert_eq!(url("<https://a.dev/x>", "a.dev").as_deref(), Some("https://a.dev/x"));
        assert_eq!(url("không có link ở đây", "link"), None);
        assert_eq!(url("ftp://a.dev/x", "a.dev"), None);
    }
}
