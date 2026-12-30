//! What keys, clicks and the wheel are to the program in the terminal: the bytes it gets.
use alacritty_terminal::term::TermMode;
use eframe::egui;

/// A left click (press and release) at 1-based `col`, `row` as the program asked to get mouse reports; None if
/// it didn't.
pub(super) fn click_bytes(mode: TermMode, col: usize, row: usize, alt: bool) -> Option<Vec<u8>> {
    let press = left_button_bytes(mode, Button::Press, col, row, alt)?;
    Some([press, left_button_bytes(mode, Button::Release, col, row, alt)?].concat())
}

/// Whether the left button goes to the program instead of selecting here: it is on the alternate screen and
/// asked for drag reports, as Claude's full-screen view does (it selects, scrolls the conversation while the
/// drag is at the top or bottom, and copies on release by itself). A program that only asked for clicks, or
/// one on the normal screen (Claude's inline view, a shell), gets the local selection.
pub(super) fn drags_to_program(mode: TermMode) -> bool {
    mode.contains(TermMode::ALT_SCREEN) && mode.intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Button {
    Press,
    Drag,
    Release,
}

/// The left button pressed, moved while held, or released at 1-based `col`, `row`, as the program asked to get
/// mouse reports (SGR, or the old encoding where a release is button 3); None if it didn't ask.
pub(super) fn left_button_bytes(mode: TermMode, ev: Button, col: usize, row: usize, alt: bool) -> Option<Vec<u8>> {
    if !mode.intersects(TermMode::MOUSE_MODE) {
        return None;
    }
    let mut btn = if alt { 8u8 } else { 0 };
    if ev == Button::Drag {
        btn |= 32;
    }
    if mode.contains(TermMode::SGR_MOUSE) {
        let end = if ev == Button::Release { 'm' } else { 'M' };
        return Some(format!("\x1b[<{btn};{col};{row}{end}").into_bytes());
    }
    if ev == Button::Release {
        btn |= 3;
    }
    Some(vec![0x1b, b'[', b'M', 32 + btn, (32 + col.min(223)) as u8, (32 + row.min(223)) as u8])
}

/// The lines a mouse's wheel moves the text by.
/// `speeds_up`: the system makes more of a notch the faster they come (macOS: up to 7 or so), rather than count them;
/// that is added to the three, not multiplied by them. `program`: one that takes the wheel gets three steps a notch, no
/// more: Claude goes faster by itself the faster they come, and both together turned whole pages.
pub(super) fn notch_lines(delta: f32, speeds_up: bool, program: bool) -> f32 {
    match speeds_up && delta.abs() > 1.0 {
        true if program => 3.0 * delta.signum(),
        true => delta + 2.0 * delta.signum(),
        false => delta * 3.0,
    }
}

/// Wheel steps (n > 0 = up) for an app that asked for mouse reports (SGR or X10), or arrow keys for a
/// full-screen app with alternate scroll; None = scroll our own scrollback.
pub(super) fn wheel_bytes(mode: TermMode, n: i32, col: usize, row: usize) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    if mode.intersects(TermMode::MOUSE_MODE) {
        let btn = if n > 0 { 64u8 } else { 65 };
        for _ in 0..n.unsigned_abs() {
            if mode.contains(TermMode::SGR_MOUSE) {
                out.extend(format!("\x1b[<{btn};{col};{row}M").into_bytes());
            } else {
                out.extend([0x1b, b'[', b'M', 32 + btn, (32 + col.min(223)) as u8, (32 + row.min(223)) as u8]);
            }
        }
        return Some(out);
    }
    if mode.contains(TermMode::ALT_SCREEN) && mode.contains(TermMode::ALTERNATE_SCROLL) {
        let key = match (n > 0, mode.contains(TermMode::APP_CURSOR)) {
            (true, true) => "\x1bOA",
            (true, false) => "\x1b[A",
            (false, true) => "\x1bOB",
            (false, false) => "\x1b[B",
        };
        return Some(key.repeat(n.unsigned_abs() as usize).into_bytes());
    }
    None
}

/// Bytes for a key press (xterm conventions). Shift+Enter sends ESC CR, which Claude Code reads as a newline.
pub(super) fn key_bytes(key: egui::Key, m: egui::Modifiers, mode: TermMode) -> Option<Vec<u8>> {
    use egui::Key::*;
    let app = mode.contains(TermMode::APP_CURSOR);
    let modnum = 1 + (m.shift as u8) + 2 * (m.alt as u8) + 4 * (m.ctrl as u8);
    let csi = |c: char| -> Vec<u8> {
        if modnum > 1 {
            format!("\x1b[1;{modnum}{c}").into_bytes()
        } else if app {
            format!("\x1bO{c}").into_bytes()
        } else {
            format!("\x1b[{c}").into_bytes()
        }
    };
    let tilde = |n: u8| -> Vec<u8> {
        if modnum > 1 { format!("\x1b[{n};{modnum}~").into_bytes() } else { format!("\x1b[{n}~").into_bytes() }
    };
    if cfg!(target_os = "macos") && m.mac_cmd && !m.ctrl {
        // Cmd is not a terminal modifier: line-editing keys of mac terminals, nothing for the rest
        return match key {
            ArrowLeft => Some(vec![0x01]),  // ^A line start
            ArrowRight => Some(vec![0x05]), // ^E line end
            Backspace => Some(vec![0x15]),  // ^U delete to line start
            Enter if m.shift => Some(b"\x1b\r".to_vec()),
            _ => None,
        };
    }
    let b = match key {
        Enter if m.shift || m.alt => b"\x1b\r".to_vec(),
        Enter => b"\r".to_vec(),
        Backspace if m.ctrl => vec![0x17],
        Backspace if m.alt => b"\x1b\x7f".to_vec(),
        Backspace => vec![0x7f],
        Tab if m.shift => b"\x1b[Z".to_vec(),
        Tab => b"\t".to_vec(),
        Escape => vec![0x1b],
        ArrowUp => csi('A'),
        ArrowDown => csi('B'),
        ArrowRight => csi('C'),
        ArrowLeft => csi('D'),
        Home => csi('H'),
        End => csi('F'),
        PageUp => tilde(5),
        PageDown => tilde(6),
        Insert => tilde(2),
        Delete => tilde(3),
        F1 => b"\x1bOP".to_vec(),
        F2 => b"\x1bOQ".to_vec(),
        F3 => b"\x1bOR".to_vec(),
        F4 => b"\x1bOS".to_vec(),
        F5 => tilde(15),
        F6 => tilde(17),
        F7 => tilde(18),
        F8 => tilde(19),
        F9 => tilde(20),
        F10 => tilde(21),
        F11 => tilde(23),
        F12 => tilde(24),
        _ if m.ctrl && !m.shift => {
            // Ctrl+letter / symbol → control byte (egui sends no Text event for these)
            let name = key.name();
            let c = name.chars().next()?;
            if name.len() == 1 && c.is_ascii_alphabetic() {
                let mut v = vec![(c.to_ascii_lowercase() as u8) & 0x1f];
                if m.alt {
                    v.insert(0, 0x1b);
                }
                v
            } else {
                match key {
                    OpenBracket => vec![0x1b],
                    Backslash => vec![0x1c],
                    CloseBracket => vec![0x1d],
                    Space => vec![0x00],
                    Slash | Minus => vec![0x1f],
                    _ => return None,
                }
            }
        }
        _ => return None,
    };
    Some(b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Key, Modifiers};

    fn k(key: Key, m: Modifiers) -> Vec<u8> {
        key_bytes(key, m, TermMode::empty()).unwrap_or_default()
    }

    #[test]
    fn keys_claude_code_needs() {
        assert_eq!(k(Key::Enter, Modifiers::NONE), b"\r");
        assert_eq!(k(Key::Enter, Modifiers::SHIFT), b"\x1b\r"); // newline in Claude's prompt
        assert_eq!(k(Key::Tab, Modifiers::SHIFT), b"\x1b[Z"); // mode switch
        assert_eq!(k(Key::Escape, Modifiers::NONE), b"\x1b");
        assert_eq!(k(Key::R, Modifiers::CTRL), vec![0x12]);
        assert_eq!(k(Key::Backspace, Modifiers::NONE), vec![0x7f]);
        assert_eq!(k(Key::ArrowUp, Modifiers::NONE), b"\x1b[A");
        assert_eq!(k(Key::ArrowUp, Modifiers::CTRL), b"\x1b[1;5A");
        assert_eq!(key_bytes(Key::ArrowUp, Modifiers::NONE, TermMode::APP_CURSOR).unwrap(), b"\x1bOA");
        assert_eq!(k(Key::PageDown, Modifiers::NONE), b"\x1b[6~");
        assert!(key_bytes(Key::A, Modifiers::NONE, TermMode::empty()).is_none()); // comes as Text
    }

    #[test]
    fn wheel_goes_to_claude_not_prompt_history() {
        // Claude's fullscreen UI: ?1049h + ?1000h + ?1006h → SGR wheel events at the pointer cell
        let claude = TermMode::ALT_SCREEN | TermMode::MOUSE_REPORT_CLICK | TermMode::SGR_MOUSE | TermMode::ALTERNATE_SCROLL;
        assert_eq!(wheel_bytes(claude, 2, 10, 5).unwrap(), b"\x1b[<64;10;5M\x1b[<64;10;5M");
        assert_eq!(wheel_bytes(claude, -1, 1, 1).unwrap(), b"\x1b[<65;1;1M");
        // less/vim style: alternate screen, no mouse → arrows
        assert_eq!(wheel_bytes(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL, 1, 1, 1).unwrap(), b"\x1b[A");
        // plain shell → our scrollback
        assert!(wheel_bytes(TermMode::empty(), 3, 1, 1).is_none());
        // a click goes to the program only when it asked for mouse reports
        assert_eq!(click_bytes(claude, 12, 40, false).unwrap(), b"\x1b[<0;12;40M\x1b[<0;12;40m");
        assert_eq!(click_bytes(claude, 1, 1, true).unwrap(), b"\x1b[<8;1;1M\x1b[<8;1;1m");
        assert_eq!(click_bytes(TermMode::MOUSE_REPORT_CLICK, 1, 2, false).unwrap(), b"\x1b[M !\"\x1b[M#!\"");
        assert!(click_bytes(TermMode::ALT_SCREEN | TermMode::SGR_MOUSE, 1, 1, false).is_none());
    }

    #[test]
    fn left_button_goes_to_a_full_screen_program_that_asked_for_drags() {
        // Claude's full-screen view (mouse "full": ?1000 ?1002 ?1003 ?1006 on the alternate screen)
        let full = TermMode::ALT_SCREEN | TermMode::MOUSE_REPORT_CLICK | TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION | TermMode::SGR_MOUSE;
        assert!(drags_to_program(full));
        // CLAUDE_CODE_DISABLE_MOUSE_CLICKS ("scroll": ?1000 ?1006), Claude's inline view, a shell: selected here
        assert!(!drags_to_program(TermMode::ALT_SCREEN | TermMode::MOUSE_REPORT_CLICK | TermMode::SGR_MOUSE));
        assert!(!drags_to_program(TermMode::MOUSE_DRAG | TermMode::SGR_MOUSE));
        assert!(!drags_to_program(TermMode::empty()));
        assert_eq!(left_button_bytes(full, Button::Press, 12, 40, false).unwrap(), b"\x1b[<0;12;40M");
        assert_eq!(left_button_bytes(full, Button::Drag, 13, 1, false).unwrap(), b"\x1b[<32;13;1M");
        assert_eq!(left_button_bytes(full, Button::Release, 13, 1, false).unwrap(), b"\x1b[<0;13;1m");
        assert_eq!(left_button_bytes(full, Button::Drag, 1, 2, true).unwrap(), b"\x1b[<40;1;2M");
        // the old encoding: drag = 32 + button, release = button 3
        let old = TermMode::ALT_SCREEN | TermMode::MOUSE_DRAG;
        assert_eq!(left_button_bytes(old, Button::Drag, 1, 2, false).unwrap(), b"\x1b[M@!\"");
        assert_eq!(left_button_bytes(old, Button::Release, 1, 2, false).unwrap(), b"\x1b[M#!\"");
        assert!(left_button_bytes(TermMode::ALT_SCREEN, Button::Press, 1, 1, false).is_none());
    }
}
