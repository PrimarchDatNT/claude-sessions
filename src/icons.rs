//! Papirus icons for sessions, loaded at runtime from the installed Papirus-Dark theme (the user's
//! green folders included) and drawn by egui_extras' SVG loader.
//!
//! Each clue about a session is a candidate icon with a strength; the strongest installed one wins (`candidates`):
//!
//! | strength | clue |
//! |---|---|
//! | 100 | an icon pinned to the session (right-click → Change icon…, ~/.local/state/claude-sessions/icon-pins.json) |
//! | 80 | a [[topic]] rule on the title (whole words or phrases, no diacritics needed, camelCase split) |
//! | 75 | an installed app's name in the title ("KDE", "Slack"), no rule needed; common words never count (DENY) |
//! | 72 | the newest pin of another session in the same project (git root or project folder): pin one, the rest follow |
//! | 70 / 68 | a [[topic]] rule / an app's name on the folder's name (~/StudioProjects/password-manager → password) |
//! | 60 | the project type: a [[project]] marker file in the folder or up to its git root |
//! | 50 / 40 | a general [[topic]] rule (`general = true`) on the title / on the folder's name |
//! | 20 | [[place]] rules, then the `home`, `git` and `default` keys |
//!
//! The rules live in ~/.config/claude-sessions/icons.toml (written with the defaults on first run, reloaded when
//! saved; a file still holding the first defaults, icons-v1.toml, is replaced by the new ones and kept as icons.toml.v1).

use serde::{Deserialize, Serialize};
use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub const SIZES: [&str; 2] = ["64x64", "48x48"];
pub const DIRS: [&str; 6] = ["apps", "categories", "devices", "mimetypes", "places", "status"];

pub const DEFAULT_RULES: &str = r#"# Icon rules for Claude Sessions. Edit and save: the app reloads them within a few seconds.
# icon = a Papirus icon name (the .svg file name without the extension), e.g. "smartphone", "dev.zed.Zed".
# Every icon and its name: right-click a session → Change icon… → All icons (hover an icon for its name).
#
# Every clue below that fits a session is a candidate; the strongest wins:
#   1. an icon pinned to the session (right-click → Change icon…)
#   2. a [[topic]] rule on the session's title, then an installed app's name in it ("KDE", "Slack": no rule needed)
#   3. an icon pinned to another session of the same project (git repo or project folder): pin one, the rest follow
#   4. a [[topic]] rule or an app's name on the folder's name (~/StudioProjects/password-manager → password)
#   5. the project type: a [[project]] marker file in the folder or up to its git root
#   6. a general [[topic]] rule (general = true): on the title, then on the folder's name
#   7. [[place]] rules, then the three keys below

# These three keys must come BEFORE any [[...]] table (TOML: a key after a table belongs to that table).
home = "user-home"      # a session in ~ itself
git = "folder-git"      # a folder with .git that no rule matches
default = "folder"      # everything else

# The folder (or one above it, up to the git root) has one of these files → the project type.
# "*.ext" = any file or folder with that extension.
[[project]]
files = ["Cargo.toml"]
icon = "rust"

[[project]]
files = ["build.gradle", "build.gradle.kts", "settings.gradle", "settings.gradle.kts"]
icon = "androidstudio"

[[project]]
files = ["pubspec.yaml"]
icon = "text-x-dart"

[[project]]
files = ["go.mod"]
icon = "go"

[[project]]
files = ["pyproject.toml", "requirements.txt", "setup.py", "uv.lock"]
icon = "python"

[[project]]
files = ["pom.xml"]
icon = "java"

[[project]]
files = ["CMakeLists.txt"]
icon = "cmake"

[[project]]
files = ["Gemfile"]
icon = "text-x-ruby"

[[project]]
files = ["composer.json"]
icon = "application-x-php"

[[project]]
files = ["flake.nix", "default.nix"]
icon = "nix-snowflake"

[[project]]
files = ["package.json"]
icon = "applications-internet"

[[project]]
files = ["Dockerfile", "docker-compose.yml", "compose.yaml"]
icon = "docker-desktop"

# Words in the session's title, or in its folder's name (diacritics and case ignored, WHOLE words or phrases;
# "TVRound11" also reads as "tv round 11"). The first rule that matches wins: specific topics above, general below.
# general = true: a broad topic that a project type or a specific word in the folder's name beats.
[[topic]]
words = ["pdf"]
icon = "application-pdf"

[[topic]]
words = ["bluetooth", "ble", "nhip tim", "heart rate", "heartrate"]
icon = "bluetooth"

[[topic]]
words = ["netflix", "drm"]
icon = "netflix"

[[topic]]
words = ["tv", "tvroku", "roku", "tivi", "iptv", "android tv", "chromecast", "screen mirroring"]
icon = "freetuxtv"

[[topic]]
words = ["zed"]
icon = "dev.zed.Zed"

[[topic]]
words = ["vscode", "vs code", "visual studio"]
icon = "visual-studio-code"

[[topic]]
words = ["font", "fonts"]
icon = "preferences-desktop-font"

[[topic]]
words = ["con tro", "cursor"]
icon = "preferences-desktop-cursors"

[[topic]]
words = ["theme", "icon", "icons", "giao dien", "papirus", "stylus", "userstyle"]
icon = "preferences-desktop-theme"

[[topic]]
words = ["ban phim", "keyboard", "fcitx", "go tieng viet"]
icon = "preferences-desktop-keyboard-shortcuts"

[[topic]]
words = ["chup man hinh", "screenshot", "screenshots"]
icon = "applets-screenshooter"

[[topic]]
words = ["man hinh", "monitor", "display"]
icon = "preferences-desktop-display"

[[topic]]
words = ["am thanh", "audio", "loa", "tai nghe", "easyeffects"]
icon = "preferences-sound"

[[topic]]
words = ["play store", "google play", "play console", "aso", "store listing", "kops", "kopsall", "khonsu ops"]
icon = "google-play"

[[topic]]
words = ["ads", "quang cao", "campaign", "admob", "funnel", "funnels", "roas", "marketing"]
icon = "org.kde.labplot2"

[[topic]]
words = ["camera", "may anh", "chup anh"]
icon = "camera"

[[topic]]
words = ["scan", "scanner", "camscanner", "camscaner", "dewarp", "ocr"]
icon = "scanner"

[[topic]]
words = ["hinh nen", "wallpaper", "anh", "image", "photo", "photos"]
icon = "multimedia-photo-viewer"

[[topic]]
words = ["video", "vid", "quay man hinh", "record", "remotion", "ffmpeg"]
icon = "simplescreenrecorder"

[[topic]]
words = ["waydroid"]
icon = "waydroid"

[[topic]]
words = ["kde", "plasma", "kwin"]
icon = "kde"

[[topic]]
words = ["docker", "container", "podman"]
icon = "docker-desktop"

[[topic]]
words = ["root", "magisk", "pixel", "xiaomi", "redmi", "samsung", "galaxy", "huawei", "infinix", "vivo", "oppo", "iphone", "ios", "dien thoai", "phone", "ota", "adb", "ung dung khong su dung"]
icon = "smartphone"

[[topic]]
words = ["apk", "jadx", "smali", "dich nguoc", "android"]
icon = "android-sdk"

[[topic]]
words = ["asana"]
icon = "office-calendar"

[[topic]]
words = ["lich thi", "lich hoc", "lich hen", "lich lam viec", "thoi khoa bieu", "calendar", "schedule"]
icon = "calendar"

[[topic]]
words = ["mon hoc", "bai tap", "bai giang", "giao trinh", "on thi", "hoc ky", "lecture", "course"]
icon = "applications-education"

[[topic]]
words = ["toan hoc", "math", "lean", "riemann", "logic so", "dai so", "giai tich", "xac suat"]
icon = "applications-education-mathematics"

[[topic]]
words = ["sketchup", "sketchin", "sketup", "3d", "cad"]
icon = "applications-engineering"

[[topic]]
words = ["game", "games", "tro choi", "godot"]
icon = "applications-games"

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
words = ["llm", "local llm", "airllm", "deepseek", "ollama", "qwen", "gemma", "lora", "fine tune", "finetune", "mlx", "comfyui", "stable diffusion", "hallucination", "tool call"]
icon = "applications-science"

[[topic]]
words = ["vpn", "tailscale", "cloudflare", "mang", "network", "wifi", "ipv6", "fortigate", "ssh", "vlan", "dns"]
icon = "preferences-system-network"

[[topic]]
words = ["bao mat", "security", "pentest", "keybox", "dexguard", "protect", "keystore", "iguardx", "packer", "kpacker", "kpackerengine", "obfuscate"]
icon = "security-high"

[[topic]]
words = ["password", "mat khau", "keepass", "bitwarden"]
icon = "password"

[[topic]]
words = ["don o dia", "o dia", "dung luong", "disk", "storage"]
icon = "disk-manager"

[[topic]]
words = ["toi uu", "optimize", "optimizer", "go app"]
icon = "com.github.hannesschulze.optimizer"

[[topic]]
words = ["office", "docx", "word", "excel", "craft", "libreoffice", "hwp"]
icon = "libreoffice-writer"

[[topic]]
words = ["file manager", "filemanager", "finder"]
icon = "system-file-manager"

[[topic]]
words = ["terminal", "term", "konsole", "fish", "shell", "tmux", "ghostty"]
icon = "utilities-terminal"

[[topic]]
words = ["tre", "distro", "linux distro", "wayland", "compositor"]
icon = "preferences-desktop"

[[topic]]
words = ["mac mini", "macmini", "macbook", "imac", "laptop", "may tinh", "pc"]
icon = "computer"

[[topic]]
words = ["brave", "trinh duyet"]
icon = "brave-browser"

# General topics: a project type or a specific word in the folder's name beats them.
[[topic]]
words = ["github", "repo"]
icon = "github"
general = true

[[topic]]
words = ["gitlab", "merge request", "pull request", "mr", "nhanh", "branch", "commit", "push", "keo code"]
icon = "git"
general = true

[[topic]]
words = ["task", "tasks"]
icon = "office-calendar"
general = true

[[topic]]
words = ["du lieu", "data", "csv", "database", "sql", "duckdb", "dataset"]
icon = "network-server-database"
general = true

[[topic]]
words = ["markdown", "tai lieu", "docs"]
icon = "text-x-markdown"
general = true

[[topic]]
words = ["rust"]
icon = "rust"
general = true

[[topic]]
words = ["kotlin", "kmp"]
icon = "text-x-kotlin"
general = true

[[topic]]
words = ["python"]
icon = "python"
general = true

[[topic]]
words = ["web", "browser", "website"]
icon = "applications-internet"
general = true

[[topic]]
words = ["claude", "token", "agent", "skill", "mcp", "caveman", "rtk", "prompt", "workflow"]
icon = "applications-development"
general = true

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

/// The first defaults: an icons.toml that still parses to exactly these is replaced by DEFAULT_RULES.
const V1_RULES: &str = include_str!("icons-v1.toml");

/// Installed icon names that are ordinary English words: a title or folder with one of them is not about that app
/// ("code", "zoom", "video"). Papirus apps named by a dictionary word (macOS /usr/share/dict/words), minus the ones
/// that do name what they show (camera, calendar, keyboard, password, slack, telegram, …).
const DENY: &str = "abe access ace administration agave agenda agent air albert alexandra alligator allusion amor anaconda \
anatine antidote app apport archipelago ark around artha assistant asunder athena athens atom atomic audience augur avocado \
babe background badland baloo baobab barony barrier basket bass bastion beaker beast becalm beholder bell besiege birdie \
bless blobby bluefish bomber bookworm boot browser bugdom builder bulky bum bumblebee burp butter cache cadence caffeine \
calf california cantata cantor caprine caption cardo catfish celeste cervisia cheese chinese chirp cider claudia \
clementine cockatrice code colon colors commix coypu cozy crawl crossover css cuckoo cumulus curlew cutter cuttlefish \
cyan date deluge designer desktop diffuse ding diodon display downline dusk eagle ease electrum element elixir empathy \
entangle eric eureka eversion evolution exodus exult factor feather fez fiji filter fish flare flash florence flow fluid \
folder foot football footnote forager foursquare freezer fuse gens gerbera giggle girl gish glade golly gourmet granule \
grass groove groovy hamster harmony helix helm heroic hon hook hourglass hub hydrogen hyper hyperspace icarus ice idea \
idle image indivisible infector inky insomnia insurgency itch jami jockey john johnny kadu keep keysmith kicker koala \
labyrinth lash launch lazarus libation limbo linguist links lite locale love lunacy lynx lyrebird maelstrom maple marble \
mat mate maxima maya meld memento memory mess methane metronome micro min minuet miro mist mnemosyne mog mono moonlight \
moonlighter morgen morpheus mosaic muck mutt natron network nighthawk nim nitrogen nocturn nootka notable notebook \
nuclear nutty octave octopi olivia olympus oolite orage orca outlast pac package palimpsest pan parley parole parsec \
peek pencil penguin peruse phototonic pia pinguin pinta pipal pithos pix plan plank plasma play pocket polo \
polychromatic polyphone portal portfolio porthole postal prey protege psi quanta quaternion quodlibet rare redirection \
redream relay remarkable repository resolve responder revelation revolt ricin rider riot satisfactory sauerbraten \
scenarist schism scratch selene sentinel servo shadow shredder shutter sigil simon singular slade sleep slingshot \
software soma sonata sound sparrow spectacle squeak stack stage stella step sticky strawberry stride studio style \
subsonic substance sunflower sweeper synapse synergy system tali tandem tar taxi tenacity terminator terminology \
terminus thingy thorium tibia ticktick tidal tilda tiled time timidity tinder tomahawk tomato tomboy toolbox tracker \
tranquil tremulous trine tusk twin twinkle ubiquity unknown unturned uplink vacuum variety video viking vocal webby \
weka whalebird wire wop worker xenia yad yed zeal ziggurat zoom";

/// Folder names that say nothing about what a folder holds.
const GENERIC_DIRS: [&str; 16] =
    ["desktop", "documents", "downloads", "projects", "studioprojects", "work", "temp", "tmp", "src", "repos", "code", "dev", "git", "github", "home", "users"];

#[derive(Serialize, Deserialize, Clone, Default, PartialEq, Debug)]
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

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct ProjectRule {
    pub files: Vec<String>,
    pub icon: String,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct TopicRule {
    pub words: Vec<String>,
    pub icon: String,
    /// a broad topic: loses to a project type and to a specific word in the folder's name
    #[serde(default)]
    pub general: bool,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct PlaceRule {
    #[serde(default)]
    pub prefix: Option<String>,
    #[serde(default)]
    pub contains: Option<String>,
    pub icon: String,
}

/// "TVRound11" → TV, Round, 11; "KOpsAll" → K, Ops, All; "WorkflowOptimize" → Workflow, Optimize.
fn parts(w: &str) -> Vec<&str> {
    let cs: Vec<(usize, char)> = w.char_indices().collect();
    let mut cuts = vec![0];
    for i in 1..cs.len() {
        let (p, c) = (cs[i - 1].1, cs[i].1);
        let next_lower = cs.get(i + 1).is_some_and(|(_, n)| n.is_lowercase());
        if (p.is_lowercase() && c.is_uppercase()) || (p.is_uppercase() && c.is_uppercase() && next_lower) || p.is_alphabetic() != c.is_alphabetic() {
            cuts.push(cs[i].0);
        }
    }
    cuts.push(w.len());
    cuts.windows(2).map(|x| &w[x[0]..x[1]]).collect()
}

/// Words of a text as written: split at anything not a letter or digit, a word made of parts ("TVRound11")
/// followed by its parts.
fn raw_words(text: &str) -> Vec<&str> {
    let mut out = vec![];
    for w in text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()) {
        out.push(w);
        let p = parts(w);
        if p.len() > 1 {
            out.extend(p);
        }
    }
    out
}

/// Words of a text for the rules: as raw_words, lower case, without diacritics.
pub fn words(text: &str) -> Vec<String> {
    raw_words(text).into_iter().map(cs::fold).collect()
}

impl Rules {
    pub fn defaults() -> Self {
        toml::from_str(DEFAULT_RULES).expect("built-in icon rules parse")
    }

    /// The first [[topic]] rule (specific or general ones) with a word or phrase among `words`: (icon, that word).
    pub fn topic_hit(&self, words: &[String], general: bool) -> Option<(&str, &str)> {
        let padded = format!(" {} ", words.join(" "));
        self.topic.iter().filter(|r| r.general == general).find_map(|r| {
            r.words.iter().find(|k| padded.contains(&format!(" {} ", cs::fold(k).trim()))).map(|k| (r.icon.as_str(), k.as_str()))
        })
    }

    /// Icon from the title alone: a specific rule, else a general one.
    #[cfg(test)]
    pub fn topic(&self, title: &str) -> Option<&str> {
        let w = words(title);
        self.topic_hit(&w, false).or_else(|| self.topic_hit(&w, true)).map(|(i, _)| i)
    }

    /// The project type of the first folder of `chain` (the folder, then up to its git root) with a marker file:
    /// (icon, the marker).
    fn project(&self, chain: &[PathBuf]) -> Option<(String, String)> {
        for d in chain {
            let mut listing: Option<Vec<String>> = None;
            for r in &self.project {
                for f in &r.files {
                    let hit = match f.strip_prefix('*') {
                        Some(ext) => {
                            let names = listing.get_or_insert_with(|| {
                                std::fs::read_dir(d).map(|rd| rd.flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect()).unwrap_or_default()
                            });
                            names.iter().any(|n| n.ends_with(ext))
                        }
                        None => d.join(f).exists(),
                    };
                    if hit {
                        return Some((r.icon.clone(), f.clone()));
                    }
                }
            }
        }
        None
    }

    /// The icon by where the folder is: [[place]] rules and the home / git / default keys, with why.
    fn place(&self, cwd: &str) -> (String, String) {
        let p = Path::new(cwd);
        let home = std::env::var("HOME").unwrap_or_default();
        if cwd == home {
            return (self.home.clone(), "the home folder".into());
        }
        if p.join(".git").exists() && !self.git.is_empty() {
            return (self.git.clone(), "a git folder".into());
        }
        let rel = cwd.strip_prefix(&home).unwrap_or(cwd).trim_start_matches('/');
        let hit = self.place.iter().find(|r| {
            r.prefix.as_deref().is_some_and(|pre| rel == pre || rel.starts_with(&format!("{pre}/")))
                || r.contains.as_deref().is_some_and(|c| rel.contains(c))
        });
        match hit {
            Some(r) => (r.icon.clone(), format!("in {}", r.prefix.as_deref().map_or_else(|| format!("a path with “{}”", r.contains.as_deref().unwrap_or("")), |p| format!("~/{p}")))),
            None => (self.default.clone(), "nothing else matched".into()),
        }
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

fn state_dir() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".local/state/claude-sessions")
}

/// A candidate icon for a session: its name, why it fits, and how strong that is (see the module doc).
#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    pub icon: String,
    pub why: String,
    pub strength: u8,
}

/// What a session's folder says, worked out once per folder.
#[derive(Clone, Default)]
struct DirInfo {
    /// the project the folder is in: its git root, else the folder when it has a marker file; never ~
    root: Option<String>,
    /// (icon, marker file) of its project type
    project: Option<(String, String)>,
    /// the names of the folder and up to two above it that say something (not ~/Desktop, work, src…), the folder's
    /// own first: a word in it beats one in a folder above
    names: Vec<String>,
}

/// Where a pinned session's project is, so its pin carries over to the project's other sessions.
#[derive(Serialize, Deserialize, Clone)]
struct PinDir {
    root: String,
    /// when it was pinned (unix seconds; 0 = before this was recorded)
    at: u64,
}

pub struct Icons {
    themes: Vec<PathBuf>,
    pub rules: Rules,
    rules_mtime: Option<SystemTime>,
    pins: HashMap<String, String>,
    pin_dirs: HashMap<String, PinDir>,
    // caches, filled while drawing (which holds the icons shared)
    uris: RefCell<HashMap<String, Option<String>>>,
    sessions: RefCell<HashMap<String, Option<String>>>,
    dirs: RefCell<HashMap<String, DirInfo>>,
    all: OnceCell<Vec<String>>,
    /// installed icon names that are plain words, lower case → the name (for app names in titles)
    plain: OnceCell<HashMap<String, String>>,
    write_files: bool,
    /// a toast for the app: the rules file was updated to the new defaults
    pub migrated: Option<String>,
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
        let mut migrated = None;
        if write_files && !path.exists() {
            let _ = std::fs::create_dir_all(path.parent().unwrap());
            let _ = std::fs::write(&path, DEFAULT_RULES);
        } else if write_files {
            migrated = Self::migrate(&path);
        }
        let read = |name: &str| std::fs::read(state_dir().join(name)).ok();
        let pins = read("icon-pins.json").and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let pin_dirs = read("icon-pin-dirs.json").and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let mut me = Self {
            themes,
            rules: Rules::defaults(),
            rules_mtime: None,
            pins,
            pin_dirs,
            uris: Default::default(),
            sessions: Default::default(),
            dirs: Default::default(),
            all: OnceCell::new(),
            plain: OnceCell::new(),
            write_files,
            migrated,
        };
        let _ = me.reload_if_changed();
        me
    }

    /// icons.toml still holding the first defaults (comments aside) → the new defaults; the old file is kept
    /// beside it as icons.toml.v1. Returns the toast.
    fn migrate(path: &Path) -> Option<String> {
        let text = std::fs::read_to_string(path).ok()?;
        let old: Rules = toml::from_str(&text).ok()?;
        let v1: Rules = toml::from_str(V1_RULES).ok()?;
        if old != v1 {
            return None;
        }
        let keep = path.with_extension("toml.v1");
        std::fs::write(&keep, &text).ok()?;
        std::fs::write(path, DEFAULT_RULES).ok()?;
        Some(format!("New icon rules in icons.toml (the old file is {})", cs::tilde(&keep.to_string_lossy())))
    }

    pub fn themes(&self) -> &[PathBuf] {
        &self.themes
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
                self.sessions.get_mut().clear();
                self.dirs.get_mut().clear();
                (!first).then_some(Ok(()))
            }
            Err(e) => Some(Err(format!("icons.toml has an error, keeping the old rules: {}", e.message()))),
        }
    }

    /// file:// URI of a Papirus icon by name, if installed.
    pub fn uri(&self, name: &str) -> Option<String> {
        if name.is_empty() {
            return None;
        }
        if let Some(u) = self.uris.borrow().get(name) {
            return u.clone();
        }
        let found = self.themes.iter().find_map(|t| {
            SIZES.iter().find_map(|s| DIRS.iter().map(|d| t.join(s).join(d).join(format!("{name}.svg"))).find(|p| p.exists()))
        });
        let uri = found.map(|p| format!("file://{}", p.canonicalize().unwrap_or(p).display()));
        self.uris.borrow_mut().insert(name.to_string(), uri.clone());
        uri
    }

    /// Icon for a session; recomputed when its title changes (e.g. after /rename).
    pub fn for_session(&self, key: &str, cwd: &str, title: &str) -> Option<String> {
        let cache_key = format!("{key}\u{1}{cwd}\u{1}{title}");
        if let Some(u) = self.sessions.borrow().get(&cache_key) {
            return u.clone();
        }
        let best = self.candidates(key, cwd, title).into_iter().next();
        let uri = best.and_then(|c| self.uri(&c.icon)).or_else(|| self.uri("folder"));
        self.sessions.borrow_mut().insert(cache_key, uri.clone());
        uri
    }

    /// Where the sessions pinned before pins kept their project are (`sessions`: id, folder), so their pins carry
    /// over to their projects' other sessions. Run after each scan.
    pub fn learn_pin_dirs<'a>(&mut self, sessions: impl Iterator<Item = (&'a str, &'a str)>) {
        let mut learned = false;
        for (id, cwd) in sessions {
            if self.pins.contains_key(id) && !self.pin_dirs.contains_key(id) {
                if let Some(root) = self.dir_info(cwd).root {
                    self.pin_dirs.insert(id.to_string(), PinDir { root, at: 0 });
                    learned = true;
                }
            }
        }
        if learned {
            self.sessions.get_mut().clear();
            self.save_pins();
        }
    }

    /// Every installed icon a session's clues point to, strongest first, one entry per icon.
    pub fn candidates(&self, key: &str, cwd: &str, title: &str) -> Vec<Candidate> {
        let mut v: Vec<Candidate> = vec![];
        let mut add = |icon: &str, strength: u8, why: String| {
            if !icon.is_empty() {
                v.push(Candidate { icon: icon.to_string(), why, strength });
            }
        };
        if let Some(p) = self.pins.get(key) {
            add(p, 100, "pinned to this session".into());
        }
        let dir = self.dir_info(cwd);
        if let Some(root) = &dir.root {
            if let Some(icon) = self.learned(root, key) {
                add(&icon, 72, format!("pinned on another session in {}", cs::tilde(root)));
            }
        }
        let tw = words(title);
        let fw: Vec<Vec<String>> = dir.names.iter().map(|n| words(n)).collect();
        let quote = |w: &str| format!("“{w}”");
        if let Some((icon, k)) = self.rules.topic_hit(&tw, false) {
            add(icon, 80, format!("title: {}", quote(k)));
        }
        if let Some((icon, w)) = self.app_name(title) {
            add(&icon, 75, format!("title: {}, an app's name", quote(&w)));
        }
        if let Some((icon, k)) = fw.iter().find_map(|w| self.rules.topic_hit(w, false)) {
            add(icon, 70, format!("folder: {}", quote(k)));
        }
        if let Some((icon, w)) = dir.names.iter().find_map(|n| self.app_name(n)) {
            add(&icon, 68, format!("folder: {}, an app's name", quote(&w)));
        }
        if let Some((icon, marker)) = &dir.project {
            add(icon, 60, format!("project: {marker}"));
        }
        if let Some((icon, k)) = self.rules.topic_hit(&tw, true) {
            add(icon, 50, format!("title: {} (general)", quote(k)));
        }
        if let Some((icon, k)) = fw.iter().find_map(|w| self.rules.topic_hit(w, true)) {
            add(icon, 40, format!("folder: {} (general)", quote(k)));
        }
        let (icon, why) = self.rules.place(cwd);
        add(&icon, 20, why);
        v.sort_by_key(|c| std::cmp::Reverse(c.strength));
        let mut seen = std::collections::HashSet::new();
        v.retain(|c| seen.insert(c.icon.clone()));
        v.retain(|c| self.uri(&c.icon).is_some());
        v
    }

    /// The newest pin among the other sessions of a project.
    fn learned(&self, root: &str, except: &str) -> Option<String> {
        self.pin_dirs
            .iter()
            .filter(|(k, d)| d.root == root && k.as_str() != except)
            .filter_map(|(k, d)| self.pins.get(k).map(|icon| (d.at, k, icon)))
            .max()
            .map(|(_, _, icon)| icon.clone())
    }

    /// An installed app whose name is a word of `text` as written (no diacritics, 3+ letters, not in DENY):
    /// (icon, the word).
    fn app_name(&self, text: &str) -> Option<(String, String)> {
        let plain = self.plain.get_or_init(|| {
            let deny: std::collections::HashSet<&str> = DENY.split_whitespace().collect();
            // apps and devices of the first theme: a quarter of all_names' reading, on the UI thread
            let mut names = vec![];
            for s in SIZES {
                for d in ["apps", "devices"] {
                    let Some(rd) = self.themes.first().and_then(|t| std::fs::read_dir(t.join(s).join(d)).ok()) else { continue };
                    names.extend(rd.flatten().filter_map(|e| e.file_name().to_string_lossy().strip_suffix(".svg").map(String::from)));
                }
            }
            names
                .iter()
                .filter(|n| n.len() >= 3 && n.bytes().all(|b| b.is_ascii_alphanumeric()) && !n.bytes().all(|b| b.is_ascii_digit()))
                .map(|n| (n.to_ascii_lowercase(), n.clone()))
                .filter(|(l, _)| !deny.contains(l.as_str()))
                .collect()
        });
        // a word of a general rule stays general ("Rust" in a game's title doesn't make it about Rust)
        let general = |w: &str| self.rules.topic.iter().any(|r| r.general && r.words.iter().any(|k| cs::fold(k) == w));
        raw_words(text).into_iter().filter(|w| w.is_ascii() && w.len() >= 3).find_map(|w| {
            let l = w.to_ascii_lowercase();
            plain.get(&l).filter(|_| !general(&l)).map(|n| (n.clone(), w.to_string()))
        })
    }

    fn dir_info(&self, cwd: &str) -> DirInfo {
        if let Some(d) = self.dirs.borrow().get(cwd) {
            return d.clone();
        }
        let home = std::env::var("HOME").unwrap_or_default();
        let p = Path::new(cwd);
        // the folder and the ones above it, up to the git root (at most 6, never ~ or above)
        let mut up: Vec<PathBuf> = vec![];
        let mut git_root = None;
        let mut at = Some(p);
        while let Some(d) = at {
            if d.as_os_str().to_string_lossy() == home || d.parent().is_none() || up.len() >= 6 {
                break;
            }
            up.push(d.to_path_buf());
            if d.join(".git").exists() {
                git_root = Some(d.to_path_buf());
                break;
            }
            at = d.parent();
        }
        let chain: Vec<PathBuf> = if git_root.is_some() { up } else { up.into_iter().take(1).collect() };
        let project = if cwd.is_empty() { None } else { self.rules.project(&chain) };
        let root = git_root.or_else(|| project.as_ref().map(|_| p.to_path_buf())).map(|r| r.to_string_lossy().to_string());
        // names that say something: the folder and up to two above it, below ~
        let rel = cwd.strip_prefix(&home).unwrap_or(cwd);
        let names: Vec<String> =
            rel.split('/').rev().filter(|n| !n.is_empty() && !GENERIC_DIRS.contains(&cs::fold(n).as_str())).take(3).map(String::from).collect();
        let d = DirInfo { root, project, names };
        self.dirs.borrow_mut().insert(cwd.to_string(), d.clone());
        d
    }

    pub fn pinned(&self, key: &str) -> Option<&str> {
        self.pins.get(key).map(|s| s.as_str())
    }

    /// Pins an icon to a session (None: back to automatic). Its project's other sessions follow it.
    pub fn pin(&mut self, key: &str, cwd: &str, icon: Option<String>) {
        match icon {
            Some(i) => {
                self.pins.insert(key.to_string(), i);
                let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs());
                match self.dir_info(cwd).root {
                    Some(root) => self.pin_dirs.insert(key.to_string(), PinDir { root, at: now }),
                    None => self.pin_dirs.remove(key),
                };
            }
            None => {
                self.pins.remove(key);
                self.pin_dirs.remove(key);
            }
        };
        // other sessions of the project may follow this pin
        self.sessions.get_mut().clear();
        self.save_pins();
    }

    fn save_pins(&self) {
        if !self.write_files {
            return;
        }
        let dir = state_dir();
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(dir.join("icon-pins.json"), serde_json::to_vec_pretty(&self.pins).unwrap_or_default());
        let _ = std::fs::write(dir.join("icon-pin-dirs.json"), serde_json::to_vec_pretty(&self.pin_dirs).unwrap_or_default());
    }

    /// Every icon name in the installed Papirus (64px and 48px dirs), sorted, for the picker.
    pub fn all_names(&self) -> &[String] {
        self.all.get_or_init(|| {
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
            names.into_iter().collect()
        })
    }

    pub fn config_path() -> PathBuf {
        config_path()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        // specific beats general: GitHub is where it is, Docker is what it is about
        assert_eq!(r.topic("Docker-android trên GitHub"), Some("docker-desktop"));
        // camelCase and digits split: "TVRound11" reads as "tv round 11"
        assert_eq!(r.topic("TVRound11"), Some("freetuxtv"));
        assert_eq!(r.topic("Lịch thi BSKT cá nhân"), Some("calendar"));
        assert_eq!(r.topic("Lỗi trong ảnh chụp màn hình"), Some("applets-screenshooter"));
        assert_eq!(r.topic("Dewarp ảnh bài tập CamScanner"), Some("scanner"));
        assert_eq!(r.topic("Session Claude trong tmux"), Some("utilities-terminal"));
        assert_eq!(r.topic("Mockup UI file manager Rust"), Some("system-file-manager"));
    }

    #[test]
    fn word_parts() {
        assert_eq!(parts("TVRound11"), ["TV", "Round", "11"]);
        assert_eq!(parts("KOpsAll"), ["K", "Ops", "All"]);
        assert_eq!(parts("WorkflowOptimize"), ["Workflow", "Optimize"]);
        assert_eq!(parts("macOS"), ["mac", "OS"]);
        assert_eq!(parts("Đèn"), ["Đèn"]);
        assert_eq!(words("Kéo code về"), ["keo", "code", "ve"]);
    }

    #[test]
    fn first_defaults_still_parse() {
        let v1: Rules = toml::from_str(V1_RULES).unwrap();
        assert_ne!(v1, Rules::defaults());
        assert!(v1.topic.iter().all(|r| !r.general));
    }

    /// An icons.toml with the first defaults (comments translated, as the user's) gets the new ones; an edited one stays.
    #[test]
    fn first_defaults_are_replaced_edits_kept() {
        let dir = std::env::temp_dir().join(format!("cs-icon-migrate-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("icons.toml");
        std::fs::write(&path, V1_RULES.replace("# Icon rules for Claude Sessions.", "# Luật chọn icon cho Claude Sessions.")).unwrap();
        assert!(Icons::migrate(&path).is_some());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), DEFAULT_RULES);
        assert!(std::fs::read_to_string(dir.join("icons.toml.v1")).unwrap().starts_with("# Luật"));
        let edited = format!("{V1_RULES}\n[[topic]]\nwords = [\"lume\"]\nicon = \"camera\"\n");
        std::fs::write(&path, &edited).unwrap();
        assert!(Icons::migrate(&path).is_none());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), edited);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Clues from folders: a project type up to the git root, folder names, pins carried over to the project.
    #[test]
    fn folder_clues_and_learned_pins() {
        let base = std::env::temp_dir().join(format!("cs-icon-rules-{}", std::process::id()));
        let repo = base.join("StudioProjects/password-manager");
        let sub = repo.join("app/src");
        let plain = base.join("StudioProjects/heartbeat-thing");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::write(repo.join("settings.gradle.kts"), "").unwrap();
        std::fs::create_dir_all(&plain).unwrap();
        std::fs::write(plain.join("Cargo.toml"), "").unwrap();
        let mut icons = Icons { themes: vec![], rules: Rules::defaults(), rules_mtime: None, pins: HashMap::new(), pin_dirs: HashMap::new(), uris: Default::default(), sessions: Default::default(), dirs: Default::default(), all: OnceCell::from(vec![]), plain: OnceCell::new(), write_files: false, migrated: None };
        let s = |p: &Path| p.to_string_lossy().to_string();
        // a subfolder of the repo: the project type comes from the git root
        let d = icons.dir_info(&s(&sub));
        assert_eq!(d.root.as_deref(), Some(s(&repo).as_str()));
        assert_eq!(d.project, Some(("androidstudio".into(), "settings.gradle.kts".into())));
        // no git: the folder itself is the project when it has a marker
        assert_eq!(icons.dir_info(&s(&plain)).root.as_deref(), Some(s(&plain).as_str()));
        // (no icons installed in the test: look at the clues before the installed-icon filter)
        let names = icons.dir_info(&s(&repo)).names;
        assert_eq!(names[0], "password-manager");
        assert_eq!(icons.rules.topic_hit(&words(&names[0]), false), Some(("password", "password")));
        // a pin carries over to the project's other sessions, the newest pin first
        icons.pins.insert("a".into(), "freetuxtv".into());
        icons.pin_dirs.insert("a".into(), PinDir { root: s(&repo), at: 1 });
        icons.pins.insert("b".into(), "tvmaxe".into());
        icons.pin_dirs.insert("b".into(), PinDir { root: s(&repo), at: 2 });
        assert_eq!(icons.learned(&s(&repo), "x").as_deref(), Some("tvmaxe"));
        assert_eq!(icons.learned(&s(&repo), "b").as_deref(), Some("freetuxtv"));
        assert_eq!(icons.learned(&s(&plain), "x"), None);
        let _ = std::fs::remove_dir_all(&base);
    }
}

#[cfg(test)]
mod survey {
    /// What icon each real session gets, and why: `cargo test --release icon_survey -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn icon_survey() {
        let mut icons = super::Icons::new(false);
        // the rules a first-defaults icons.toml becomes
        icons.rules = super::Rules::defaults();
        let t = std::time::Instant::now();
        icons.app_name("x");
        println!("app names: {} in {:?}", icons.plain.get().map_or(0, |p| p.len()), t.elapsed());
        let sessions = cs::Blocking::spawn(|b| cs::load_sessions(b)).join().unwrap();
        // where the older pins are, as the app learns it after a scan
        icons.learn_pin_dirs(sessions.iter().map(|s| (s.id.as_str(), s.cwd.as_deref().unwrap_or(""))));
        for s in &sessions {
            let cwd = s.cwd.clone().unwrap_or_default();
            let title = cs::title(&s);
            let c = icons.candidates(&s.id, &cwd, &title);
            let best = c.first().map_or(String::new(), |c| format!("{} ({})", c.icon, c.why));
            let rest: Vec<&str> = c.iter().skip(1).map(|c| c.icon.as_str()).collect();
            println!("{:<60} {:<32} {:<40} | {}", best, cs::tilde(&cwd), title.chars().take(40).collect::<String>(), rest.join(", "));
        }
    }
}
