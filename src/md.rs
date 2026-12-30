//! Markdown drawn: Claude's replies in the log and in a sub task, and a repo's .md files.
use crate::theme::{Palette, hex};
use eframe::egui::{self, FontId, OutputCommand, TextStyle};
use egui_commonmark::{CommonMarkCache, CommonMarkViewer};

/// One text drawn as markdown, and what drawing it keeps between frames: a new one for each text.
#[derive(Default)]
pub struct Md {
    cache: CommonMarkCache,
    /// the page's text, its pictures of the web replaced
    page: Option<String>,
}

/// The app's look on the markdown inside `add`; and of its links only those to the web open: a click on
/// `[app.rs](src/app.rs)`, or on a file:// link in someone's README, must not start a program here.
fn styled(ui: &mut egui::Ui, size: f32, pal: &Palette, add: impl FnOnce(&mut egui::Ui)) {
    let before = ui.ctx().output(|o| o.commands.len());
    ui.scope(|ui| {
        let s = ui.style_mut();
        s.text_styles.insert(TextStyle::Body, FontId::proportional(size));
        s.text_styles.insert(TextStyle::Heading, FontId::proportional(size + 6.5));
        s.text_styles.insert(TextStyle::Monospace, FontId::monospace(size - 0.5));
        s.spacing.item_spacing.y = 5.0;
        let v = &mut s.visuals;
        v.override_text_color = None;
        v.widgets.noninteractive.fg_stroke.color = pal.fg;
        v.widgets.active.fg_stroke.color = pal.fg_strong; // bold text
        v.weak_text_color = Some(pal.fg_muted); // quotes
        v.hyperlink_color = pal.accent;
        v.code_bg_color = pal.sel_off.gamma_multiply(0.7);
        v.extreme_bg_color = hex(0x161617); // code blocks
        v.faint_bg_color = pal.bg_input.gamma_multiply(0.6); // every other row of a table
        add(ui);
    });
    ui.ctx().output_mut(|o| {
        let mut n = 0;
        o.commands.retain(|c| {
            n += 1;
            n <= before || !matches!(c, OutputCommand::OpenUrl(u) if !web(&u.url))
        });
    });
}

fn web(url: &str) -> bool {
    ["https://", "http://", "mailto:"].iter().any(|s| url.get(..s.len()).is_some_and(|u| u.eq_ignore_ascii_case(s)))
}

impl Md {
    /// A reply: its line breaks are kept, as Claude Code shows it.
    pub fn reply(&mut self, ui: &mut egui::Ui, id: &str, text: &str, size: f32, pal: &Palette) {
        let text = breaks(&worded(text));
        styled(ui, size, pal, |ui| {
            CommonMarkViewer::new().show_with_id(egui::Id::unique(id), ui, &mut self.cache, &text);
        });
    }

    /// A whole file, scrolling by itself: only what is visible is laid out. `dir`: where its pictures are; those of the
    /// web aren't fetched.
    pub fn page(&mut self, ui: &mut egui::Ui, id: &str, text: &str, dir: &std::path::Path, size: f32, pal: &Palette) {
        let text = self.page.get_or_insert_with(|| worded(&fronted(text)));
        ui.add_space(10.0);
        styled(ui, size, pal, |ui| {
            let look = egui_commonmark::CommonMarkScrollOptions::default();
            let width = ui.available_width() as usize;
            CommonMarkViewer::new().default_implicit_uri_scheme(format!("file://{}/", dir.display())).max_image_width(Some(width)).show_scrollable(egui::Id::unique(id), ui, &mut self.cache, &look, text);
        });
    }
}

/// The fields a file starts with between two `---` (a skill's name and description), as a block of code: markdown takes
/// them for a heading.
fn fronted(text: &str) -> String {
    let fields = text.strip_prefix("---\n").and_then(|t| t.split_once("\n---\n").or_else(|| Some((t.strip_suffix("\n---")?, ""))));
    match fields {
        Some((f, rest)) if f.lines().next().is_some_and(|l| l.contains(':')) && !f.contains("```") => format!("```yaml\n{f}\n```\n{rest}"),
        _ => text.into(),
    }
}

/// A file that `page` draws.
pub fn is_page(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, e)| ["md", "markdown", "mdx"].iter().any(|x| e.eq_ignore_ascii_case(x)))
}

/// Whether the lines passed so far are in a ``` or ~~~ block.
#[derive(Default)]
struct Fence(Option<&'static str>);

impl Fence {
    /// The next line: whether it is code, or the mark of a block.
    fn passes(&mut self, line: &str) -> bool {
        let t = line.trim_start();
        let mark = ["```", "~~~"].into_iter().find(|m| t.starts_with(m));
        let inside = self.0.is_some();
        if mark.is_some() && mark == self.0 {
            self.0 = None;
        } else if !inside {
            self.0 = mark;
        }
        inside || mark.is_some()
    }
}

/// Markdown runs lines together; in a reply each one was meant as a line. Code stays as it is.
fn breaks(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 64);
    let mut fence = Fence::default();
    let mut lines = text.lines().peekable();
    while let Some(l) = lines.next() {
        out.push_str(l);
        let block = |l: &str| l.trim().is_empty() || l.trim_start().starts_with(['|', '#']);
        if !fence.passes(l) && !block(l) && lines.peek().is_some_and(|n| !block(n)) {
            out.push_str("  ");
        }
        out.push('\n');
    }
    out
}

/// The web's pictures as the words they stand for: nothing is fetched because a page was looked at.
fn worded(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut fence = Fence::default();
    for l in text.split_inclusive('\n') {
        let mut rest = l;
        if !fence.passes(l) {
            while let Some(i) = rest.find("![") {
                let picture = rest[i + 2..].split_once("](").and_then(|(words, to)| Some((words, to, to.find(')')?)));
                match picture.filter(|(words, to, _)| !words.contains(['[', ']']) && web(to)) {
                    Some((words, to, end)) => {
                        out.push_str(&rest[..i]);
                        out.push_str(if words.is_empty() { "(picture)" } else { words });
                        rest = &to[end + 1..];
                    }
                    None => {
                        out.push_str(&rest[..i + 2]);
                        rest = &rest[i + 2..];
                    }
                }
            }
        }
        out.push_str(rest);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, PointerButton, Rect, pos2, vec2};

    #[test]
    fn a_reply_keeps_its_lines_and_its_code() {
        assert_eq!(breaks("**a**: 1\n**b**: 2\n\nend"), "**a**: 1  \n**b**: 2\n\nend\n");
        let code = "do:\n\n```sh\nls\ncd x\n```\n\n| a | b |\n|---|---|\n| 1 | 2 |\n# H\n";
        assert_eq!(breaks(code), code, "code, tables and headings as they are");
        assert_eq!(breaks("~~~\n```\na\nb\n~~~\nx\ny"), "~~~\n```\na\nb\n~~~\nx  \ny\n");
    }

    #[test]
    fn pictures_of_the_web_are_words() {
        assert_eq!(worded("a ![CI](https://x/y.svg) b ![](http://x) c\n"), "a CI b (picture) c\n");
        assert_eq!(worded("[![CI](https://x/y.svg)](https://ci)"), "[CI](https://ci)");
        let same = "![here](assets/a.png) ![x] ![y](https://unclosed\n```\n![CI](https://x/y.svg)\n```\n";
        assert_eq!(worded(same), same, "a file's own, what isn't one, and code");
    }

    #[test]
    fn only_web_links_open() {
        for (u, opens) in [("https://a.dev", true), ("HTTP://a.dev", true), ("mailto:a@b.c", true), ("file:///Applications/X.app", false), ("src/app.rs", false), ("javascript:1", false), ("é", false)] {
            assert_eq!(web(u), opens, "{u}");
        }
        for (text, urls) in [("[here](https://a.dev/x)", 1), ("[here](file:///bin/ls)", 0), ("[here](src/app.rs)", 0)] {
            let ctx = egui::Context::default();
            let (mut md, pal) = (Md::default(), Palette::default());
            let mut opened = 0;
            let at = pos2(14.0, 16.0);
            let button = |pressed| Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
            for events in [vec![], vec![], vec![Event::PointerMoved(at)], vec![button(true)], vec![button(false)], vec![]] {
                let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(400.0, 300.0))), events, focused: true, ..Default::default() };
                let mut out = ctx.run_ui(input, |ui| md.reply(ui, "t", text, 13.0, &pal));
                out.textures_delta.clear();
                opened += out.platform_output.commands.iter().filter(|c| matches!(c, OutputCommand::OpenUrl(_))).count();
            }
            assert_eq!(opened, urls, "{text}");
        }
    }

    #[test]
    fn front_matter_is_no_heading() {
        assert_eq!(fronted("---\nname: a\nx: 1\n---\n\n# T\n"), "```yaml\nname: a\nx: 1\n```\n\n# T\n");
        assert_eq!(fronted("---\nname: a\n---"), "```yaml\nname: a\n```\n");
        // rules, not fields
        for t in ["# T\n---\na: b\n---\n", "---\n\nText: this\n\n---\n", "---\nname: a\n", "---"] {
            assert_eq!(fronted(t), t);
        }
    }

    #[test]
    fn pages_by_name() {
        assert!(is_page("docs/Tiến độ.MD") && is_page("a.markdown") && !is_page("a.mdc") && !is_page("md"));
    }
}
