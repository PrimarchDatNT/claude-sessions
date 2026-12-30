//! How the terminal looks: Konsole's or Ghostty's colours and font, terminal.toml over them, a cell's colour.
use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::{Color as AColor, NamedColor, Rgb};
use eframe::egui::Color32;

#[derive(Clone)]
pub struct Palette {
    pub fg: Color32,
    pub bg: Color32,
    pub cursor: Color32,
    pub selection: Color32,
    pub ansi: [Color32; 16],
    /// colors for dim (SGR 2) text: Konsole's ColorNFaint / ForegroundFaint
    pub faint: [Color32; 8],
    pub fg_faint: Color32,
}

impl Default for Palette {
    fn default() -> Self {
        let h = |c: u32| Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8);
        Self {
            fg: h(0xd4d4d4),
            bg: h(0x161617),
            cursor: h(0xd4d4d4),
            selection: Color32::from_rgba_unmultiplied(0x3d, 0x8b, 0xfd, 90),
            ansi: [
                h(0x1f1f20), h(0xf28b82), h(0x3fb27f), h(0xe8b33c), h(0x3d8bfd), h(0xa879e8), h(0x4fb3c8), h(0xd4d4d4),
                h(0x6b6b70), h(0xf6a39c), h(0x5fd19b), h(0xf2c766), h(0x6aa7ff), h(0xc19bf2), h(0x75cde0), h(0xf2f2f2),
            ],
            faint: [
                h(0x1f1f20), h(0xb8706a), h(0x32906a), h(0xba8f30), h(0x3170cc), h(0x8661ba), h(0x3f90a0), h(0x9a9a9a),
            ],
            fg_faint: h(0x9a9a9a),
        }
    }
}

/// The terminal look of the user's default Konsole profile: its color scheme (16 colors, faint colors,
/// foreground, background) and font. Claude Code themes based on `dark-ansi` draw with these 16 colors,
/// so Claude looks the same here as in Konsole.
pub struct KonsoleLook {
    pub palette: Palette,
    /// fontconfig pattern, e.g. "RobotoMono Nerd Font:style=Medium"
    pub font: Option<String>,
    /// font size in logical px (points × 96/72, as Konsole draws it)
    pub font_px: Option<f32>,
    /// heavier glyphs (Ghostty's font-thicken)
    pub thicken: bool,
}

fn ini_get<'a>(text: &'a str, section: &str, key: &str) -> Option<&'a str> {
    let mut in_sec = false;
    for line in text.lines() {
        let l = line.trim();
        if l.starts_with('[') {
            in_sec = l == format!("[{section}]");
        } else if in_sec && let Some((k, v)) = l.split_once('=') && k.trim() == key {
            return Some(v.trim());
        }
    }
    None
}

fn parse_rgb(v: &str) -> Option<Color32> {
    let p: Vec<u8> = v.split(',').filter_map(|x| x.trim().parse().ok()).collect();
    (p.len() >= 3).then(|| Color32::from_rgb(p[0], p[1], p[2]))
}

impl KonsoleLook {
    pub fn load() -> Option<Self> {
        let home = std::env::var("HOME").ok()?;
        let rc = std::fs::read_to_string(format!("{home}/.config/konsolerc")).unwrap_or_default();
        let profile_name = ini_get(&rc, "Desktop Entry", "DefaultProfile").unwrap_or("").to_string();
        let profile = std::fs::read_to_string(format!("{home}/.local/share/konsole/{profile_name}")).ok()?;
        let scheme_name = ini_get(&profile, "Appearance", "ColorScheme").unwrap_or("Breeze");
        let scheme = [format!("{home}/.local/share/konsole/{scheme_name}.colorscheme"), format!("/usr/share/konsole/{scheme_name}.colorscheme")]
            .iter()
            .find_map(|p| std::fs::read_to_string(p).ok())?;
        let c = |sec: &str| ini_get(&scheme, sec, "Color").and_then(parse_rgb);
        let mut pal = Palette::default();
        pal.fg = c("Foreground")?;
        pal.bg = c("Background")?;
        pal.fg_faint = c("ForegroundFaint").unwrap_or(pal.fg);
        for i in 0..8 {
            if let Some(v) = c(&format!("Color{i}")) {
                pal.ansi[i] = v;
            }
            if let Some(v) = c(&format!("Color{i}Intense")) {
                pal.ansi[i + 8] = v;
            }
            pal.faint[i] = c(&format!("Color{i}Faint")).unwrap_or(pal.ansi[i]);
        }
        pal.cursor = pal.fg;
        // Font=RobotoMono Nerd Font [GOOG],12,-1,5,500,0,0,0,0,0,0,0,0,0,0,1,Medium,0,0
        let (mut font, mut font_px) = (None, None);
        if let Some(f) = ini_get(&profile, "Appearance", "Font") {
            let parts: Vec<&str> = f.split(',').collect();
            let family = parts.first().map(|s| s.split(" [").next().unwrap_or(s).trim().to_string());
            let style = parts.get(16).map(|s| s.trim()).filter(|s| !s.is_empty());
            font = family.map(|fam| match style {
                Some(st) => format!("{fam}:style={st}"),
                None => fam,
            });
            font_px = parts.get(1).and_then(|p| p.trim().parse::<f32>().ok()).filter(|p| *p > 0.0).map(|pt| pt * 96.0 / 72.0);
        }
        Some(Self { palette: pal, font, font_px, thicken: false })
    }
}

impl KonsoleLook {
    /// The same look from the user's Ghostty config (the terminal on macOS): background, foreground,
    /// palette = N=#rrggbb, font-family + font-style, font-size (points = logical px on macOS).
    /// Dim text like Ghostty's default faint-opacity 0.5: the color halfway to the background.
    pub fn load_ghostty() -> Option<Self> {
        let text = ghostty_config()?;
        let mut pal = Palette::default();
        let (mut family, mut style, mut size, mut thicken) = (None, None, None, false);
        let mut any = false;
        for line in text.lines() {
            let l = line.trim();
            if l.starts_with('#') {
                continue;
            }
            let Some((k, v)) = l.split_once('=') else { continue };
            let (k, v) = (k.trim(), v.trim().trim_matches('"'));
            match k {
                "background" => pal.bg = parse_hex(v).unwrap_or(pal.bg),
                "foreground" => pal.fg = parse_hex(v).unwrap_or(pal.fg),
                "palette" => {
                    if let Some((i, c)) = v.split_once('=') && let (Ok(i), Some(c)) = (i.trim().parse::<usize>(), parse_hex(c)) && i < 16 {
                        pal.ansi[i] = c;
                    }
                }
                "font-family" if family.is_none() && !v.is_empty() => family = Some(v.to_string()),
                "font-style" if !v.is_empty() => style = Some(v.to_string()),
                "font-size" => size = v.parse::<f32>().ok().filter(|s| *s > 0.0),
                "font-thicken" => thicken = v == "true",
                _ => continue,
            }
            any = true;
        }
        if !any {
            return None;
        }
        pal.cursor = pal.fg;
        pal.fg_faint = mix(pal.fg, pal.bg, 0.5);
        for i in 0..8 {
            pal.faint[i] = mix(pal.ansi[i], pal.bg, 0.5);
        }
        let font = family.map(|f| match style {
            Some(st) => format!("{f}:style={st}"),
            None => f,
        });
        Some(Self { palette: pal, font, font_px: size, thicken })
    }
}

fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(m(a.r(), b.r()), m(a.g(), b.g()), m(a.b(), b.b()))
}

fn parse_hex(v: &str) -> Option<Color32> {
    let h = v.trim().trim_start_matches('#');
    let n = u32::from_str_radix(h.get(..6)?, 16).ok()?;
    (h.len() == 6).then(|| Color32::from_rgb((n >> 16) as u8, (n >> 8) as u8, n as u8))
}

/// The app's own terminal look, over the Ghostty (macOS) or Konsole one, which stay as they are:
/// ~/.config/claude-sessions/terminal.toml with `foreground` and/or `background` as "#RRGGBB" (or "#RRGGBBAA",
/// the alpha ignored: the terminal is opaque) and `font-size` (points, as Ghostty's). Read at start and again when
/// it changes (App::tick). Dim text follows the colors as in Ghostty: halfway to the background.
pub fn own_look_path() -> std::path::PathBuf {
    let base = std::env::var("XDG_CONFIG_HOME").unwrap_or_else(|_| format!("{}/.config", std::env::var("HOME").unwrap_or_default()));
    format!("{base}/claude-sessions/terminal.toml").into()
}

/// terminal.toml (`text`): its colors over `pal`, and its font size (Some when it sets one); Err (what's wrong in
/// it: a bad file, an unknown key, a value that isn't a color or a size) changes nothing.
pub fn own_look(pal: &mut Palette, text: &str) -> Result<Option<f32>, String> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Own {
        foreground: Option<String>,
        background: Option<String>,
        #[serde(rename = "font-size")]
        font_size: Option<f32>,
    }
    let own: Own = toml::from_str(text).map_err(|e| e.message().to_string())?;
    if let Some(size) = own.font_size.filter(|s| !(6.0..=72.0).contains(s)) {
        return Err(format!("font-size = {size} isn't a size from 6 to 72"));
    }
    let color = |key: &str, v: &Option<String>| {
        let Some(v) = v.as_deref() else { return Ok(None) };
        let h = v.trim().trim_start_matches('#');
        parse_hex(if h.len() == 8 { h.get(..6).unwrap_or(h) } else { h }).map(Some).ok_or_else(|| format!("{key} = \"{v}\" isn't a #RRGGBB color"))
    };
    let (fg, bg) = (color("foreground", &own.foreground)?, color("background", &own.background)?);
    if let Some(c) = fg {
        pal.fg = c;
    }
    if let Some(c) = bg {
        pal.bg = c;
        for i in 0..8 {
            pal.faint[i] = mix(pal.ansi[i], c, 0.5);
        }
    }
    if fg.is_some() || bg.is_some() {
        pal.fg_faint = mix(pal.fg, pal.bg, 0.5);
    }
    Ok(own.font_size)
}

/// The user's Ghostty config files, joined (later lines win, as in Ghostty); None without any.
fn ghostty_config() -> Option<String> {
    let home = std::env::var("HOME").ok()?;
    let xdg = std::env::var("XDG_CONFIG_HOME").unwrap_or_else(|_| format!("{home}/.config"));
    let paths = [
        format!("{xdg}/ghostty/config"),
        format!("{xdg}/ghostty/config.ghostty"),
        format!("{home}/Library/Application Support/com.mitchellh.ghostty/config"),
        format!("{home}/Library/Application Support/com.mitchellh.ghostty/config.ghostty"),
    ];
    let mut text = String::new();
    for p in &paths {
        if let Ok(t) = std::fs::read_to_string(p) {
            text.push_str(&t);
            text.push('\n');
        }
    }
    (!text.trim().is_empty()).then_some(text)
}

/// Ghostty's macos-option-as-alt (the last one set): "left", "right", "true" (both) or "false".
#[cfg(target_os = "macos")]
pub fn ghostty_option_as_alt() -> Option<String> {
    option_as_alt_in(&ghostty_config()?)
}

#[cfg(any(target_os = "macos", test))]
fn option_as_alt_in(config: &str) -> Option<String> {
    config
        .lines()
        .filter_map(|l| l.trim().split_once('='))
        .filter(|(k, _)| k.trim() == "macos-option-as-alt")
        .map(|(_, v)| v.trim().trim_matches('"').to_ascii_lowercase())
        .next_back()
}

fn rgb(c: Rgb) -> Color32 {
    Color32::from_rgb(c.r, c.g, c.b)
}

impl Palette {
    pub(super) fn indexed(&self, i: usize) -> Color32 {
        match i {
            0..=15 => self.ansi[i],
            16..=231 => {
                let i = i - 16;
                let v = |x: usize| if x == 0 { 0 } else { (55 + x * 40) as u8 };
                Color32::from_rgb(v(i / 36), v(i / 6 % 6), v(i % 6))
            }
            232..=255 => {
                let g = (8 + (i - 232) * 10) as u8;
                Color32::from_rgb(g, g, g)
            }
            _ => self.fg,
        }
    }

    /// Dim text: the scheme's faint color for the default foreground and the 8 base colors.
    pub(super) fn resolve_faint(&self, c: AColor, colors: &Colors) -> Option<Color32> {
        match c {
            AColor::Named(NamedColor::Foreground) | AColor::Named(NamedColor::DimForeground) => Some(self.fg_faint),
            AColor::Named(n) if (n as usize) < 8 && colors[n].is_none() => Some(self.faint[n as usize]),
            AColor::Indexed(i) if i < 8 && colors[i as usize].is_none() => Some(self.faint[i as usize]),
            _ => None,
        }
    }

    pub(super) fn resolve(&self, c: AColor, colors: &Colors, bold: bool) -> Color32 {
        match c {
            AColor::Spec(v) => rgb(v),
            AColor::Indexed(i) => {
                let i = if bold && i < 8 { i + 8 } else { i } as usize;
                colors[i].map(rgb).unwrap_or_else(|| self.indexed(i))
            }
            AColor::Named(n) => {
                let n = if bold { n.to_bright() } else { n };
                if let Some(v) = colors[n] {
                    return rgb(v);
                }
                match n {
                    NamedColor::Foreground | NamedColor::BrightForeground => self.fg,
                    NamedColor::DimForeground => self.fg_faint,
                    NamedColor::Background => self.bg,
                    NamedColor::Cursor => self.cursor,
                    n if (n as usize) < 16 => self.ansi[n as usize],
                    n => self.faint[(n as usize - NamedColor::DimBlack as usize) % 8],
                }
            }
        }
    }
}

#[cfg(test)]
mod konsole_tests {
    use super::*;

    #[test]
    fn ini_and_font_parsing() {
        let scheme = "[Background]\nColor=40,40,40\n\n[Color4]\nColor=65,199,124\n";
        assert_eq!(ini_get(scheme, "Color4", "Color").and_then(parse_rgb), Some(Color32::from_rgb(65, 199, 124)));
        assert_eq!(ini_get(scheme, "Background", "Color"), Some("40,40,40"));
        assert_eq!(ini_get(scheme, "Color1", "Color"), None);
    }

    /// Prints what the app reads from this machine's Konsole profile:
    /// `cargo test --release konsole_look_on_this_machine -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn konsole_look_on_this_machine() {
        let k = KonsoleLook::load().expect("a Konsole profile");
        let hex = |c: Color32| format!("#{:02x}{:02x}{:02x}", c.r(), c.g(), c.b());
        println!("fg {} bg {} fg_faint {}", hex(k.palette.fg), hex(k.palette.bg), hex(k.palette.fg_faint));
        println!("ansi {:?}", k.palette.ansi.iter().map(|c| hex(*c)).collect::<Vec<_>>());
        println!("font {:?} {:?}px", k.font, k.font_px);
    }
}

#[cfg(test)]
mod own_color_tests {
    use super::*;

    #[test]
    fn palette_cube_and_grays() {
        let p = Palette::default();
        assert_eq!(p.indexed(16), Color32::from_rgb(0, 0, 0));
        assert_eq!(p.indexed(231), Color32::from_rgb(255, 255, 255));
        assert_eq!(p.indexed(232), Color32::from_rgb(8, 8, 8));
    }

    #[test]
    fn own_colors_over_the_look() {
        let mut pal = Palette::default();
        assert_eq!(own_look(&mut pal, "foreground = \"A9B7C6FF\"\nbackground = \"#080808\"\n"), Ok(None));
        assert_eq!(pal.fg, Color32::from_rgb(0xa9, 0xb7, 0xc6));
        assert_eq!(pal.bg, Color32::from_rgb(0x08, 0x08, 0x08));
        assert_eq!(pal.fg_faint, mix(pal.fg, pal.bg, 0.5));
        assert_eq!(pal.faint[1], mix(pal.ansi[1], pal.bg, 0.5));
        // a bad value, key or file is an error and changes nothing
        let before = (pal.fg, pal.bg);
        assert!(own_look(&mut pal, "foreground = \"blue\"").is_err());
        assert!(own_look(&mut pal, "foreground = \"#CDD0D5\"\nbackground = \"#08080\"").is_err());
        assert!(own_look(&mut pal, "backgrond = \"#080808\"").is_err());
        assert!(own_look(&mut pal, "foreground = ").is_err());
        assert!(own_look(&mut pal, "foreground = \"#CDD0D5\"\nfont-size = 0").is_err(), "a size that can't be read");
        assert!(own_look(&mut pal, "font-size = \"18\"").is_err());
        assert_eq!((pal.fg, pal.bg), before);
    }

    /// font-size: points as in Ghostty, whole or not
    #[test]
    fn own_font_size() {
        let mut pal = Palette::default();
        assert_eq!(own_look(&mut pal, "font-size = 18\n"), Ok(Some(18.0)));
        assert_eq!(own_look(&mut pal, "font-size = 15.5\nforeground = \"#CFD7E0\""), Ok(Some(15.5)));
        assert_eq!(pal.fg, Color32::from_rgb(0xcf, 0xd7, 0xe0));
        for bad in ["font-size = 4", "font-size = 100", "font-size = -18", "font-size = nan", "fontsize = 18"] {
            assert!(own_look(&mut pal, bad).is_err(), "{bad}");
        }
    }
}

#[cfg(test)]
mod option_tests {
    use super::option_as_alt_in;

    #[test]
    fn ghostty_option_as_alt() {
        assert_eq!(option_as_alt_in("font-size = 16\nmacos-option-as-alt = left\n").as_deref(), Some("left"));
        assert_eq!(option_as_alt_in("macos-option-as-alt=true\nmacos-option-as-alt = \"Right\"").as_deref(), Some("right"));
        assert_eq!(option_as_alt_in("# macos-option-as-alt = true\nfont-thicken = true"), None);
    }
}
