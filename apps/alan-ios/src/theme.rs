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

/// Pure native Apple iOS 26 system adaptive palette (Pure White Light / True OLED Dark).
pub struct ThemePalette;

impl ThemePalette {
    /// Root full-bleed canvas (`#FFFFFF` pure white light / `#000000` OLED dark).
    pub const BG_CANVAS: AdaptiveColor = AdaptiveColor::rgb(0xFFFFFF, 0x000000);

    /// Elevated sheet / grouped section fill (`#F9F9FB` light / `#1C1C1E` dark).
    pub const SURFACE_CARD: AdaptiveColor = AdaptiveColor::rgb(0xF9F9FB, 0x1C1C1E);

    /// Secondary well surface: user tape bubbles, secondary pills, inputs (`#F2F2F7` / `#2C2C2E`).
    pub const SURFACE_ELEVATED: AdaptiveColor = AdaptiveColor::rgb(0xF2F2F7, 0x2C2C2E);

    /// Monospace diff / evidence container fill (`#F9F9FB` / `#1C1C1E`).
    pub const SURFACE_CODE: AdaptiveColor = AdaptiveColor::rgb(0xF9F9FB, 0x1C1C1E);

    /// Subtle hairline separator (`#E5E5EA` / `#2C2C2E`).
    pub const BORDER_HAIRLINE: AdaptiveColor = AdaptiveColor::rgb(0xE5E5EA, 0x2C2C2E);

    /// Stronger hairline / disclosure chevron ink (`#C7C7CC` / `#48484A`).
    pub const BORDER_STRONG: AdaptiveColor = AdaptiveColor::rgb(0xC7C7CC, 0x48484A);

    /// Primary label ink (`#000000` / `#FFFFFF`).
    pub const TEXT_PRIMARY: AdaptiveColor = AdaptiveColor::rgb(0x000000, 0xFFFFFF);

    /// Secondary muted ink (`#6E6E73` / `#98989D`).
    pub const TEXT_SECONDARY: AdaptiveColor = AdaptiveColor::rgb(0x6E6E73, 0x98989D);

    /// Tertiary faint metadata / section header ink (`#8E8E93` / `#636366`).
    pub const TEXT_TERTIARY: AdaptiveColor = AdaptiveColor::rgb(0x8E8E93, 0x636366);

    /// High-contrast label rendered over primary action buttons.
    pub const TEXT_ON_ACCENT: AdaptiveColor = AdaptiveColor::rgb(0xFFFFFF, 0xFFFFFF);

    /// Native iOS System Blue accent (`#007AFF` light / `#0A84FF` dark).
    pub const ACCENT_BLUE: AdaptiveColor = AdaptiveColor::rgb(0x007AFF, 0x0A84FF);

    /// Primary saturated action fill (`#007AFF` light / `#0A84FF` dark).
    pub const ACTION_PRIMARY: AdaptiveColor = AdaptiveColor::rgb(0x007AFF, 0x0A84FF);

    /// Soft accent wash for active filter / secondary highlights.
    pub const ACCENT_BLUE_TINT: AdaptiveColor = AdaptiveColor::rgb(0xE5F1FF, 0x0D2A4A);

    /// Running / Connected / Diff-add green (`#248A3D` / `#30D158`).
    pub const STATUS_LIVE: AdaptiveColor = AdaptiveColor::rgb(0x248A3D, 0x30D158);

    /// Soft green wash for diff additions and live badges.
    pub const STATUS_LIVE_TINT: AdaptiveColor = AdaptiveColor::rgb(0xE8F8ED, 0x11331B);

    /// Attention / Needs You / OTA Update amber (`#D97706` / `#FF9F0A`).
    pub const STATUS_AMBER: AdaptiveColor = AdaptiveColor::rgb(0xD97706, 0xFF9F0A);

    /// Soft amber wash.
    pub const STATUS_AMBER_TINT: AdaptiveColor = AdaptiveColor::rgb(0xFFF3E0, 0x3A2508);

    /// Destructive / Interrupt / Diff-del red (`#D70015` / `#FF453A`).
    pub const STATUS_DANGER: AdaptiveColor = AdaptiveColor::rgb(0xD70015, 0xFF453A);

    /// Soft red wash for diff deletions and destructive pills.
    pub const STATUS_DANGER_TINT: AdaptiveColor = AdaptiveColor::rgb(0xFFE5E7, 0x3B1519);

    /// Clear, neutral translucent tint for floating iOS 26 Liquid Glass navigation & bottom dock chrome.
    pub fn glass_chrome_tint() -> AdaptiveColor {
        AdaptiveColor::rgb(0xFFFFFF, 0x1C1C1E).opacity(0.20)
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

    pub const CHEVRON_DOWN: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><polyline points="6 9 12 15 18 9"/></svg>"##;

    pub const LAPTOP: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="4" width="18" height="12" rx="2"/><line x1="2" y1="20" x2="22" y2="20"/></svg>"##;

    pub const FILTER: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><line x1="4" y1="6" x2="20" y2="6"/><line x1="7" y1="12" x2="17" y2="12"/><line x1="10" y1="18" x2="14" y2="18"/></svg>"##;

    pub const FOLDER: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M22 19a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h5l2 3h9a2 2 0 0 1 2 2z"/></svg>"##;

    pub const PLUS: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><line x1="12" y1="5" x2="12" y2="19"/><line x1="5" y1="12" x2="19" y2="12"/></svg>"##;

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
