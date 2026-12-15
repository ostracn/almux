use std::path::Path;

use gpui::{px, rgba, Pixels, Rgba, WindowBackgroundAppearance};
use serde::{Deserialize, Serialize};

/// Astryx-inspired semantic spacing tokens (no arbitrary magic pixels in components).
pub struct Space;

impl Space {
    pub const XS: f32 = 4.0;
    pub const SM: f32 = 8.0;
    pub const MD: f32 = 12.0;
    pub const LG: f32 = 16.0;

    pub fn xs() -> Pixels {
        px(Self::XS)
    }
    pub fn sm() -> Pixels {
        px(Self::SM)
    }
    pub fn md() -> Pixels {
        px(Self::MD)
    }
    pub fn lg() -> Pixels {
        px(Self::LG)
    }
}

/// Astryx-inspired semantic corner radius tokens.
pub struct Radius;

impl Radius {
    pub const SM: f32 = 4.0;
    pub const MD: f32 = 8.0;
    pub const LG: f32 = 12.0;
    pub const PILL: f32 = 999.0;

    pub fn sm() -> Pixels {
        px(Self::SM)
    }
    pub fn md() -> Pixels {
        px(Self::MD)
    }
    pub fn lg() -> Pixels {
        px(Self::LG)
    }
    pub fn pill() -> Pixels {
        px(Self::PILL)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiPrefs {
    pub frosted: bool,
}

/// Pure neutral black & gray palette (zero blue tint: every structural surface has R == G == B).
/// In frosted mode, surfaces drop to genuine translucency (47%–66% alpha) with specular white
/// hairline borders so OS Acrylic/Mica blur is unmistakably visible behind the window.
#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub frosted: bool,
}

// Structural pure-neutral hex colors (strictly R == G == B).
const BG_BASE_HEX: u32 = 0x070707;
const BG_MENUBAR_HEX: u32 = 0x0c0c0c;
const BG_SIDEBAR_HEX: u32 = 0x0e0e0e;
const BG_PANEL_HEX: u32 = 0x101010;
const BG_PANE_HEX: u32 = 0x090909;
const BG_HEADER_HEX: u32 = 0x131313;
const BG_CARD_HEX: u32 = 0x171717;
const BG_CARD_ACTIVE_HEX: u32 = 0x242424;
const BORDER_HEX: u32 = 0x2a2a2a;
const BORDER_FOCUS_HEX: u32 = 0x5c5c5c;
const TEXT_PRIMARY_HEX: u32 = 0xf2f2f2;
const TEXT_SECONDARY_HEX: u32 = 0xb8b8b8;
const TEXT_MUTED_HEX: u32 = 0x808080;

// Semantic accents (used strictly for notifications & git diff lines).
const NOTIFY_HEX: u32 = 0xe5e5e5;

/// Warm accents (deliberately outside the neutral surface set).
pub const WARM_ORANGE_HEX: u32 = 0xfb923c;
pub const WARM_YELLOW_HEX: u32 = 0xfacc15;
const DIFF_ADD_HEX: u32 = 0x73c991;
const DIFF_DEL_HEX: u32 = 0xe06c75;
const DIFF_HUNK_HEX: u32 = 0xa3a3a3;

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
            0x78
        } else {
            0xff
        }
    }

    pub fn bg_sidebar_alpha(&self) -> u8 {
        if self.frosted {
            0x96
        } else {
            0xff
        }
    }

    pub fn bg_pane_alpha(&self) -> u8 {
        if self.frosted {
            0x8c
        } else {
            0xff
        }
    }

    pub fn bg_base(&self) -> Rgba {
        with_alpha(BG_BASE_HEX, self.bg_base_alpha())
    }

    pub fn bg_menubar(&self) -> Rgba {
        with_alpha(BG_MENUBAR_HEX, if self.frosted { 0xa8 } else { 0xff })
    }

    pub fn bg_sidebar(&self) -> Rgba {
        with_alpha(BG_SIDEBAR_HEX, self.bg_sidebar_alpha())
    }

    pub fn bg_panel(&self) -> Rgba {
        with_alpha(BG_PANEL_HEX, if self.frosted { 0xa8 } else { 0xff })
    }

    /// Dropdown menus stay opaque even when frosted so text behind never shows through.
    pub fn bg_dropdown(&self) -> Rgba {
        with_alpha(BG_PANEL_HEX, 0xff)
    }

    pub fn bg_pane(&self) -> Rgba {
        with_alpha(BG_PANE_HEX, self.bg_pane_alpha())
    }

    pub fn bg_header(&self) -> Rgba {
        with_alpha(BG_HEADER_HEX, if self.frosted { 0xa4 } else { 0xff })
    }

    pub fn bg_card(&self) -> Rgba {
        with_alpha(BG_CARD_HEX, if self.frosted { 0x9c } else { 0xff })
    }

    pub fn bg_card_active(&self) -> Rgba {
        with_alpha(BG_CARD_ACTIVE_HEX, if self.frosted { 0xc0 } else { 0xff })
    }

    pub fn border(&self) -> Rgba {
        if self.frosted {
            rgba(0xffffff1c)
        } else {
            with_alpha(BORDER_HEX, 0xff)
        }
    }

    pub fn border_focus(&self) -> Rgba {
        if self.frosted {
            rgba(0xffffff52)
        } else {
            with_alpha(BORDER_FOCUS_HEX, 0xff)
        }
    }

    pub fn text_primary(&self) -> Rgba {
        with_alpha(TEXT_PRIMARY_HEX, 0xff)
    }

    pub fn text_secondary(&self) -> Rgba {
        with_alpha(TEXT_SECONDARY_HEX, 0xff)
    }

    pub fn text_muted(&self) -> Rgba {
        with_alpha(TEXT_MUTED_HEX, 0xff)
    }

    pub fn notify(&self) -> Rgba {
        with_alpha(NOTIFY_HEX, 0xff)
    }

    pub fn diff_add(&self) -> Rgba {
        with_alpha(DIFF_ADD_HEX, 0xff)
    }

    pub fn diff_del(&self) -> Rgba {
        with_alpha(DIFF_DEL_HEX, 0xff)
    }

    pub fn diff_hunk(&self) -> Rgba {
        with_alpha(DIFF_HUNK_HEX, 0xff)
    }

    /// Exposed for automated tests verifying zero blue/color tint on structural surfaces.
    pub fn neutral_surface_rgb_hexes(&self) -> [(&'static str, u32); 13] {
        [
            ("bg_base", BG_BASE_HEX),
            ("bg_menubar", BG_MENUBAR_HEX),
            ("bg_sidebar", BG_SIDEBAR_HEX),
            ("bg_panel", BG_PANEL_HEX),
            ("bg_pane", BG_PANE_HEX),
            ("bg_header", BG_HEADER_HEX),
            ("bg_card", BG_CARD_HEX),
            ("bg_card_active", BG_CARD_ACTIVE_HEX),
            ("border", BORDER_HEX),
            ("border_focus", BORDER_FOCUS_HEX),
            ("text_primary", TEXT_PRIMARY_HEX),
            ("text_secondary", TEXT_SECONDARY_HEX),
            ("text_muted", TEXT_MUTED_HEX),
        ]
    }
}

/// Warm orange (unread, sync) at the given alpha.
pub fn warm_orange(alpha: u8) -> Rgba {
    with_alpha(WARM_ORANGE_HEX, alpha)
}

/// Warm yellow (activity pulse) at the given alpha.
pub fn warm_yellow(alpha: u8) -> Rgba {
    with_alpha(WARM_YELLOW_HEX, alpha)
}

fn with_alpha(rgb_hex: u32, alpha: u8) -> Rgba {
    rgba((rgb_hex << 8) | u32::from(alpha))
}

pub fn load_ui_prefs(home: &Path) -> UiPrefs {
    let path = home.join("ui.json");
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return UiPrefs::default();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

pub fn save_ui_prefs(home: &Path, prefs: &UiPrefs) -> Result<(), String> {
    std::fs::create_dir_all(home)
        .map_err(|e| format!("create ui prefs dir {}: {e}", home.display()))?;
    let json =
        serde_json::to_string_pretty(prefs).map_err(|e| format!("serialize ui prefs: {e}"))?;
    std::fs::write(home.join("ui.json"), json).map_err(|e| format!("write ui.json: {e}"))
}
