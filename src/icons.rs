//! Papirus icons for sessions, loaded at runtime from the installed Papirus-Dark theme (the user's
//! green folders included) and drawn by egui_extras' SVG loader.
//!
//! Choice, first that applies: an icon pinned to the session (right-click → Đổi icon…, saved in
//! ~/.local/state/claude-sessions/icon-pins.json) → the project type of its dir → the topic of its title
//! (whole words, no diacritics needed) → a folder icon by location. The rules live in
//! ~/.config/claude-sessions/icons.toml (written with the defaults on first run, reloaded when saved).

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const SIZES: [&str; 2] = ["64x64", "48x48"];
const DIRS: [&str; 6] = ["apps", "categories", "devices", "mimetypes", "places", "status"];

pub const DEFAULT_RULES: &str = r#"# Icon rules for Claude Sessions. Edit and save: the app reloads them within a few seconds.
# icon = a Papirus icon name (the .svg file name without the extension), e.g. "smartphone", "dev.zed.Zed".
# Names: ls ~/.local/share/icons/Papirus-Dark/64x64/{apps,categories,devices,mimetypes,places}
# Order: an icon pinned to the session (right-click → Change icon…) → [[project]] → [[topic]] → [[place]] → default.

# These three keys must come BEFORE any [[...]] table (TOML: a key after a table belongs to that table).
home = "user-home"      # a session in ~ itself
git = "folder-git"      # a folder with .git that no rule matches
default = "folder"      # everything else

# The session's folder has one of these files → the project's icon (wins over topic rules).
[[project]]
files = ["Cargo.toml"]
icon = "rust"

[[project]]
files = ["build.gradle", "build.gradle.kts", "settings.gradle", "settings.gradle.kts"]
icon = "androidstudio"

[[project]]
files = ["package.json"]
icon = "applications-internet"

[[project]]
files = ["go.mod"]
icon = "go"

[[project]]
files = ["pyproject.toml", "requirements.txt", "setup.py"]
icon = "python"

# Not a project: words in the session's title (diacritics and case ignored, WHOLE words or phrases).
# The first rule that matches wins: specific topics above, general ones below.
[[topic]]
words = ["pdf"]
icon = "application-pdf"

[[topic]]
words = ["bluetooth", "ble", "nhip tim"]
icon = "bluetooth"

[[topic]]
words = ["netflix", "drm"]
icon = "netflix"

[[topic]]
words = ["zed"]
icon = "dev.zed.Zed"

[[topic]]
words = ["vscode", "vs code", "visual studio"]
icon = "visual-studio-code"

[[topic]]
words = ["font"]
icon = "preferences-desktop-font"

[[topic]]
words = ["con tro", "cursor"]
icon = "preferences-desktop-cursors"

[[topic]]
words = ["theme", "icon", "giao dien", "papirus", "stylus"]
icon = "preferences-desktop-theme"

[[topic]]
words = ["ban phim", "keyboard", "fcitx", "go tieng viet"]
icon = "preferences-desktop-keyboard-shortcuts"

[[topic]]
words = ["man hinh", "monitor", "display"]
icon = "preferences-desktop-display"

[[topic]]
words = ["am thanh", "audio", "loa", "tai nghe", "easyeffects"]
icon = "preferences-sound"

[[topic]]
words = ["hinh nen", "wallpaper", "anh", "image", "photo"]
icon = "multimedia-photo-viewer"

[[topic]]
words = ["video", "quay man hinh", "record"]
icon = "simplescreenrecorder"

[[topic]]
words = ["waydroid"]
icon = "waydroid"

[[topic]]
words = ["root", "magisk", "pixel", "xiaomi", "samsung", "galaxy", "infinix", "vivo", "dien thoai", "phone", "ota", "adb", "ung dung khong su dung"]
icon = "smartphone"

[[topic]]
words = ["apk", "jadx", "dich nguoc", "android"]
icon = "android-sdk"

[[topic]]
words = ["github", "repo"]
icon = "github"

[[topic]]
words = ["gitlab", "merge request", "mr", "nhanh", "branch", "commit", "push"]
icon = "git"

[[topic]]
words = ["asana", "task"]
icon = "office-calendar"

[[topic]]
words = ["slack"]
icon = "slack"

[[topic]]
words = ["telegram"]
icon = "telegram"

[[topic]]
words = ["facebook", "fanpage"]
icon = "facebook"

[[topic]]
words = ["mail", "email"]
icon = "internet-mail"

[[topic]]
words = ["docker"]
icon = "docker-desktop"

[[topic]]
words = ["vpn", "tailscale", "mang", "network", "wifi", "ipv6", "fortigate", "ssh", "vlan"]
icon = "preferences-system-network"

[[topic]]
words = ["bao mat", "security", "pentest", "keybox", "dexguard", "protect", "keystore"]
icon = "security-high"

[[topic]]
words = ["du lieu", "data", "csv", "database", "sql", "duckdb", "dataset"]
icon = "network-server-database"

[[topic]]
words = ["office", "docx", "word", "excel", "craft", "libreoffice", "hwp"]
icon = "libreoffice-writer"

[[topic]]
words = ["markdown", "tai lieu", "docs"]
icon = "text-x-markdown"

[[topic]]
words = ["rust"]
icon = "rust"

[[topic]]
words = ["kotlin", "kmp"]
icon = "text-x-kotlin"

[[topic]]
words = ["python"]
icon = "python"

[[topic]]
words = ["web", "browser", "brave", "trinh duyet"]
icon = "brave-browser"

[[topic]]
words = ["terminal", "konsole", "fish", "shell"]
icon = "utilities-terminal"

[[topic]]
words = ["file manager"]
icon = "system-file-manager"

[[topic]]
words = ["claude", "token", "agent", "skill", "mcp", "caveman", "rtk", "prompt"]
icon = "applications-development"

# Nothing matched: by where the folder is (path from ~), the [[place]] rules below and the 3 keys at the top.
# prefix = that folder or one inside it; contains = the path contains this text.
[[place]]
contains = "android"
icon = "folder-android"

[[place]]
prefix = "Music"
icon = "folder-music"

[[place]]
prefix = "Documents"
icon = "folder-documents"

[[place]]
prefix = "Desktop"
icon = "user-desktop"

[[place]]
prefix = "Projects"
icon = "folder-projects"

[[place]]
prefix = "Downloads"
icon = "folder-download"
"#;

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Rules {
    #[serde(default)]
    pub project: Vec<ProjectRule>,
    #[serde(default)]
    pub topic: Vec<TopicRule>,
    #[serde(default)]
    pub place: Vec<PlaceRule>,
    #[serde(default)]
    pub home: String,
    #[serde(default)]
    pub git: String,
    #[serde(default)]
    pub default: String,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct ProjectRule {
    pub files: Vec<String>,
    pub icon: String,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct TopicRule {
    pub words: Vec<String>,
    pub icon: String,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct PlaceRule {
    #[serde(default)]
    pub prefix: Option<String>,
    #[serde(default)]
    pub contains: Option<String>,
    pub icon: String,
}

impl Rules {
    pub fn defaults() -> Self {
        toml::from_str(DEFAULT_RULES).expect("built-in icon rules parse")
    }

    /// Icon from the title: whole words / phrases of the title without diacritics.
    pub fn topic(&self, title: &str) -> Option<&str> {
        let words: Vec<String> = cs::fold(title).split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(String::from).collect();
        let padded = format!(" {} ", words.join(" "));
        self.topic
            .iter()
            .find(|r| r.words.iter().any(|k| padded.contains(&format!(" {} ", cs::fold(k).trim()))))
            .map(|r| r.icon.as_str())
    }

    /// (icon, is a project) for a directory.
    fn dir(&self, cwd: &str) -> (String, bool) {
        let p = Path::new(cwd);
        if let Some(r) = self.project.iter().find(|r| r.files.iter().any(|f| p.join(f).exists())) {
            return (r.icon.clone(), true);
        }
        let home = std::env::var("HOME").unwrap_or_default();
        if cwd == home {
            return (self.home.clone(), false);
        }
        if p.join(".git").exists() && !self.git.is_empty() {
            return (self.git.clone(), false);
        }
        let rel = cwd.strip_prefix(&home).unwrap_or(cwd).trim_start_matches('/');
        let hit = self.place.iter().find(|r| {
            r.prefix.as_deref().is_some_and(|pre| rel == pre || rel.starts_with(&format!("{pre}/")))
                || r.contains.as_deref().is_some_and(|c| rel.contains(c))
        });
        (hit.map(|r| r.icon.clone()).unwrap_or_else(|| self.default.clone()), false)
    }

    /// Icon names the rules use, for the picker's suggestions.
    pub fn names(&self) -> Vec<String> {
        let mut v: Vec<String> = vec![];
        let all = self.project.iter().map(|r| &r.icon).chain(self.topic.iter().map(|r| &r.icon)).chain(self.place.iter().map(|r| &r.icon));
        for n in all.chain([&self.home, &self.git, &self.default]) {
            if !n.is_empty() && !v.contains(n) {
                v.push(n.clone());
            }
        }
        v
    }
}

fn config_path() -> PathBuf {
    let base = std::env::var("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".config"));
    base.join("claude-sessions/icons.toml")
}

fn pins_path() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".local/state/claude-sessions/icon-pins.json")
}

pub struct Icons {
    themes: Vec<PathBuf>,
    pub rules: Rules,
    rules_mtime: Option<SystemTime>,
    pins: HashMap<String, String>,
    uris: HashMap<String, Option<String>>,
    sessions: HashMap<String, Option<String>>,
    all: Option<Vec<String>>,
    write_files: bool,
}

impl Icons {
    /// `write_files`: false in demo/screenshot mode (no config written, no pins saved).
    pub fn new(write_files: bool) -> Self {
        let home = std::env::var("HOME").unwrap_or_default();
        let themes = [
            format!("{home}/.local/share/icons/Papirus-Dark"),
            format!("{home}/.local/share/icons/Papirus"),
            "/usr/share/icons/Papirus-Dark".into(),
            "/usr/share/icons/Papirus".into(),
        ]
        .into_iter()
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .collect();
        let path = config_path();
        if write_files && !path.exists() {
            let _ = std::fs::create_dir_all(path.parent().unwrap());
            let _ = std::fs::write(&path, DEFAULT_RULES);
        }
        let pins = std::fs::read(pins_path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let mut me = Self {
            themes,
            rules: Rules::defaults(),
            rules_mtime: None,
            pins,
            uris: HashMap::new(),
            sessions: HashMap::new(),
            all: None,
            write_files,
        };
        let _ = me.reload_if_changed();
        me
    }

    /// Re-reads icons.toml when it changed. Some(Err) = the new file doesn't parse (old rules kept).
    pub fn reload_if_changed(&mut self) -> Option<Result<(), String>> {
        let path = config_path();
        let mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        if mtime.is_none() || mtime == self.rules_mtime {
            return None;
        }
        let first = self.rules_mtime.is_none();
        self.rules_mtime = mtime;
        let text = std::fs::read_to_string(&path).ok()?;
        match toml::from_str::<Rules>(&text) {
            Ok(r) => {
                self.rules = r;
                self.sessions.clear();
                (!first).then_some(Ok(()))
            }
            Err(e) => Some(Err(format!("icons.toml has an error, keeping the old rules: {}", e.message()))),
        }
    }

    /// file:// URI of a Papirus icon by name, if installed.
    pub fn uri(&mut self, name: &str) -> Option<String> {
        if name.is_empty() {
            return None;
        }
        if let Some(u) = self.uris.get(name) {
            return u.clone();
        }
        let found = self.themes.iter().find_map(|t| {
            SIZES.iter().find_map(|s| DIRS.iter().map(|d| t.join(s).join(d).join(format!("{name}.svg"))).find(|p| p.exists()))
        });
        let uri = found.map(|p| format!("file://{}", p.canonicalize().unwrap_or(p).display()));
        self.uris.insert(name.to_string(), uri.clone());
        uri
    }

    /// Icon for a session; recomputed when its title changes (e.g. after /rename).
    pub fn for_session(&mut self, key: &str, cwd: &str, title: &str) -> Option<String> {
        let cache_key = format!("{key}\u{1}{title}");
        if let Some(u) = self.sessions.get(&cache_key) {
            return u.clone();
        }
        let name = self.name_for(key, cwd, title);
        let (dir_icon, _) = self.rules.dir(cwd);
        let default = self.rules.default.clone();
        let uri = self.uri(&name).or_else(|| self.uri(&dir_icon)).or_else(|| self.uri(&default)).or_else(|| self.uri("folder"));
        self.sessions.insert(cache_key, uri.clone());
        uri
    }

    pub fn name_for(&self, key: &str, cwd: &str, title: &str) -> String {
        if let Some(p) = self.pins.get(key) {
            return p.clone();
        }
        let (dir_icon, is_project) = self.rules.dir(cwd);
        if is_project {
            return dir_icon;
        }
        self.rules.topic(title).map(String::from).unwrap_or(dir_icon)
    }

    pub fn pinned(&self, key: &str) -> Option<&str> {
        self.pins.get(key).map(|s| s.as_str())
    }

    pub fn pin(&mut self, key: &str, icon: Option<String>) {
        match icon {
            Some(i) => self.pins.insert(key.to_string(), i),
            None => self.pins.remove(key),
        };
        self.sessions.retain(|k, _| !k.starts_with(&format!("{key}\u{1}")));
        if self.write_files {
            let path = pins_path();
            let _ = std::fs::create_dir_all(path.parent().unwrap());
            let _ = std::fs::write(path, serde_json::to_vec_pretty(&self.pins).unwrap_or_default());
        }
    }

    /// Every icon name in the installed Papirus (64px and 48px dirs), sorted, for the picker.
    pub fn all_names(&mut self) -> &[String] {
        if self.all.is_none() {
            let mut names = std::collections::BTreeSet::new();
            for t in &self.themes {
                for s in SIZES {
                    for d in DIRS {
                        if let Ok(rd) = std::fs::read_dir(t.join(s).join(d)) {
                            for e in rd.flatten() {
                                let n = e.file_name().to_string_lossy().to_string();
                                if let Some(stem) = n.strip_suffix(".svg") {
                                    names.insert(stem.to_string());
                                }
                            }
                        }
                    }
                }
            }
            self.all = Some(names.into_iter().collect());
        }
        self.all.as_deref().unwrap_or_default()
    }

    pub fn config_path() -> PathBuf {
        config_path()
    }
}

#[cfg(test)]
mod tests {
    use super::Rules;

    #[test]
    fn topics_from_real_titles() {
        let r = Rules::defaults();
        assert_eq!(r.topic("Tệp PDF thử nghiệm ứng dụng"), Some("application-pdf"));
        assert_eq!(r.topic("Theme VSCode cho Zed"), Some("dev.zed.Zed"));
        assert_eq!(r.topic("Nhịp tim realtime qua Bluetooth"), Some("bluetooth"));
        assert_eq!(r.topic("Full root và ẩn root"), Some("smartphone"));
        assert_eq!(r.topic("Repo headroomlabs-ai/headroom"), Some("github"));
        assert_eq!(r.topic("Nhánh feat/update-from-4.2.5"), Some("git"));
        assert_eq!(r.topic("Báo cáo tuần từ Asana"), Some("office-calendar"));
        assert_eq!(r.topic("Lỗi language server rust-analyzer"), Some("rust"));
        assert_eq!(r.topic("Caveman, Ponytail, Context Mode, RTK"), Some("applications-development"));
        // "thành" must not match "anh" (image): whole words only
        assert_eq!(r.topic("Hoàn thành"), None);
        assert_eq!(r.home, "user-home");
        assert!(r.names().contains(&"folder-music".to_string()));
    }
}
