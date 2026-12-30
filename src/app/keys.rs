//! Keys as this platform names and sends them, and input put right before egui sees it.
use eframe::egui::{self, Key, Modifiers};

/// See App::raw_input_hook: KWin's empty preedits, meaningless while nothing is being composed.
pub(super) fn drop_idle_preedits(events: &mut Vec<egui::Event>, composing: bool) {
    if !composing {
        events.retain(|e| !matches!(e, egui::Event::Ime(egui::ImeEvent::Preedit { text, .. }) if text.is_empty()));
    }
}

/// See App::raw_input_hook: a mouse's notch is a line at least.
#[cfg(any(target_os = "macos", test))]
pub(super) fn whole_notches(events: &mut [egui::Event]) {
    for e in events {
        if let egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Line, delta, .. } = e {
            for d in [&mut delta.x, &mut delta.y] {
                if *d != 0.0 && d.abs() < 1.0 {
                    *d = d.signum();
                }
            }
        }
    }
}

/// macOS: the window has no title bar of its own, the traffic-light buttons sit over the top-left corner.
pub(super) const MAC: bool = cfg!(target_os = "macos");

/// Shortcut names in this platform's keys: on macOS ⌘ stands in for Ctrl+Shift and Alt.
pub(super) fn k(s: &str) -> String {
    if MAC { s.replace("Ctrl+Shift+", "⌘").replace("Alt+", "⌘").replace("Alt ", "⌘") } else { s.to_string() }
}

/// Ctrl+Shift+key, or ⌘+key on macOS (extra Shift allowed: ⌘⇧T works too).
pub(super) fn hit(i: &mut egui::InputState, key: Key) -> bool {
    i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, key) || (MAC && i.consume_key(Modifiers::MAC_CMD, key))
}
