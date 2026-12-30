//! A .md file clicked in a terminal, as it reads. It is looked for on a thread of its own: where the shell or Claude is,
//! then by its name in the repos Claude worked in; and read again as it changes on disk.
use crate::git::{self, Patch};
use crate::md::Md;
use crate::reader::{self, Reader};
use crate::theme::Palette;
use crate::toolwin::{self, Glyph, cut, empty, head, part};
use eframe::egui::{self, Align2, FontId, pos2, vec2};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

pub struct PageView {
    /// as the terminal has it: "docs/guide.md"
    name: String,
    reader: Reader<Page>,
    page: Page,
    md: Md,
}

/// The file as last read.
#[derive(Clone, Default)]
struct Page {
    path: Option<PathBuf>,
    /// git was asked for a file of that name: once is enough
    asked_git: bool,
    stamp: Option<(SystemTime, u64)>,
    text: Option<Arc<Result<Patch, String>>>,
}

impl Page {
    /// Finds the file, then reads it if it changed; true: there is something new to show.
    fn update(&mut self, b: &cs::Blocking, name: &str, dirs: &[String]) -> bool {
        if self.path.is_none() {
            self.path = beside(name, dirs);
            if self.path.is_none() && !std::mem::replace(&mut self.asked_git, true) {
                self.path = in_repos(b, name, dirs);
            }
        }
        let Some(path) = &self.path else {
            let first = self.text.is_none();
            if first {
                let places = dirs.iter().map(|d| cs::tilde(d)).collect::<Vec<_>>().join(", ");
                self.text = Some(Arc::new(Err(if Path::new(&expand(name)).is_absolute() { "There is no such file".into() } else { format!("There is no such file in {places}") })));
            }
            return first;
        };
        let stamp = std::fs::metadata(path).ok().and_then(|m| Some((m.modified().ok()?, m.len())));
        if self.text.is_some() && stamp == self.stamp {
            return false;
        }
        self.stamp = stamp;
        self.text = Some(Arc::new(git::on_disk(b, path)));
        true
    }
}

fn expand(name: &str) -> String {
    name.strip_prefix("~/").map_or(name.to_string(), |r| cs::home().join(r).to_string_lossy().into_owned())
}

/// The file where the first of `dirs` that has it has it.
fn beside(name: &str, dirs: &[String]) -> Option<PathBuf> {
    let name = expand(name);
    let found = dirs.iter().map(|d| Path::new(d).join(&name)).chain([PathBuf::from(&name)]).find(|p| p.is_absolute() && p.is_file())?;
    // "../a.md": as the header says it
    if name.contains("../") { found.canonicalize().ok() } else { Some(found) }
}

/// A file git knows, or would add, whose path ends in `name`, in the first repo that has one: of several, the one changed
/// last. Claude mostly writes a file's name alone.
fn in_repos(b: &cs::Blocking, name: &str, dirs: &[String]) -> Option<PathBuf> {
    let name = name.trim_start_matches("./");
    if name.starts_with(['/', '~']) || name.starts_with("../") {
        return None;
    }
    let mut roots: Vec<PathBuf> = vec![];
    for r in dirs.iter().filter_map(|d| cs::worked::repo_of(Path::new(d))) {
        if !roots.contains(&r) {
            roots.push(r);
        }
    }
    roots.iter().find_map(|r| {
        let all = git::files(b, &r.to_string_lossy()).unwrap_or_default();
        let ours = all.iter().filter(|f| f.strip_suffix(name).is_some_and(|d| d.is_empty() || d.ends_with('/'))).map(|f| r.join(f));
        ours.filter(|p| p.is_file()).max_by_key(|p| p.metadata().and_then(|m| m.modified()).ok())
    })
}

impl PageView {
    /// `dirs`: where to look for it, the likeliest first.
    pub fn new(name: String, dirs: Vec<String>, ctx: egui::Context) -> PageView {
        let reader = reader::read(name.clone(), ctx, move |p: &mut Page, b, name| Ok(p.update(b, &name.to_string_lossy(), &dirs)));
        PageView { name, reader, page: Page::default(), md: Md::default() }
    }

    /// Its tab beside Claude's.
    pub fn name(&self) -> &str {
        self.name.rsplit('/').next().unwrap_or("")
    }

    fn take(&mut self) {
        if let Some((page, _)) = self.reader.take() {
            if page.text.as_ref().map(Arc::as_ptr) != self.page.text.as_ref().map(Arc::as_ptr) {
                self.md = Md::default();
            }
            self.page = page;
        }
    }
}

/// The page under its path; the file to open in its own program, once asked for.
pub fn pane(ui: &mut egui::Ui, v: &mut PageView, pal: &Palette) -> Option<PathBuf> {
    v.take();
    ui.painter().rect_filled(ui.max_rect(), 0.0, pal.bg_main);
    let path = v.page.path.clone();
    let mut open = None;
    let body = head(ui, pal, |ui| {
        let r = ui.available_rect_before_wrap();
        let mut right = r.right();
        if let Some(p) = &path {
            let mut b = ui.new_child(egui::UiBuilder::new().max_rect(r).layout(egui::Layout::right_to_left(egui::Align::Center)));
            if toolwin::switch(&mut b, Glyph::File, "Open", "Open it in the program your system opens .md files with", false, pal).clicked() {
                open = Some(p.clone());
            }
            right = b.min_rect().left() - 10.0;
        }
        let says = path.as_ref().map_or(v.name.clone(), |p| cs::tilde(&p.to_string_lossy()));
        cut(ui.painter(), pos2(r.left() + 4.0, r.center().y), Align2::LEFT_CENTER, &says, FontId::proportional(13.0), pal.fg_muted, right - r.left() - 4.0);
    });
    let dir = path.as_deref().and_then(Path::parent).unwrap_or(Path::new("/"));
    // an id of its file's: another one starts at its top
    draw(&mut part(ui, body.shrink2(vec2(24.0, 0.0)), "page"), &format!("page {}", v.name), v.page.text.as_deref(), &mut v.md, dir, pal);
    open
}

/// A file's text drawn as markdown (None: not read yet), or why it can't be.
pub fn draw(ui: &mut egui::Ui, id: &str, text: Option<&Result<Patch, String>>, md: &mut Md, dir: &Path, pal: &Palette) {
    match text {
        None => empty(ui, "Reading…", pal),
        Some(Ok(Patch::Text(t))) => md.page(ui, id, t, dir, 14.0, pal),
        Some(Ok(Patch::Binary)) => empty(ui, "A binary file", pal),
        Some(Ok(Patch::Large)) => empty(ui, "Too large to show (over 4 MB)", pal),
        Some(Err(e)) => empty(ui, e, pal),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Dir(PathBuf);

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    impl Dir {
        fn new(name: &str) -> Dir {
            let d = std::env::temp_dir().join(format!("csa-page-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).unwrap();
            Dir(d.canonicalize().unwrap())
        }

        fn put(&self, path: &str, text: &str) -> PathBuf {
            let p = self.0.join(path);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, text).unwrap();
            p
        }

        fn dir(&self, path: &str) -> String {
            self.0.join(path).to_string_lossy().into_owned()
        }
    }

    fn on_a_thread<T: Send + 'static>(f: impl FnOnce(&cs::Blocking) -> T + Send + 'static) -> T {
        cs::Blocking::spawn(f).join().unwrap()
    }

    fn found(name: &str, dirs: &[String]) -> Option<PathBuf> {
        let (name, dirs) = (name.to_string(), dirs.to_vec());
        on_a_thread(move |b| {
            let mut p = Page::default();
            p.update(b, &name, &dirs);
            p.path
        })
    }

    #[test]
    fn a_file_is_found_from_what_the_terminal_says() {
        let d = Dir::new("found");
        let here = d.put("work/notes.md", "here");
        let app = d.put("app/README.md", "app");
        let guide = d.put("app/docs/guide.md", "guide");
        let old = d.put("app/a/deep.md", "old");
        let new = d.put("app/b/deep.md", "new");
        d.put("app/out/built.md", "built");
        d.put("app/.gitignore", "out/\n");
        assert!(std::process::Command::new("git").args(["init", "-q"]).arg(d.0.join("app")).status().unwrap().success());
        let long_ago = SystemTime::now() - std::time::Duration::from_secs(3600);
        std::fs::File::options().write(true).open(&old).unwrap().set_modified(long_ago).unwrap();
        let dirs = [d.dir("work"), d.dir("app/docs")];
        assert_eq!(found("notes.md", &dirs), Some(here.clone()));
        assert_eq!(found("./notes.md", &dirs), Some(here.clone()));
        assert_eq!(found("../work/notes.md", &dirs), Some(here.clone()));
        assert_eq!(found(&here.to_string_lossy(), &[]), Some(here));
        assert_eq!(found("guide.md", &dirs), Some(guide.clone()));
        assert_eq!(found("docs/guide.md", &dirs), Some(guide), "from the repo's root, though Claude is in a folder of it");
        assert_eq!(found("README.md", &dirs), Some(app));
        assert_eq!(found("deep.md", &dirs), Some(new), "the one changed last");
        assert_eq!(found("eep.md", &dirs), None, "a whole name");
        assert_eq!(found("built.md", &dirs), None, "ignored by git");
        assert_eq!(found("/nowhere/README.md", &dirs), None, "that one, not another of its name");
    }

    #[test]
    fn a_page_follows_its_file() {
        let d = Dir::new("follows");
        let file = d.put("a.md", "one");
        let dirs = vec![d.dir("")];
        on_a_thread(move |b| {
            let mut p = Page::default();
            assert!(p.update(b, "a.md", &dirs) && !p.update(b, "a.md", &dirs), "new once");
            assert_eq!(p.text.as_deref(), Some(&Ok(Patch::Text("one".into()))));
            std::fs::write(&file, "one, two").unwrap();
            assert!(p.update(b, "a.md", &dirs));
            assert_eq!(p.text.as_deref(), Some(&Ok(Patch::Text("one, two".into()))));
            std::fs::remove_file(&file).unwrap();
            assert!(p.update(b, "a.md", &dirs) && matches!(p.text.as_deref(), Some(Err(_))));
            assert!(!p.update(b, "a.md", &dirs), "said once");
            // written after it was asked for
            let mut p = Page::default();
            assert!(p.update(b, "b.md", &dirs) && matches!(p.text.as_deref(), Some(Err(e)) if e.contains("no such file in ")));
            assert!(!p.update(b, "b.md", &dirs));
            std::fs::write(file.with_file_name("b.md"), "b").unwrap();
            assert!(p.update(b, "b.md", &dirs));
            assert_eq!(p.text.as_deref(), Some(&Ok(Patch::Text("b".into()))));
        });
    }
}
