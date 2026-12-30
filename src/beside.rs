//! What is open over Claude's terminal, in a tab beside its own: a file's diff from the Git window, or a .md file clicked
//! in a terminal. One at a time for each session.
use crate::git::Data;
use crate::gitui::{self, DiffView};
use crate::page::{self, PageView};
use crate::theme::Palette;
use crate::toolwin::{self, Glyph};
use eframe::egui;

pub enum What {
    Diff(DiffView),
    Page(PageView),
}

pub struct Beside {
    /// shown, not Claude's terminal
    pub front: bool,
    pub what: What,
    /// an Esc press was its own: it closes on that Esc's release (widgets::esc_release)
    esc_armed: bool,
}

/// What the person asked of it.
#[derive(Debug, PartialEq)]
pub enum Ask {
    Close,
    /// the file in its own program
    Open(String),
}

impl Beside {
    pub fn new(what: What) -> Beside {
        Beside { front: true, what, esc_armed: false }
    }

    pub fn diff(&self) -> Option<&DiffView> {
        if let What::Diff(d) = &self.what { Some(d) } else { None }
    }
}

/// The tabs over the terminal's place; true: its × was clicked.
pub fn strip(ui: &mut egui::Ui, v: &mut Beside, pal: &Palette) -> bool {
    ui.spacing_mut().item_spacing.x = 0.0;
    let mut close = false;
    ui.horizontal_centered(|ui| {
        if toolwin::tab(ui, "Claude", Some(Glyph::Terminal), "", !v.front, false, pal).0.clicked() {
            v.front = false;
        }
        let (name, note) = match &v.what {
            What::Diff(d) => d.name(),
            What::Page(p) => (p.name().to_string(), String::new()),
        };
        let (r, x) = toolwin::tab(ui, &name, Some(Glyph::File), &note, v.front, true, pal);
        if r.clicked() {
            v.front = true;
        }
        close = x;
    });
    close
}

/// It, in the terminal's place. `free`: nothing over it holds Esc.
pub fn pane(ui: &mut egui::Ui, v: &mut Beside, d: &Data, pal: &Palette, free: bool) -> Option<Ask> {
    let open = match &mut v.what {
        What::Diff(diff) => {
            gitui::diff_pane(ui, diff, d, pal);
            None
        }
        What::Page(p) => page::pane(ui, p, pal),
    };
    if crate::widgets::esc_release(ui, &mut v.esc_armed, free) {
        return Some(Ask::Close);
    }
    open.map(|p| Ask::Open(p.to_string_lossy().into_owned()))
}
