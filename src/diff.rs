//! A patch as two sides to draw beside each other (src/gitui.rs): the lines of each, which of them belong together, where
//! each side is when the other is scrolled, and the colours of a line. No drawing here.
use std::ops::Range;

/// a longer line is cut, characters
const WIDEST: usize = 2000;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Same,
    Added,
    Deleted,
    Modified,
    /// "⋯ 12 unchanged lines"
    Gap,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Line {
    pub no: Option<u32>,
    pub text: String,
    pub kind: Kind,
    /// the part that changed, of a changed line that is mostly the same
    pub mark: Option<Range<usize>>,
}

/// A change: these lines on the left became those on the right (`kind`: Added, Deleted or Modified).
#[derive(Clone, PartialEq, Debug)]
pub struct Block {
    pub kind: Kind,
    pub left: Range<usize>,
    pub right: Range<usize>,
}

#[derive(Clone, PartialEq, Debug, Default)]
pub struct Diff {
    pub left: Vec<Line>,
    pub right: Vec<Line>,
    pub blocks: Vec<Block>,
    /// where the sides meet: (lines scrolled, line on the left, line on the right), each pair of parts as long as the
    /// longer of the two
    rows: Vec<[usize; 3]>,
}

impl Diff {
    /// How many lines there are to scroll through.
    pub fn height(&self) -> usize {
        self.rows.last().map_or(0, |r| r[0])
    }

    /// The line of each side at `v` lines scrolled: both move through a change so that they leave it together.
    pub fn at(&self, v: f32) -> (f32, f32) {
        let Some(last) = self.rows.last() else { return (0.0, 0.0) };
        let v = v.max(0.0);
        if v >= last[0] as f32 {
            return (last[1] as f32, last[2] as f32);
        }
        let i = self.rows.partition_point(|r| r[0] as f32 <= v).max(1);
        let (a, b) = (self.rows[i - 1], self.rows[i]);
        let k = (v - a[0] as f32) / (b[0] - a[0]).max(1) as f32;
        let on = |n: usize| a[n] as f32 + k * (b[n] - a[n]) as f32;
        (on(1), on(2))
    }

    /// Where a change starts, in lines scrolled.
    pub fn top(&self, b: &Block) -> usize {
        self.rows.iter().rev().find(|r| r[1] <= b.left.start && r[2] <= b.right.start).map_or(0, |r| r[0])
    }
}

/// Tabs as spaces, no line end, and no longer than what is ever read.
fn clean(t: &str) -> String {
    let t = t.strip_suffix('\r').unwrap_or(t);
    let mut out = String::with_capacity(t.len().min(WIDEST));
    for (n, c) in t.chars().enumerate() {
        match c {
            _ if n == WIDEST => {
                out.push('…');
                break;
            }
            '\t' => out.push_str("    "),
            c if c.is_control() => out.push('\u{fffd}'),
            c => out.push(c),
        }
    }
    out
}

/// "-12,3" → (12, 3); "-12" → (12, 1)
fn span(s: &str) -> Option<(u32, usize)> {
    let s = s.get(1..)?;
    let (at, n) = s.split_once(',').unwrap_or((s, "1"));
    Some((at.parse().ok()?, n.parse().ok()?))
}

/// The hunks of one file's patch.
pub fn parse(patch: &str) -> Diff {
    let mut d = Diff { rows: vec![[0; 3]], ..Diff::default() };
    let mut lines = patch.split('\n').peekable();
    // the last line read on the left, and the lines the hunk still holds on each side
    let (mut last, mut left_no, mut right_no) = (0, 0, 0);
    let (mut old, mut new) = (0, 0);
    let line = |no: u32, text: &str, kind: Kind| Line { no: Some(no), text: clean(text), kind, mark: None };
    let meet = |d: &mut Diff, a: usize, b: usize| {
        let at = d.rows.last().map_or(0, |r| r[0]) + a.max(b);
        d.rows.push([at, d.left.len(), d.right.len()]);
    };
    while let Some(l) = lines.next() {
        if old == 0 && new == 0 {
            // between hunks: nothing but the next one's head counts (another file's header may come)
            let Some(head) = l.strip_prefix("@@ ") else { continue };
            let Some((at, of)) = head.split_once(" @@") else { continue };
            let Some(((a, n), (b, m))) = at.split_once(' ').and_then(|(x, y)| Some((span(x)?, span(y)?))) else { continue };
            // "-4,0": nothing on the left, after its line 4
            let hidden = if n == 0 { a.saturating_sub(last) } else { a.saturating_sub(last + 1) };
            if hidden > 0 {
                d.left.push(Line { no: None, text: format!("⋯ {hidden} unchanged line{}", if hidden > 1 { "s" } else { "" }), kind: Kind::Gap, mark: None });
                d.right.push(Line { no: None, text: clean(of.trim_start()), kind: Kind::Gap, mark: None });
                meet(&mut d, 1, 1);
            }
            (left_no, right_no, old, new) = (a, b, n, m);
            last = if n == 0 { a } else { a - 1 };
            continue;
        }
        match l.as_bytes().first() {
            Some(b'-' | b'+') => {
                let (mut gone, mut come) = (vec![], vec![]);
                let mut l = Some(l);
                while let Some(t) = l {
                    match t.as_bytes().first() {
                        Some(b'-') if come.is_empty() => gone.push(clean(&t[1..])),
                        Some(b'+') => come.push(clean(&t[1..])),
                        _ => {}
                    }
                    let more = old > gone.len() || new > come.len();
                    l = lines.next_if(|n| more && (n.starts_with('+') || n.starts_with('\\') || (n.starts_with('-') && come.is_empty())));
                }
                (old, new) = (old.saturating_sub(gone.len()), new.saturating_sub(come.len()));
                let kind = match (gone.is_empty(), come.is_empty()) {
                    (false, false) => Kind::Modified,
                    (false, true) => Kind::Deleted,
                    _ => Kind::Added,
                };
                let marks: Vec<_> = gone.iter().zip(&come).map(|(a, b)| changed(a, b)).collect();
                let (a, b) = (gone.len(), come.len());
                d.blocks.push(Block { kind, left: d.left.len()..d.left.len() + a, right: d.right.len()..d.right.len() + b });
                for (k, text) in gone.into_iter().enumerate() {
                    d.left.push(Line { no: Some(left_no), text, kind, mark: marks.get(k).cloned().flatten().map(|m| m.0) });
                    last = left_no;
                    left_no += 1;
                }
                for (k, text) in come.into_iter().enumerate() {
                    d.right.push(Line { no: Some(right_no), text, kind, mark: marks.get(k).cloned().flatten().map(|m| m.1) });
                    right_no += 1;
                }
                meet(&mut d, a, b);
            }
            Some(b'\\') => {} // "\ No newline at end of file"
            _ => {
                let t = l.get(1..).unwrap_or("");
                d.left.push(line(left_no, t, Kind::Same));
                d.right.push(line(right_no, t, Kind::Same));
                last = left_no;
                (left_no, right_no) = (left_no + 1, right_no + 1);
                (old, new) = (old.saturating_sub(1), new.saturating_sub(1));
                meet(&mut d, 1, 1);
            }
        }
    }
    d
}

/// What differs between two lines that begin and end alike; None: they are alike, or hardly.
fn changed(a: &str, b: &str) -> Option<(Range<usize>, Range<usize>)> {
    if a == b {
        return None;
    }
    let head: usize = a.chars().zip(b.chars()).take_while(|(x, y)| x == y).map(|(x, _)| x.len_utf8()).sum();
    let tail: usize = a[head..].chars().rev().zip(b[head..].chars().rev()).take_while(|(x, y)| x == y).map(|(x, _)| x.len_utf8()).sum();
    let alike = |t: &str| (head + tail) * 4 > t.len();
    (alike(a) && alike(b)).then_some((head..a.len() - tail, head..b.len() - tail))
}

// ---------------------------------------------------------------- colours

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Tint {
    Comment,
    Text,
    Number,
    Keyword,
    Call,
}

/// How a file is coloured, by its name.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Lang {
    /// comments of `//` and `/* */`; the flag: `'a` is a lifetime (Rust)
    Slash(bool),
    /// comments of `#`
    Hash,
    /// comments of `--`
    Dash,
    /// text: headings and `code` only
    Prose,
}

impl Lang {
    pub fn of(path: &str) -> Lang {
        let name = path.rsplit('/').next().unwrap_or(path).to_lowercase();
        let ext = name.rsplit_once('.').map_or("", |(_, e)| e);
        match ext {
            "rs" => Lang::Slash(true),
            "md" | "markdown" | "txt" | "rst" | "adoc" | "csv" | "tsv" | "log" | "html" | "xml" | "svg" => Lang::Prose,
            "py" | "sh" | "bash" | "zsh" | "fish" | "rb" | "pl" | "r" | "yml" | "yaml" | "toml" | "ini" | "cfg" | "conf" | "mk" | "cmake" | "tf" | "nix" | "env" | "properties" | "ps1" | "gitignore" | "service" | "timer" | "lock" => Lang::Hash,
            "sql" | "lua" | "hs" | "elm" => Lang::Dash,
            "" if name.starts_with("makefile") || name.starts_with("dockerfile") || name.starts_with("gemfile") => Lang::Hash,
            "" => Lang::Prose,
            _ => Lang::Slash(false),
        }
    }
}

#[rustfmt::skip]
const KEYWORDS: &[&str] = &[
    "fn", "let", "mut", "pub", "struct", "enum", "impl", "use", "mod", "match", "if", "else", "elif", "for", "while", "loop", "return", "const",
    "static", "self", "Self", "async", "await", "move", "ref", "where", "trait", "type", "as", "in", "is", "break", "continue", "unsafe", "crate",
    "super", "dyn", "function", "var", "class", "import", "export", "from", "default", "new", "this", "null", "nil", "undefined", "true", "false",
    "interface", "extends", "implements", "val", "fun", "object", "package", "def", "None", "True", "False", "not", "and", "or", "try", "catch",
    "except", "finally", "throw", "raise", "end", "do", "then", "done", "fi", "case", "switch", "require", "module", "void", "int", "bool", "private",
    "public", "protected", "override", "with", "yield", "lambda", "pass", "local", "SELECT", "FROM", "WHERE", "AND", "OR", "NOT", "NULL", "INSERT",
    "UPDATE", "DELETE", "CREATE", "TABLE", "JOIN", "ON", "AS",
];

/// The coloured parts of a line, in order; each line by itself (what a comment or a string over several lines holds is
/// coloured as code).
pub fn colours(t: &str, lang: Lang) -> Vec<(Range<usize>, Tint)> {
    let mut out = vec![];
    let b = t.as_bytes();
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c >= 0x80;
    let start = t.len() - t.trim_start().len();
    if lang == Lang::Prose && t[start..].starts_with('#') {
        return vec![(start..t.len(), Tint::Keyword)];
    }
    // a line of a block comment: " * text"
    if matches!(lang, Lang::Slash(_)) && (t[start..].starts_with("* ") || &t[start..] == "*" || t[start..].starts_with("*/")) {
        return vec![(start..t.len(), Tint::Comment)];
    }
    // where the text quoted from `i` on ends; `open`: also when nothing closes it
    let quoted = |i: usize, open: bool| {
        let mut k = i + 1;
        while k < b.len() {
            match b[k] {
                b'\\' => k += 2,
                c if c == b[i] => return Some(k + 1),
                _ => k += 1,
            }
        }
        open.then_some(b.len())
    };
    let mut i = 0;
    while i < b.len() {
        let before = i.checked_sub(1).map(|k| b[k]);
        let rest = &b[i..];
        let end = match (lang, b[i]) {
            (Lang::Slash(_), b'/') if rest.starts_with(b"//") && before != Some(b':') => Some((b.len(), Tint::Comment)),
            (Lang::Slash(_), b'/') if rest.starts_with(b"/*") => Some((t[i..].find("*/").map_or(b.len(), |k| i + k + 2), Tint::Comment)),
            (Lang::Hash, b'#') if before.is_none_or(|c| c == b' ') => Some((b.len(), Tint::Comment)),
            (Lang::Dash, b'-') if rest.starts_with(b"--") => Some((b.len(), Tint::Comment)),
            (Lang::Prose, b'`') => quoted(i, false).map(|e| (e, Tint::Text)),
            (Lang::Prose, _) => None,
            (_, b'"' | b'`') => quoted(i, true).map(|e| (e, Tint::Text)),
            // 'a' and '\n', not the lifetime 'a
            (Lang::Slash(true), b'\'') => quoted(i, false).filter(|&e| t[i + 1..e - 1].chars().count() == 1 || b[i + 1] == b'\\').map(|e| (e, Tint::Text)),
            (_, b'\'') if before.is_none_or(|c| !word(c)) => quoted(i, false).map(|e| (e, Tint::Text)),
            _ => None,
        };
        if let Some((e, tint)) = end {
            // an escape may jump into a character: up to the next border
            let e = (e.min(b.len())..=b.len()).find(|&k| t.is_char_boundary(k)).unwrap_or(b.len());
            out.push((i..e, tint));
            i = e;
        } else if lang != Lang::Prose && word(b[i]) {
            let e = i + rest.iter().take_while(|c| word(**c)).count();
            let w = &t[i..e];
            if b[i].is_ascii_digit() {
                // 1.5, 0x1f, 1_000
                let e = e + if b.get(e) == Some(&b'.') && b.get(e + 1).is_some_and(u8::is_ascii_digit) { 1 + b[e + 1..].iter().take_while(|c| word(**c)).count() } else { 0 };
                out.push((i..e, Tint::Number));
                i = e;
                continue;
            }
            if KEYWORDS.contains(&w) {
                out.push((i..e, Tint::Keyword));
            } else if b.get(e) == Some(&b'(') || (matches!(lang, Lang::Slash(true)) && b.get(e) == Some(&b'!')) {
                out.push((i..e, Tint::Call));
            }
            i = e;
        } else {
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const PATCH: &str = "@@ -3,5 +3,6 @@ fn main() {\n a\n-old one\n+new one\n+and more\n b\n c\n-gone\n+\n@@ -20,2 +21,1 @@\n-x\n y\n";

    #[test]
    fn pairs_changes_and_folds_the_rest() {
        let d = parse(PATCH);
        let side = |l: &[Line]| l.iter().map(|l| (l.no, l.text.clone(), l.kind)).collect::<Vec<_>>();
        use Kind::*;
        let of = |v: &[(u32, &str, Kind)]| v.iter().map(|&(n, t, k)| ((n > 0).then_some(n), t.to_string(), k)).collect::<Vec<_>>();
        assert_eq!(side(&d.left), of(&[(0, "⋯ 2 unchanged lines", Gap), (3, "a", Same), (4, "old one", Modified), (5, "b", Same), (6, "c", Same), (7, "gone", Modified), (0, "⋯ 12 unchanged lines", Gap), (20, "x", Deleted), (21, "y", Same)]));
        assert_eq!(side(&d.right), of(&[(0, "fn main() {", Gap), (3, "a", Same), (4, "new one", Modified), (5, "and more", Modified), (6, "b", Same), (7, "c", Same), (8, "", Modified), (0, "", Gap), (21, "y", Same)]));
        assert_eq!(d.blocks, [Block { kind: Modified, left: 2..3, right: 2..4 }, Block { kind: Modified, left: 5..6, right: 6..7 }, Block { kind: Deleted, left: 7..8, right: 8..8 }]);
        // lines added after line 4, and a whole new file
        let d = parse("@@ -4,0 +5,2 @@\n+a\n+b\n@@ -9 +12 @@\n-c\n+d\n");
        assert_eq!(side(&d.left), of(&[(0, "⋯ 4 unchanged lines", Gap), (0, "⋯ 4 unchanged lines", Gap), (9, "c", Modified)]));
        let d = parse("@@ -0,0 +1,2 @@\n+a\n+b\n");
        assert_eq!((d.left.len(), side(&d.right)), (0, of(&[(1, "a", Added), (2, "b", Added)])));
        assert_eq!(parse(""), Diff { rows: vec![[0; 3]], ..Diff::default() });
    }

    #[test]
    fn marks_the_changed_part_on_char_borders() {
        let d = parse("@@ -1,3 +1,3 @@\n-mỗi phút một lần\n-abc\n-same start X\n+mỗi giờ một lần\n+xyz\n+same start\n");
        let marked = |l: &[Line]| l.iter().map(|l| l.mark.clone().map(|m| l.text[m].to_string())).collect::<Vec<_>>();
        assert_eq!(marked(&d.left), [Some("phút".to_string()), None, Some(" X".into())]);
        assert_eq!(marked(&d.right), [Some("giờ".to_string()), None, Some("".into())]);
    }

    #[test]
    fn both_sides_end_together() {
        let d = parse(PATCH);
        assert_eq!(d.at(0.0), (0.0, 0.0));
        assert_eq!(d.at(d.height() as f32), (d.left.len() as f32, d.right.len() as f32));
        assert_eq!(d.at(1e9), (d.left.len() as f32, d.right.len() as f32));
        // through the first change (1 line against 2): the left moves half as fast, and both leave it together
        assert_eq!((d.at(2.0), d.at(3.0), d.at(4.0)), ((2.0, 2.0), (2.5, 3.0), (3.0, 4.0)));
        assert_eq!(d.blocks.iter().map(|b| d.top(b)).collect::<Vec<_>>(), [2, 6, 8]);
        let mut was = (0.0, 0.0);
        for v in 0..d.height() * 10 {
            let now = d.at(v as f32 / 10.0);
            assert!(now.0 >= was.0 && now.1 >= was.1, "never back");
            was = now;
        }
        assert_eq!(Diff::default().at(3.0), (0.0, 0.0));
    }

    #[test]
    fn odd_lines() {
        // no newline at the end, on one side only; CRLF; a tab; a control character
        let d = parse("@@ -1,2 +1,2 @@\n-a\r\n-b\n\\ No newline at end of file\n+\ta\u{1b}[0m\r\n+b\n");
        assert_eq!((d.left[0].text.as_str(), d.right[0].text.as_str()), ("a", "    a\u{fffd}[0m"));
        assert_eq!((d.left.len(), d.right.len(), d.blocks.len()), (2, 2, 1), "one change, not two");
        // lines that look like a patch's own
        let d = parse("@@ -1,3 +1,3 @@\n--- a\n-@@ -9 +9 @@\n+++ b\n+@@ x\n same\n");
        assert_eq!(d.left.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(), ["-- a", "@@ -9 +9 @@", "same"]);
        assert_eq!(d.right.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(), ["++ b", "@@ x", "same"]);
        // a rename that is no longer alike comes as two files
        let d = parse("@@ -1 +0,0 @@\n-a\ndiff --git a/x b/y\n--- /dev/null\n+++ b/y\n@@ -0,0 +1 @@\n+b\n");
        assert_eq!((d.left.len(), d.right.len()), (1, 1));
        let long = "é".repeat(1_000_000);
        let d = parse(&format!("@@ -0,0 +1 @@\n+{long}\n"));
        assert_eq!(d.right[0].text.chars().count(), WIDEST + 1);
        // cut short, or no patch at all
        for t in ["@@ -1,5 +1,5 @@\n a", "@@ -x +y @@\n a", "@@ -1,5 +1,5 @@\n-é", "@@", "garbage\n"] {
            parse(t);
        }
    }

    #[test]
    fn colours_cover_no_byte_twice() {
        let lines = [
            r#"let x: &'a str = "a // b \" c"; // why 'not'"#,
            "fn f(c: char) -> bool { c == '\\'' || c == 'é' } /* x */ g(1.5, 0x1f)",
            "    # comment with 'quotes",
            "echo \"$HOME\" # done",
            "don't say \"unclosed \\é",
            "see https://x.y/z // z",
            "tiến độ `mã` và 12",
            " * a line of a block comment",
            "'\\",
            "",
        ];
        for l in lines {
            for lang in [Lang::Slash(true), Lang::Slash(false), Lang::Hash, Lang::Dash, Lang::Prose] {
                let mut end = 0;
                for (r, _) in colours(l, lang) {
                    assert!(r.start >= end && r.end <= l.len() && r.start < r.end, "{l} {lang:?} {r:?}");
                    assert!(l.is_char_boundary(r.start) && l.is_char_boundary(r.end), "{l} {lang:?} {r:?}");
                    end = r.end;
                }
            }
        }
        let of = |l: &str, lang: Lang| colours(l, lang).into_iter().map(|(r, t)| (l[r].to_string(), t)).collect::<Vec<_>>();
        let s = |v: &[(&str, Tint)]| v.iter().map(|&(a, t)| (a.to_string(), t)).collect::<Vec<_>>();
        use Tint::*;
        assert_eq!(of(lines[0], Lang::of("src/a.rs")), s(&[("let", Keyword), ("\"a // b \\\" c\"", Text), ("// why 'not'", Comment)]));
        assert_eq!(of("vec![f(x), 1.5, 2..3]", Lang::of("a.rs")), s(&[("vec", Call), ("f", Call), ("1.5", Number), ("2", Number), ("3", Number)]));
        assert_eq!(of("a // 2 # x", Lang::of("a.py")), s(&[("2", Number), ("# x", Comment)]));
        assert_eq!(of("color: #ff0000;", Lang::of("a.css")), s(&[]).into_iter().chain(of("ff0000", Lang::Slash(false))).collect::<Vec<_>>());
        assert_eq!(of("if this is for you, see `x`", Lang::of("README.md")), s(&[("`x`", Text)]));
        assert_eq!((Lang::of("Makefile"), Lang::of("LICENSE"), Lang::of("a/b.d/x.kt")), (Lang::Hash, Lang::Prose, Lang::Slash(false)));
    }
}
