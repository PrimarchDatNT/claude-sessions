//! Colors and style taken from the file manager (~/Desktop/DE/file-manager/src/theme.rs, dark palette),
//! fonts: Google Sans Medium for the UI, the Konsole profile's RobotoMono Nerd Font for the terminal.

use eframe::egui::{self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Stroke, TextStyle, vec2};
use eframe::epaint::text::{Blob, FontTweak, VariationCoords};
use std::sync::Arc;

pub const fn hex(c: u32) -> Color32 {
    Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8)
}

pub fn alpha(c: Color32, a: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), (a * 255.0).round() as u8)
}

#[derive(Clone, Copy)]
pub struct Palette {
    pub bg_title: Color32,
    pub bg_side: Color32,
    pub bg_main: Color32,
    pub bg_input: Color32,
    pub bg_menu: Color32,
    pub border: Color32,
    pub border_input: Color32,
    pub fg: Color32,
    pub fg_strong: Color32,
    pub fg_muted: Color32,
    pub fg_dim: Color32,
    pub header: Color32,
    pub guide: Color32,
    pub sel_off: Color32,
    pub danger: Color32,
    pub accent: Color32,
    /// a dialog's action button (widgets::cta): white text on it, 4.5:1 (on the accent only 2.2:1)
    pub cta: Color32,
    pub cta_hover: Color32,
    pub run: Color32,
    pub wait: Color32,
    /// background work: Claude's agents, a server or a training run going on without it
    pub bg_work: Color32,
    pub term_bg: Color32,
}

impl Default for Palette {
    fn default() -> Self {
        Self {
            bg_title: hex(0x1b1b1c),
            bg_side: hex(0x19191a),
            bg_main: hex(0x1f1f20),
            bg_input: hex(0x262628),
            bg_menu: hex(0x252527),
            border: hex(0x2c2c2e),
            border_input: hex(0x3a3a3d),
            fg: hex(0xd4d4d4),
            fg_strong: hex(0xf2f2f2),
            fg_muted: hex(0xa0a0a0),
            fg_dim: hex(0x8c8c8c),
            header: hex(0xb8b8b8),
            guide: hex(0x56565c),
            sel_off: hex(0x37373d),
            danger: hex(0xf28b82),
            accent: hex(0x41c77c),
            cta: hex(0x1c874b),
            cta_hover: hex(0x156a3a), // darker: nothing lighter than cta holds 4.5:1
            run: hex(0x41c77c), // green, as the accent: a running Claude
            wait: hex(0xe8b33c),
            bg_work: hex(0x6aaef0), // blue
            term_bg: hex(0x161617),
        }
    }
}

impl Palette {
    /// by how full the context is against the session's auto-compact window (cs::ctx_level)
    pub fn ctx_color(&self, ctx: u64, window: u64) -> Color32 {
        match cs::ctx_level(ctx, window) {
            0 => self.fg_muted,
            1 => self.wait,
            _ => self.danger,
        }
    }
}

fn fc_file(pattern: &str) -> Option<Blob> {
    // an app started from Finder/Dock has no Homebrew in PATH: try its fc-match by full path too
    let bins = ["fc-match", "/opt/homebrew/bin/fc-match", "/usr/local/bin/fc-match"];
    let o = bins.iter().find_map(|b| std::process::Command::new(b).args(["-f", "%{file}", pattern]).output().ok())?;
    let path = String::from_utf8_lossy(&o.stdout).to_string();
    font_file(path.trim())
}

/// A font file, mapped rather than read: only the parts used get loaded (a few hundred KB of a 2.5 MB Nerd Font),
/// shared with every other process using the font, and given back to the system when memory is short; read, it
/// would stay in this process's heap (~7 MB for the three fonts). As egui's own system fonts (fontique) are.
/// A font file overwritten in place (not replaced, as package managers and most tools do) while mapped could crash
/// the app; the tabs' sessions outlive that (ptyd).
fn font_file(path: &str) -> Option<Blob> {
    let file = std::fs::File::open(path).ok()?;
    // Safety: see above; the mapping is only read
    match unsafe { memmap2::Mmap::map(&file) } {
        Ok(m) => Some(Arc::new(m)),
        Err(_) => Some(Arc::new(std::fs::read(path).ok()?)),
    }
}

/// macOS without fontconfig: the system monospace font.
fn system_mono() -> Option<Blob> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    font_file("/System/Library/Fonts/SFNSMono.ttf")
}

/// The UI font at Medium. Google Sans as Google ships it now is one variable font for every weight, which draws
/// at its default, Regular, unless asked for another; a static Medium file has no weight axis and ignores this.
fn ui_font_data(b: Blob) -> FontData {
    FontData::from_blob(b, 0).tweak(FontTweak { coords: VariationCoords::new([(b"wght", 500.0)]), ..Default::default() })
}

/// `mono_pattern`: the terminal font as a fontconfig pattern (from the Konsole profile), else RobotoMono Nerd Font.
pub fn install_fonts(ctx: &egui::Context, mono_pattern: Option<&str>) {
    let mut fonts = FontDefinitions::default();
    let home = std::env::var("HOME").unwrap_or_default();
    let ui_font = font_file(&format!("{home}/.local/share/fonts/GoogleSans/GoogleSans-Medium.ttf")).or_else(|| fc_file("Google Sans:style=Medium"));
    if let Some(b) = ui_font {
        fonts.font_data.insert("ui".into(), Arc::new(ui_font_data(b)));
        fonts.families.entry(FontFamily::Proportional).or_default().insert(0, "ui".into());
    }
    let pattern = mono_pattern.unwrap_or("RobotoMono Nerd Font:style=Medium");
    let family = pattern.split(':').next().unwrap_or(pattern);
    let mono = fc_file(pattern).or_else(system_mono).or_else(|| fc_file("monospace"));
    let mono_bold = fc_file(&format!("{family}:style=Bold")).or_else(|| fc_file("monospace:bold"));
    let mut mono_fallbacks = fonts.families.get(&FontFamily::Monospace).cloned().unwrap_or_default();
    if let Some(b) = mono {
        fonts.font_data.insert("mono".into(), Arc::new(FontData::from_blob(b, 0)));
        mono_fallbacks.insert(0, "mono".into());
        fonts.families.insert(FontFamily::Monospace, mono_fallbacks.clone());
    }
    // macOS: the symbols Claude Code draws that the mono font lacks come from the fonts a mac terminal takes them
    // from (Menlo ✻, Apple Symbols ⎿, STIX Two Math ⏺ ⏵), right after it: ahead of egui's own fonts and of its
    // system-font discovery, which picks Apple Color Emoji for ⏺ (a blue emoji box that ignores the text color)
    // and drew nothing for ✻.
    if cfg!(target_os = "macos") {
        let mut at = mono_fallbacks.iter().position(|f| f == "mono").map_or(0, |i| i + 1);
        let symbol_fonts = [
            ("menlo", "/System/Library/Fonts/Menlo.ttc"),
            ("symbols", "/System/Library/Fonts/Apple Symbols.ttf"),
            ("stix", "/System/Library/Fonts/Supplemental/STIXTwoMath.otf"),
        ];
        for (name, path) in symbol_fonts {
            if let Some(b) = font_file(path) {
                // Menlo.ttc: face 0 is Regular
                fonts.font_data.insert(name.into(), Arc::new(FontData::from_blob(b, 0)));
                mono_fallbacks.insert(at, name.into());
                at += 1;
                fonts.families.entry(FontFamily::Proportional).or_default().push(name.into());
            }
        }
        fonts.families.insert(FontFamily::Monospace, mono_fallbacks.clone());
    }
    // the copy button of a code block (egui_commonmark's 🗐), which no system font here has: that one glyph of
    // emoji-icon-font (MIT, (c) 2014 John Slegers), so that every other emoji still comes from the system
    fonts.font_data.insert("copy-icon".into(), Arc::new(FontData::from_static(include_bytes!("../assets/copy-icon.ttf"))));
    fonts.families.entry(FontFamily::Proportional).or_default().push("copy-icon".into());
    let mut bold = mono_fallbacks.clone();
    if let Some(b) = mono_bold {
        fonts.font_data.insert("mono-bold".into(), Arc::new(FontData::from_blob(b, 0)));
        bold.insert(0, "mono-bold".into());
    }
    fonts.families.insert(FontFamily::Name("mono-bold".into()), bold);
    ctx.set_fonts(fonts);
}

pub fn mono(size: f32) -> FontId {
    FontId::monospace(size)
}

pub fn mono_bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("mono-bold".into()))
}

pub fn apply(ctx: &egui::Context, pal: &Palette) {
    let mut v = egui::Visuals::dark();
    v.panel_fill = pal.bg_main;
    v.window_fill = pal.bg_menu;
    v.window_stroke = Stroke::new(1.0, pal.border_input);
    v.window_corner_radius = CornerRadius::same(10);
    v.menu_corner_radius = CornerRadius::same(8);
    v.extreme_bg_color = pal.bg_input;
    v.faint_bg_color = pal.bg_side;
    v.hyperlink_color = pal.accent;
    v.selection.bg_fill = alpha(pal.accent, 0.5);
    v.selection.stroke = Stroke::new(1.0, pal.fg_strong);
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, pal.border);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, pal.fg);
    v.widgets.noninteractive.bg_fill = pal.bg_menu;
    v.widgets.inactive.bg_fill = pal.bg_input;
    v.widgets.inactive.weak_bg_fill = pal.bg_input;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, pal.border_input);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0, pal.fg);
    v.widgets.hovered.bg_fill = pal.sel_off;
    v.widgets.hovered.weak_bg_fill = pal.sel_off;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, pal.border_input);
    v.widgets.hovered.fg_stroke = Stroke::new(1.0, pal.fg_strong);
    v.widgets.active.bg_fill = pal.sel_off;
    v.widgets.active.weak_bg_fill = pal.sel_off;
    v.widgets.active.bg_stroke = Stroke::new(1.0, pal.accent);
    v.widgets.active.fg_stroke = Stroke::new(1.0, pal.fg_strong);
    v.widgets.open = v.widgets.active;
    ctx.set_theme(egui::Theme::Dark);
    ctx.set_visuals_of(egui::Theme::Dark, v);
    ctx.style_mut_of(egui::Theme::Dark, |s| {
        s.text_styles = [
            (TextStyle::Small, FontId::proportional(11.0)),
            (TextStyle::Body, FontId::proportional(13.5)),
            (TextStyle::Button, FontId::proportional(12.5)),
            (TextStyle::Heading, FontId::proportional(15.0)),
            (TextStyle::Monospace, FontId::monospace(13.0)),
        ]
        .into();
        s.spacing.item_spacing = vec2(8.0, 6.0);
        s.spacing.button_padding = vec2(10.0, 4.0);
        s.spacing.menu_margin = Margin::same(4);
        s.spacing.interact_size.y = 24.0;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// White on a dialog's action button can be read (WCAG 4.5:1), under the pointer too, which shows.
    #[test]
    fn white_text_on_the_action_button_has_contrast() {
        let lum = |c: Color32| {
            let lin = |v: u8| {
                let v = f64::from(v) / 255.0;
                if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
            };
            0.2126 * lin(c.r()) + 0.7152 * lin(c.g()) + 0.0722 * lin(c.b())
        };
        let ratio = |a, b| (lum(a).max(lum(b)) + 0.05) / (lum(a).min(lum(b)) + 0.05);
        let p = Palette::default();
        for fill in [p.cta, p.cta_hover] {
            assert!(ratio(Color32::WHITE, fill) >= 4.5, "{fill:?}: {:.2}", ratio(Color32::WHITE, fill));
        }
        assert!(ratio(p.cta, p.cta_hover) >= 1.3, "the hover color looks like the normal one");
    }

    /// The UI font is Medium also when it is a variable font (fontconfig gives the one file for every weight)
    #[test]
    fn the_ui_font_is_medium() {
        let ui = ui_font_data(Arc::new(Vec::<u8>::new()));
        assert_eq!(ui.tweak.coords, VariationCoords::new([(b"wght", 500.0)]));
    }
}
