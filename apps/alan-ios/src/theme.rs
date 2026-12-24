//! Authentic Alan Paper (Light) + Slate (Dark) adaptive semantic design tokens,
//! Apple HIG layout constants, and crisp inline monochrome SVG icons for `apps/alan-ios`.
//!
//! All surface, ink, hairline, and accent colors use `nsh_core::prelude::AdaptiveColor`
//! so iOS 26 Liquid Glass and content surfaces adapt automatically to Light and Dark
//! appearance with zero gradients and zero box-in-box clutter.

use nsh_core::prelude::*;

/// Apple HIG minimum touch target dimension (44×44pt).
pub const HIG_MIN_TAP_TARGET_PT: f32 = 44.0;

/// Minimum spacing between adjacent interactive controls (pt).
pub const HIG_CONTROL_GAP_PT: f32 = 8.0;

/// Standard iOS horizontal content margin (pt).
pub const HIG_HORIZONTAL_MARGIN_PT: f32 = 16.0;

/// Fallback top safe area inset on iOS (Dynamic Island / status bar) before UIKit delivers insets.
pub const HIG_IOS_FALLBACK_TOP_INSET_PT: f32 = 62.0;

/// Fallback bottom safe area inset on iOS (Home Indicator) before UIKit delivers insets.
pub const HIG_IOS_FALLBACK_BOTTOM_INSET_PT: f32 = 34.0;

/// Floating top Liquid Glass header bar height (pt).
pub const TOP_CHROME_HEIGHT_PT: f32 = 44.0;

/// Apple Inset Grouped List card corner radius (pt).
pub const CARD_RADIUS_PT: f32 = 18.0;

/// Inset grouped row / card internal padding (pt).
pub const CARD_PADDING_PT: f32 = 14.0;

/// Inner preview / diff container corner radius (pt).
pub const INNER_PREVIEW_RADIUS_PT: f32 = 12.0;

/// Capsule / pill corner radius (pt).
pub const PILL_RADIUS_PT: f32 = 999.0;

/// Bottom scroll clearance so Home list scrolls cleanly behind the single floating Quick Dispatch capsule.
pub const HOME_BOTTOM_CLEARANCE_PT: f32 = 104.0;

/// Bottom scroll clearance so Detail Tape scrolls cleanly behind the single morphing Decision/Reply dock.
pub const DETAIL_BOTTOM_CLEARANCE_PT: f32 = 168.0;

/// Authentic Alan Paper (Light) + Slate (Dark) adaptive semantic palette.
pub struct ThemePalette;

impl ThemePalette {
    /// Window canvas (`Paper #FBFAF4` / `Slate #191F2A`).
    pub const BG_CANVAS: AdaptiveColor = AdaptiveColor::rgb(0xFBFAF4, 0x191F2A);

    /// Inset grouped card fill (`#FFFEF9` / `#1F2634`).
    pub const SURFACE_CARD: AdaptiveColor = AdaptiveColor::rgb(0xFFFEF9, 0x1F2634);

    /// Soft well surface: user tape bubbles, secondary pills, inputs (`#ECEEEA` / `#252E3E`).
    pub const SURFACE_ELEVATED: AdaptiveColor = AdaptiveColor::rgb(0xECEEEA, 0x252E3E);

    /// Monospace diff / evidence container fill (`#FFFEF9` / `#1F2634`).
    pub const SURFACE_CODE: AdaptiveColor = AdaptiveColor::rgb(0xFFFEF9, 0x1F2634);

    /// 1pt hairline separator / card border (`#D8D9D2` / `#313B4B`).
    pub const BORDER_HAIRLINE: AdaptiveColor = AdaptiveColor::rgb(0xD8D9D2, 0x313B4B);

    /// Stronger hairline / disclosure chevron ink (`#9EA6B1` / `#4C596B`).
    pub const BORDER_STRONG: AdaptiveColor = AdaptiveColor::rgb(0x9EA6B1, 0x4C596B);

    /// Primary label ink (`#172038` / `#EDECE2`).
    pub const TEXT_PRIMARY: AdaptiveColor = AdaptiveColor::rgb(0x172038, 0xEDECE2);

    /// Secondary muted ink (`#626879` / `#A9B2C7`).
    pub const TEXT_SECONDARY: AdaptiveColor = AdaptiveColor::rgb(0x626879, 0xA9B2C7);

    /// Tertiary faint metadata / section header ink (`#767E90` / `#7E889E`).
    pub const TEXT_TERTIARY: AdaptiveColor = AdaptiveColor::rgb(0x767E90, 0x7E889E);

    /// High-contrast label rendered over International Klein Blue primary buttons.
    pub const TEXT_ON_ACCENT: AdaptiveColor = AdaptiveColor::rgb(0xFFFFFF, 0xFFFFFF);

    /// Text/link accent: International Klein Blue (`#002FA7` light / `#97BAFF` dark).
    pub const ACCENT_BLUE: AdaptiveColor = AdaptiveColor::rgb(0x002FA7, 0x97BAFF);

    /// Primary saturated action fill (`#002FA7` light / `#194CAF` dark).
    pub const ACTION_PRIMARY: AdaptiveColor = AdaptiveColor::rgb(0x002FA7, 0x194CAF);

    /// Soft accent wash for active mic / secondary highlights.
    pub const ACCENT_BLUE_TINT: AdaptiveColor = AdaptiveColor::rgb(0xE7EDF8, 0x223047);

    /// Running / Connected / Diff-add green (`#00654F` / `#22C55E`).
    pub const STATUS_LIVE: AdaptiveColor = AdaptiveColor::rgb(0x00654F, 0x22C55E);

    /// Soft green wash for diff additions and live badges.
    pub const STATUS_LIVE_TINT: AdaptiveColor = AdaptiveColor::rgb(0xE6F2EE, 0x1B312B);

    /// Attention / Needs You / OTA Update amber (`#D97706` / `#F59E0B`).
    pub const STATUS_AMBER: AdaptiveColor = AdaptiveColor::rgb(0xD97706, 0xF59E0B);

    /// Soft amber wash.
    pub const STATUS_AMBER_TINT: AdaptiveColor = AdaptiveColor::rgb(0xFBF0DF, 0x352A1D);

    /// Destructive / Interrupt / Diff-del red (`#DC2626` / `#EF4444`).
    pub const STATUS_DANGER: AdaptiveColor = AdaptiveColor::rgb(0xDC2626, 0xEF4444);

    /// Soft red wash for diff deletions and destructive pills.
    pub const STATUS_DANGER_TINT: AdaptiveColor = AdaptiveColor::rgb(0xFCEAEA, 0x362026);

    /// Translucent tint for floating iOS 26 Liquid Glass navigation & bottom dock chrome.
    pub fn glass_chrome_tint() -> AdaptiveColor {
        AdaptiveColor::rgb(0xFFFEF9, 0x222B3A).opacity(0.72)
    }

    /// Subtle translucent diff addition background.
    pub fn diff_add_bg() -> AdaptiveColor {
        Self::STATUS_LIVE.opacity(0.11)
    }

    /// Subtle translucent diff deletion background.
    pub fn diff_del_bg() -> AdaptiveColor {
        Self::STATUS_DANGER.opacity(0.10)
    }
}

/// All core surface & ink tokens exposed for contrast / light-dark distinctness verification.
pub fn core_adaptive_tokens() -> [(&'static str, AdaptiveColor); 13] {
    [
        ("bg_canvas", ThemePalette::BG_CANVAS),
        ("surface_card", ThemePalette::SURFACE_CARD),
        ("surface_elevated", ThemePalette::SURFACE_ELEVATED),
        ("border_hairline", ThemePalette::BORDER_HAIRLINE),
        ("border_strong", ThemePalette::BORDER_STRONG),
        ("text_primary", ThemePalette::TEXT_PRIMARY),
        ("text_secondary", ThemePalette::TEXT_SECONDARY),
        ("text_tertiary", ThemePalette::TEXT_TERTIARY),
        ("accent_blue", ThemePalette::ACCENT_BLUE),
        ("action_primary", ThemePalette::ACTION_PRIMARY),
        ("status_live", ThemePalette::STATUS_LIVE),
        ("status_amber", ThemePalette::STATUS_AMBER),
        ("status_danger", ThemePalette::STATUS_DANGER),
    ]
}

/// Inline monochrome SVG icons (`currentColor`) sized cleanly for iOS buttons & pills.
pub mod icons {
    use nsh_core::prelude::*;

    pub const GEAR: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z"/></svg>"##;

    pub const CHEVRON_LEFT: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.3" stroke-linecap="round" stroke-linejoin="round"><polyline points="15 18 9 12 15 6"/></svg>"##;

    pub const CHEVRON_RIGHT: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.3" stroke-linecap="round" stroke-linejoin="round"><polyline points="9 18 15 12 9 6"/></svg>"##;

    pub const ELLIPSIS: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><circle cx="5" cy="12" r="1.9"/><circle cx="12" cy="12" r="1.9"/><circle cx="19" cy="12" r="1.9"/></svg>"##;

    pub const CLOSE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><line x1="18" y1="6" x2="6" y2="18"/><line x1="6" y1="6" x2="18" y2="18"/></svg>"##;

    pub const FACE_ID: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M4 8V6a2 2 0 0 1 2-2h2"/><path d="M16 4h2a2 2 0 0 1 2 2v2"/><path d="M4 16v2a2 2 0 0 0 2 2h2"/><path d="M16 20h2a2 2 0 0 0 2-2v-2"/><path d="M9 10v1"/><path d="M15 10v1"/><path d="M12 10v3h-1"/><path d="M9.5 15.5c.8.8 1.6 1.2 2.5 1.2s1.7-.4 2.5-1.2"/></svg>"##;

    pub const MIC: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="9" y="2" width="6" height="12" rx="3"/><path d="M5 10v2a7 7 0 0 0 14 0v-2"/><line x1="12" y1="19" x2="12" y2="22"/></svg>"##;

    pub const ARROW_UP: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"><line x1="12" y1="19" x2="12" y2="5"/><polyline points="5 12 12 5 19 12"/></svg>"##;

    pub const QR_CODE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="3" width="7" height="7" rx="1"/><rect x="14" y="3" width="7" height="7" rx="1"/><rect x="3" y="14" width="7" height="7" rx="1"/><path d="M14 14h3v3h-3z"/><path d="M20 14v3h-3"/><path d="M14 20h6"/></svg>"##;

    /// Render an inline SVG icon at `size_pt × size_pt` tinted with `color`.
    pub fn symbol_svg(markup: &'static str, size_pt: f32, color: AdaptiveColor) -> Svg {
        svg(markup).w(px(size_pt)).h(px(size_pt)).text_color(color)
    }
}
