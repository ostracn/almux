#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppShortcut {
    NewWorkspace,
    SplitRight,
    SplitDown,
    ClosePane,
    ToggleDiff,
    ToggleFrost,
    NextUnread,
    PasteClipboard,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputAction {
    WritePty(Vec<u8>),
    Shortcut(AppShortcut),
    Ignore,
}

/// Map a GPUI keystroke into either an application shortcut or exact VT/PTY bytes.
pub fn map_keystroke(
    key: &str,
    key_char: Option<&str>,
    control: bool,
    shift: bool,
    alt: bool,
) -> InputAction {
    let lower = key.to_ascii_lowercase();

    // App-level shortcuts: Ctrl+Shift+<key>
    if control && shift && !alt {
        match lower.as_str() {
            "n" => return InputAction::Shortcut(AppShortcut::NewWorkspace),
            "d" => return InputAction::Shortcut(AppShortcut::SplitRight),
            "e" => return InputAction::Shortcut(AppShortcut::SplitDown),
            "w" => return InputAction::Shortcut(AppShortcut::ClosePane),
            "g" => return InputAction::Shortcut(AppShortcut::ToggleDiff),
            "t" => return InputAction::Shortcut(AppShortcut::ToggleFrost),
            "i" => return InputAction::Shortcut(AppShortcut::NextUnread),
            "v" => return InputAction::Shortcut(AppShortcut::PasteClipboard),
            _ => {}
        }
    }

    // Standard Ctrl+<letter> control codes (Ctrl+A = 0x01 .. Ctrl+Z = 0x1A).
    if control && !shift && !alt && lower.len() == 1 {
        let byte = lower.as_bytes()[0];
        if byte.is_ascii_lowercase() {
            return InputAction::WritePty(vec![byte - b'a' + 1]);
        }
    }

    // Special terminal keys.
    match lower.as_str() {
        "enter" => return InputAction::WritePty(b"\r".to_vec()),
        "backspace" => return InputAction::WritePty(b"\x7f".to_vec()),
        "tab" => return InputAction::WritePty(b"\t".to_vec()),
        "escape" => return InputAction::WritePty(b"\x1b".to_vec()),
        "space" => return InputAction::WritePty(b" ".to_vec()),
        "up" => return InputAction::WritePty(b"\x1b[A".to_vec()),
        "down" => return InputAction::WritePty(b"\x1b[B".to_vec()),
        "right" => return InputAction::WritePty(b"\x1b[C".to_vec()),
        "left" => return InputAction::WritePty(b"\x1b[D".to_vec()),
        "home" => return InputAction::WritePty(b"\x1b[H".to_vec()),
        "end" => return InputAction::WritePty(b"\x1b[F".to_vec()),
        "delete" => return InputAction::WritePty(b"\x1b[3~".to_vec()),
        "pageup" => return InputAction::WritePty(b"\x1b[5~".to_vec()),
        "pagedown" => return InputAction::WritePty(b"\x1b[6~".to_vec()),
        _ => {}
    }

    // Printable character from OS key translation.
    if let Some(ch) = key_char {
        if !ch.is_empty() && !control {
            if alt {
                let mut bytes = vec![0x1b];
                bytes.extend_from_slice(ch.as_bytes());
                return InputAction::WritePty(bytes);
            }
            return InputAction::WritePty(ch.as_bytes().to_vec());
        }
    }

    // Fallback for single-character keys when `key_char` is omitted.
    if !control && !alt && key.chars().count() == 1 {
        return InputAction::WritePty(key.as_bytes().to_vec());
    }

    InputAction::Ignore
}

/// Insert a visible block cursor marker (`█`) at `cursor_col` (in Unicode scalar values),
/// clamping cleanly to the end of `line` without splitting multi-byte UTF-8 sequences.
pub fn insert_cursor_marker(line: &str, cursor_col: usize) -> String {
    let mut out = String::with_capacity(line.len() + 4);
    let mut inserted = false;
    for (idx, ch) in line.chars().enumerate() {
        if idx == cursor_col {
            out.push('█');
            inserted = true;
        }
        out.push(ch);
    }
    if !inserted {
        out.push('█');
    }
    out
}
