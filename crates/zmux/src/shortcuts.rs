//! Single table of app chords shown in menus, tooltips and hints, checked against the real
//! key mapping in `terminal_input` so a label cannot drift from the chord.
use crate::terminal_input::AppShortcut;

/// Every app shortcut that is a Ctrl+Shift+<letter> chord.
pub const CHORDS: [(AppShortcut, char); 16] = [
    (AppShortcut::NewWorkspace, 'N'),
    (AppShortcut::SplitRight, 'D'),
    (AppShortcut::SplitDown, 'E'),
    (AppShortcut::ClosePane, 'W'),
    (AppShortcut::ToggleDiff, 'G'),
    (AppShortcut::ToggleBoard, 'B'),
    (AppShortcut::TogglePalette, 'P'),
    (AppShortcut::ToggleSync, 'S'),
    (AppShortcut::ToggleZoom, 'M'),
    (AppShortcut::ToggleZen, 'Z'),
    (AppShortcut::ToggleFrost, 'T'),
    (AppShortcut::ResizeShrink, 'H'),
    (AppShortcut::ResizeGrow, 'L'),
    (AppShortcut::NextUnread, 'I'),
    (AppShortcut::CopyBuffer, 'C'),
    (AppShortcut::PasteClipboard, 'V'),
];

fn key(s: AppShortcut) -> Option<char> {
    CHORDS.iter().find(|(a, _)| *a == s).map(|(_, k)| *k)
}

/// Compact menu label such as `^⇧N`; None when the action has no chord.
pub fn label(s: AppShortcut) -> Option<String> {
    key(s).map(|k| format!("^⇧{k}"))
}

/// Spelled-out chord such as `Ctrl+Shift+N`.
pub fn long_label(s: AppShortcut) -> Option<String> {
    key(s).map(|k| format!("Ctrl+Shift+{k}"))
}

/// Tooltip text: the action name plus its chord when it has one.
pub fn tip(name: &str, s: Option<AppShortcut>) -> String {
    match s.and_then(long_label) {
        Some(chord) => format!("{name} ({chord})"),
        None => name.to_string(),
    }
}

/// Bottom-bar hint line built from the same table.
pub fn status_hint() -> String {
    let l = |s, name: &str| format!("{} {name}", label(s).unwrap_or_default());
    [
        l(AppShortcut::TogglePalette, "palette"),
        l(AppShortcut::ToggleSync, "sync"),
        l(AppShortcut::ToggleZoom, "zoom"),
        l(AppShortcut::ToggleZen, "zen"),
        l(AppShortcut::ToggleFrost, "glass"),
    ]
    .join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal_input::{map_keystroke, InputAction};

    fn press(k: char) -> InputAction {
        map_keystroke(&k.to_ascii_lowercase().to_string(), None, true, true, false)
    }

    #[test]
    fn every_label_is_a_real_chord() {
        for (s, k) in CHORDS {
            assert_eq!(press(k), InputAction::Shortcut(s), "Ctrl+Shift+{k}");
            assert_eq!(label(s).unwrap(), format!("^⇧{k}"));
            assert_eq!(long_label(s).unwrap(), format!("Ctrl+Shift+{k}"));
        }
    }

    #[test]
    fn every_real_ctrl_shift_chord_is_in_the_table() {
        for k in 'a'..='z' {
            if let InputAction::Shortcut(s) = press(k) {
                assert_eq!(key(s), Some(k.to_ascii_uppercase()), "chord {k} missing");
            }
        }
    }

    #[test]
    fn status_hint_matches_the_old_text() {
        assert_eq!(
            status_hint(),
            "^⇧P palette · ^⇧S sync · ^⇧M zoom · ^⇧Z zen · ^⇧T glass"
        );
    }

    #[test]
    fn chords_are_unique() {
        for (i, (_, a)) in CHORDS.iter().enumerate() {
            assert!(CHORDS[i + 1..].iter().all(|(_, b)| a != b), "{a} repeated");
        }
    }

    #[test]
    fn actions_without_a_chord_show_none() {
        assert_eq!(label(AppShortcut::ScrollUp), None);
        assert_eq!(tip("New Git Worktree", None), "New Git Worktree");
        assert_eq!(
            tip("Close pane", Some(AppShortcut::ClosePane)),
            "Close pane (Ctrl+Shift+W)"
        );
    }

    #[test]
    fn palette_shortcut_strings_match_real_chords() {
        use crate::palette::build_palette_entries;
        for e in build_palette_entries(&[]) {
            let Some(sc) = e.shortcut else { continue };
            let k = sc.strip_prefix("Ctrl+Shift+").expect(sc);
            let k = k.chars().next().unwrap();
            assert!(matches!(press(k), InputAction::Shortcut(_)), "{sc}");
        }
    }
}
