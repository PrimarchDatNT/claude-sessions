//! A file followed on a thread of its own: the session log (cs::log::Log), an agent's steps (cs::tasks::Trace), a
//! shell's output (cs::tasks::Output). The thread owns what it reads, reads what was appended once a second, and
//! leaves a copy in `slot` after each change. The first read of a big transcript takes a second or more when the disk
//! cache is cold (70 ms for 50 MB warm). It copies only into an empty slot: a view takes one only while drawn, and the
//! newest state goes in once it took the last. It runs until `stop` gets a message or is dropped.
use eframe::egui;
use std::sync::mpsc::{RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The newest copy and the read's error, if any; empty once a view took it.
pub type Slot<T> = Arc<Mutex<Option<(T, Option<String>)>>>;

pub struct Reader<T> {
    pub slot: Slot<T>,
    pub stop: Sender<()>,
    pub thread: std::thread::JoinHandle<()>,
}

/// What the reader does with the file each second: read what was appended (Ok(true): something changed)
pub type Update<T> = fn(&mut T, &cs::Blocking, &std::path::Path) -> std::io::Result<bool>;

pub fn read<T: Default + Clone + Send + 'static>(path: String, ctx: egui::Context, update: Update<T>) -> Reader<T> {
    let slot = Arc::new(Mutex::new(None));
    let (stop, stopped) = std::sync::mpsc::channel::<()>();
    let out = slot.clone();
    let thread = cs::Blocking::spawn(move |b| {
        let (mut state, mut last_err, mut unsent) = (T::default(), None, true);
        loop {
            let (new, err) = match update(&mut state, b, std::path::Path::new(&path)) {
                Ok(new) => (new, None),
                Err(e) => (false, Some(format!("can't read {}: {e}", cs::tilde(&path)))),
            };
            unsent |= new || err != last_err;
            // locked for the copy alone, never through the wait below: a view takes the slot every frame
            let sent = unsent && {
                let mut s = out.lock().unwrap_or_else(|e| e.into_inner());
                let empty = s.is_none();
                if empty {
                    *s = Some((state.clone(), err.clone()));
                }
                empty
            };
            if sent {
                unsent = false;
                ctx.request_repaint();
            }
            last_err = err;
            if !matches!(stopped.recv_timeout(Duration::from_secs(1)), Err(RecvTimeoutError::Timeout)) {
                return;
            }
        }
    });
    Reader { slot, stop, thread }
}

impl<T> Reader<T> {
    /// The newest copy the reader left (None: nothing new), or an error once its thread is gone.
    pub fn take(&self) -> Option<(T, Option<String>)> {
        self.slot.lock().unwrap_or_else(|e| e.into_inner()).take()
    }
}
