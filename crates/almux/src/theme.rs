use std::path::Path;

use gpui::{rgba, Rgba, WindowBackgroundAppearance};
use serde::{Deserialize, Serialize};

// Pure neutral black & grayscale palette (zero blue tint: R == G == B).
pub const RGB_BASE: u32 = 0x060606;
pub const RGB_SIDEBAR: u32 = 0x0c0c0c;
pub const RGB_HEADER: u32 = 0x111111;
pub const RGB_CARD: u32 = 0x141414;
pub const RGB_CARD_ACTIVE: u32 = 0x1e1e1e;
pub const RGB_BORDER: u32 = 0x262626;
pub const RGB_BORDER_FOCUS: u32 = 0x737373;
pub const RGB_TEXT_PRIMARY: u32 = 0xe5e5e5;
pub const RGB_TEXT_MUTED: u32 = 0x8a8a8a;
pub const RGB_CURSOR: u32 = 0xd4d4d4;

// Minimal semantic accents only for notifications and git diffs.
pub const RGB_NOTIFY: u32 = 0xf59e0b;
pub const RGB_DIFF_ADD: u32 = 0x4ade80;
pub const RGB_DIFF_DEL: u32 = 0xf87171;
pub const RGB_DIFF_HUNK: u32 = 0xa3a3a3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct UiPrefs {
    pub frosted: bool,
}

pub fn load_ui_prefs(home: &Path) -> UiPrefs {
    let Ok(raw) = std::fs::read_to_string(home.join("ui.json")) else {
        return UiPrefs::default();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

pub fn save_ui_prefs(home: &Path, prefs: &UiPrefs) -> Result<(), String> {
    std::fs::create_dir_all(home)
        .map_err(|e| format!("create ui prefs dir {}: {e}", home.display()))?;
    let body =
        serde_json::to_string_pretty(prefs).map_err(|e| format!("serialize ui.json: {e}"))?;
    std::fs::write(home.join("ui.json"), body).map_err(|e| format!("write ui.json: {e}"))
}

#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub frosted: bool,
}

impl Theme {
    pub fn from_frosted(frosted: bool) -> Self {
        Self { frosted }
    }

    pub fn window_background(&self) -> WindowBackgroundAppearance {
        if self.frosted {
            WindowBackgroundAppearance::Blurred
        } else {
            WindowBackgroundAppearance::Opaque
        }
    }

    pub fn bg_base_alpha(&self) -> u8 {
        if self.frosted {
            0xb8
        } else {
            0xff
        }
    }

    pub fn bg_sidebar_alpha(&self) -> u8 {
        if self.frosted {
            0xc8
        } else {
            0xff
        }
    }

    pub fn bg_base(&self) -> Rgba {
        with_alpha(RGB_BASE, self.bg_base_alpha())
    }

    pub fn bg_sidebar(&self) -> Rgba {
        with_alpha(RGB_SIDEBAR, self.bg_sidebar_alpha())
    }

    pub fn bg_header(&self) -> Rgba {
        with_alpha(RGB_HEADER, if self.frosted { 0xd4 } else { 0xff })
    }

    pub fn bg_card(&self) -> Rgba {
        with_alpha(RGB_CARD, if self.frosted { 0xba } else { 0xff })
    }

    pub fn bg_card_active(&self) -> Rgba {
        with_alpha(RGB_CARD_ACTIVE, if self.frosted { 0xdc } else { 0xff })
    }

    pub fn border(&self) -> Rgba {
        with_alpha(RGB_BORDER, 0xff)
    }

    pub fn border_focus(&self) -> Rgba {
        with_alpha(RGB_BORDER_FOCUS, 0xff)
    }

    pub fn text_primary(&self) -> Rgba {
        with_alpha(RGB_TEXT_PRIMARY, 0xff)
    }

    pub fn text_muted(&self) -> Rgba {
        with_alpha(RGB_TEXT_MUTED, 0xff)
    }

    pub fn cursor(&self) -> Rgba {
        with_alpha(RGB_CURSOR, 0xff)
    }

    pub fn notify(&self) -> Rgba {
        with_alpha(RGB_NOTIFY, 0xff)
    }

    pub fn diff_add(&self) -> Rgba {
        with_alpha(RGB_DIFF_ADD, 0xff)
    }

    pub fn diff_del(&self) -> Rgba {
        with_alpha(RGB_DIFF_DEL, 0xff)
    }

    pub fn diff_hunk(&self) -> Rgba {
        with_alpha(RGB_DIFF_HUNK, 0xff)
    }

    /// Structural neutral surfaces exposed for invariant testing (must have R == G == B).
    pub fn neutral_surface_rgb_hexes(&self) -> [(&'static str, u32); 10] {
        [
            ("base", RGB_BASE),
            ("sidebar", RGB_SIDEBAR),
            ("header", RGB_HEADER),
            ("card", RGB_CARD),
            ("card_active", RGB_CARD_ACTIVE),
            ("border", RGB_BORDER),
            ("border_focus", RGB_BORDER_FOCUS),
            ("text_primary", RGB_TEXT_PRIMARY),
            ("text_muted", RGB_TEXT_MUTED),
            ("cursor", RGB_CURSOR),
        ]
    }
}

fn with_alpha(rgb_hex: u32, alpha: u8) -> Rgba {
    rgba((rgb_hex << 8) | u32::from(alpha))
}
