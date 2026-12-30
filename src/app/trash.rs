//! Sessions moved to the trash, restored from it, and what the Clean up dialog lists.
use crate::app::App;
use crate::app::tab::short;
use crate::app::view::Cleanup;
use crate::term;
use cs::Info;
use eframe::egui;
use std::collections::HashSet;

impl App {
    /// A fresh Clean up dialog: what is busy and what is in the trash, read once now
    pub(super) fn cleanup_for(&self) -> Cleanup {
        Cleanup {
            trash_tab: false,
            picked: HashSet::new(),
            by_size: false,
            busy: cs::busy(&self.m.out.places.claude, &self.m.sessions),
            trash: cs::trash::list(&self.m.out.places),
            empty_ask: false,
        }
    }

    /// Moves sessions to the trash (cs::trash), those nothing uses (cs::busy, asked again now), and offers to undo it.
    pub(super) fn trash(&mut self, list: Vec<Info>, ctx: &egui::Context) {
        if self.m.demo {
            self.v.toast("Demo: nothing deleted".into(), ctx);
            return;
        }
        let busy = cs::busy(&self.m.out.places.claude, &self.m.sessions);
        let now = jiff::Timestamp::now().as_second() as u64;
        let (mut done, mut failed) = (vec![], vec![]);
        for s in &list {
            let title = cs::title(s);
            let why = busy.get(&s.id).copied().or(self.m.tabs.iter().any(|t| t.session.as_deref() == Some(&s.id)).then_some("it is open here"));
            match why.map(String::from).map_or_else(|| cs::trash::delete(&self.m.out.places, s, &title, now).map_err(|e| e.to_string()), Err) {
                Ok(e) => done.push(e),
                Err(e) => failed.push(format!("“{}”: {e}", short(&title))),
            }
        }
        let gone: HashSet<&str> = done.iter().map(|e| e.id.as_str()).collect();
        self.m.sessions.retain(|s| !gone.contains(s.id.as_str()));
        // a scan already under way read the folders before: its list would bring the rows back
        *self.m.scanning.get() = None;
        self.m.last_scan = -100.0;
        if !failed.is_empty() {
            self.v.toast(format!("Not deleted: {}", failed.join(" · ")), ctx);
        }
        if !done.is_empty() {
            self.v.undo = Some((done, term::clock()));
        }
    }

    /// Puts deleted sessions back (the Undo, the trash's Restore); the next scan lists them again.
    pub(super) fn restore(&mut self, entries: Vec<cs::trash::Entry>, ctx: &egui::Context) {
        if self.m.demo {
            self.v.toast("Demo: nothing restored".into(), ctx);
            return;
        }
        let failed: Vec<String> = entries.iter().filter_map(|e| cs::trash::restore(e).err().map(|err| format!("“{}”: {err}", short(&e.title)))).collect();
        if failed.is_empty() {
            let what = if entries.len() == 1 { format!("“{}”", short(&entries[0].title)) } else { format!("{} sessions", entries.len()) };
            self.v.toast(format!("Restored {what}"), ctx);
        } else {
            self.v.toast(format!("Not restored: {}", failed.join(" · ")), ctx);
        }
        *self.m.scanning.get() = None;
        self.m.last_scan = -100.0;
    }

    /// The Clean up dialog's trash, read again after a Restore or Empty.
    pub(super) fn refresh_cleanup_trash(&mut self) {
        if let Some(c) = &mut self.v.cleanup {
            c.trash = cs::trash::list(&self.m.out.places);
        }
    }

    /// A session deleted once confirmed. In an open tab: the tab closes, and tick() moves it to the trash once its
    /// claude is gone (its registry entry may go before its last write) and nothing else has it open.
    pub(super) fn delete_now(&mut self, id: String, tab: Option<u64>, ctx: &egui::Context) {
        let Some(s) = self.m.sessions.iter().find(|s| s.id == id).cloned() else { return };
        match tab {
            Some(t) => {
                // its tab closed meanwhile: nothing deleted, as the confirmation said the tab closes first
                let Some(i) = self.m.tabs.iter().position(|x| x.id == t) else { return };
                let path = s.path.clone();
                let claude = self.m.claudes.iter().find(|(_, p)| **p == path).and_then(|(&pid, _)| Some((pid, crate::sysmon::start_of(pid)?)));
                self.close(i);
                self.m.close_then_delete.push((id, term::clock(), claude));
            }
            None => self.trash(vec![s], ctx),
        }
    }
}
