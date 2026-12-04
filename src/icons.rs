//! Papirus icons for sessions, loaded at runtime from the installed Papirus-Dark theme (the user's
//! green folders included) and drawn by egui_extras' SVG loader.
//! Choice: the project type of the session's dir, else the topic of its title (whole words, no
//! diacritics needed), else a folder icon by location.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

const SIZES: [&str; 2] = ["64x64", "48x48"];
const DIRS: [&str; 6] = ["apps", "categories", "devices", "mimetypes", "places", "status"];

/// (whole words or phrases, icon name); first match wins, so specific topics come first.
const TOPICS: &[(&[&str], &str)] = &[
    (&["pdf"], "application-pdf"),
    (&["bluetooth", "ble", "nhip tim"], "bluetooth"),
    (&["netflix", "drm"], "netflix"),
    (&["zed"], "dev.zed.Zed"),
    (&["vscode", "vs code", "visual studio"], "visual-studio-code"),
    (&["font"], "preferences-desktop-font"),
    (&["con tro", "cursor"], "preferences-desktop-cursors"),
    (&["theme", "icon", "giao dien", "papirus", "stylus"], "preferences-desktop-theme"),
    (&["ban phim", "keyboard", "fcitx", "go tieng viet"], "preferences-desktop-keyboard-shortcuts"),
    (&["man hinh", "monitor", "display"], "preferences-desktop-display"),
    (&["am thanh", "audio", "loa", "tai nghe", "easyeffects"], "preferences-sound"),
    (&["hinh nen", "wallpaper", "anh", "image", "photo"], "multimedia-photo-viewer"),
    (&["video", "quay man hinh", "record"], "simplescreenrecorder"),
    (&["waydroid"], "waydroid"),
    (&["root", "magisk", "pixel", "xiaomi", "samsung", "galaxy", "infinix", "vivo", "dien thoai", "phone", "ota", "adb", "ung dung khong su dung"], "smartphone"),
    (&["apk", "jadx", "dich nguoc", "android"], "android-sdk"),
    (&["github", "repo"], "github"),
    (&["gitlab", "merge request", "mr", "nhanh", "branch", "commit", "push"], "git"),
    (&["asana", "task"], "office-calendar"),
    (&["slack"], "slack"),
    (&["telegram"], "telegram"),
    (&["facebook", "fanpage"], "facebook"),
    (&["mail", "email"], "internet-mail"),
    (&["docker"], "docker-desktop"),
    (&["vpn", "tailscale", "mang", "network", "wifi", "ipv6", "fortigate", "ssh", "vlan"], "preferences-system-network"),
    (&["bao mat", "security", "pentest", "keybox", "dexguard", "protect", "keystore"], "security-high"),
    (&["du lieu", "data", "csv", "database", "sql", "duckdb", "dataset"], "network-server-database"),
    (&["office", "docx", "word", "excel", "craft", "libreoffice", "hwp"], "libreoffice-writer"),
    (&["markdown", "tai lieu", "docs"], "text-x-markdown"),
    (&["rust"], "rust"),
    (&["kotlin", "kmp"], "text-x-kotlin"),
    (&["python"], "python"),
    (&["web", "browser", "brave", "trinh duyet"], "brave-browser"),
    (&["terminal", "konsole", "fish", "shell"], "utilities-terminal"),
    (&["file manager"], "system-file-manager"),
    (&["claude", "token", "agent", "skill", "mcp", "caveman", "rtk", "prompt"], "applications-development"),
];

pub struct Icons {
    themes: Vec<PathBuf>,
    uris: HashMap<String, Option<String>>,
    dirs: HashMap<String, (&'static str, bool)>,
    sessions: HashMap<String, Option<String>>,
}

impl Icons {
    pub fn new() -> Self {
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
        Self { themes, uris: HashMap::new(), dirs: HashMap::new(), sessions: HashMap::new() }
    }

    /// file:// URI of a Papirus icon by name, if installed.
    fn uri(&mut self, name: &str) -> Option<String> {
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

    /// Icon for a session (cached by session id, or by dir for a new tab).
    pub fn for_session(&mut self, key: &str, cwd: &str, title: &str) -> Option<String> {
        if let Some(u) = self.sessions.get(key) {
            return u.clone();
        }
        let (dir_icon, is_project) = self.dir_icon(cwd);
        let name = if is_project { dir_icon } else { topic(title).unwrap_or(dir_icon) };
        let uri = self.uri(name).or_else(|| self.uri(dir_icon)).or_else(|| self.uri("folder"));
        self.sessions.insert(key.to_string(), uri.clone());
        uri
    }

    fn dir_icon(&mut self, cwd: &str) -> (&'static str, bool) {
        if let Some(v) = self.dirs.get(cwd) {
            return *v;
        }
        let p = Path::new(cwd);
        let has = |f: &str| p.join(f).exists();
        let home = std::env::var("HOME").unwrap_or_default();
        let rel = cwd.strip_prefix(&home).unwrap_or(cwd).trim_start_matches('/');
        let v = if has("Cargo.toml") {
            ("rust", true)
        } else if ["build.gradle", "build.gradle.kts", "settings.gradle", "settings.gradle.kts"].iter().any(|f| has(f)) {
            ("androidstudio", true)
        } else if has("package.json") {
            ("applications-internet", true)
        } else if has("go.mod") {
            ("go", true)
        } else if has("pyproject.toml") || has("requirements.txt") || has("setup.py") {
            ("python", true)
        } else if cwd == home {
            ("user-home", false)
        } else if has(".git") {
            ("folder-git", false)
        } else if rel.contains("android") {
            ("folder-android", false)
        } else if rel.starts_with("Music") {
            ("folder-music", false)
        } else if rel.starts_with("Documents") {
            ("folder-documents", false)
        } else if rel.starts_with("Desktop") {
            ("user-desktop", false)
        } else if rel.starts_with("Projects") {
            ("folder-projects", false)
        } else if rel.starts_with("Downloads") {
            ("folder-download", false)
        } else {
            ("folder", false)
        };
        self.dirs.insert(cwd.to_string(), v);
        v
    }
}

/// Topic icon from a title: whole-word match on the title without diacritics.
pub fn topic(title: &str) -> Option<&'static str> {
    let words: Vec<String> = cs::fold(title).split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(String::from).collect();
    let padded = format!(" {} ", words.join(" "));
    TOPICS.iter().find(|(keys, _)| keys.iter().any(|k| padded.contains(&format!(" {k} ")))).map(|(_, icon)| *icon)
}

#[cfg(test)]
mod tests {
    use super::topic;

    #[test]
    fn topics_from_real_titles() {
        assert_eq!(topic("Tệp PDF thử nghiệm ứng dụng"), Some("application-pdf"));
        assert_eq!(topic("Theme VSCode cho Zed"), Some("dev.zed.Zed"));
        assert_eq!(topic("Nhịp tim realtime qua Bluetooth"), Some("bluetooth"));
        assert_eq!(topic("Full root và ẩn root"), Some("smartphone"));
        assert_eq!(topic("Repo headroomlabs-ai/headroom"), Some("github"));
        assert_eq!(topic("Nhánh feat/update-from-4.2.5"), Some("git"));
        assert_eq!(topic("Báo cáo tuần từ Asana"), Some("office-calendar"));
        assert_eq!(topic("Lỗi language server rust-analyzer"), Some("rust"));
        assert_eq!(topic("Caveman, Ponytail, Context Mode, RTK"), Some("applications-development"));
        // "thành" must not match "anh" (image): whole words only
        assert_eq!(topic("Hoàn thành"), None);
    }
}
