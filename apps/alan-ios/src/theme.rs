//! Adaptive System Light + Dark semantic design tokens, concentric radii,
//! Apple HIG layout constants, and crisp inline monochrome SVG icons for `apps/alan-ios`.
//!
//! All surface, ink, hairline, and accent colors use `nsh_core::prelude::AdaptiveColor`
//! so iOS 26 Liquid Glass and elevated content surfaces adapt automatically to
//! Light and Dark appearance with zero hardcoded dark-only hexes.

use nsh_core::prelude::*;

/// Apple HIG minimum touch target dimension (44×44pt).
pub const HIG_MIN_TAP_TARGET_PT: f32 = 44.0;

/// Minimum spacing between adjacent interactive controls (pt).
pub const HIG_CONTROL_GAP_PT: f32 = 8.0;

/// Standard iOS horizontal content margin (pt).
pub const HIG_HORIZONTAL_MARGIN_PT: f32 = 16.0;

/// Standard iOS bottom tab bar interactive height above the bottom safe area (>= 49pt).
pub const HIG_TAB_BAR_HEIGHT_PT: f32 = 52.0;

/// Fallback top safe area inset on iOS (Dynamic Island / status bar) before UIKit delivers insets.
pub const HIG_IOS_FALLBACK_TOP_INSET_PT: f32 = 62.0;

/// Fallback bottom safe area inset on iOS (Home Indicator) before UIKit delivers insets.
pub const HIG_IOS_FALLBACK_BOTTOM_INSET_PT: f32 = 34.0;

/// Floating top Liquid Glass header bar height (pt).
pub const TOP_CHROME_HEIGHT_PT: f32 = 44.0;

/// Concentric card corner radius (pt).
pub const CARD_RADIUS_PT: f32 = 20.0;

/// Concentric card internal padding (pt).
pub const CARD_PADDING_PT: f32 = 14.0;

/// Concentric inner preview / code inset corner radius (pt).
pub const INNER_PREVIEW_RADIUS_PT: f32 = 10.0;

/// Capsule / pill corner radius (pt).
pub const PILL_RADIUS_PT: f32 = 999.0;

/// Bottom scroll clearance so content scrolls cleanly behind the floating tab bar.
pub const FLOATING_TAB_CLEARANCE_PT: f32 = 92.0;

/// Grouped semantic adaptive palette (Light + Dark) following iOS 26 system surfaces.
pub struct ThemePalette;

impl ThemePalette {
    /// Root grouped canvas (`systemGroupedBackground` light / OLED black dark).
    pub const BG_CANVAS: AdaptiveColor = AdaptiveColor::rgb(0xF2F2F7, 0x000000);

    /// Primary content card fill (`secondarySystemGroupedBackground`).
    pub const SURFACE_CARD: AdaptiveColor = AdaptiveColor::rgb(0xFFFFFF, 0x1C1C1E);

    /// Secondary elevated pill / chip / sheet section surface (`tertiarySystemGroupedBackground`).
    pub const SURFACE_ELEVATED: AdaptiveColor = AdaptiveColor::rgb(0xF2F2F7, 0x2C2C2E);

    /// Monospace diff / evidence preview inset fill.
    pub const SURFACE_CODE: AdaptiveColor = AdaptiveColor::rgb(0xF5F6F8, 0x111318);

    /// Subtle 1pt separator / card hairline border.
    pub const BORDER_HAIRLINE: AdaptiveColor = AdaptiveColor::rgb(0xE5E5EA, 0x38383A);

    /// Primary label ink.
    pub const TEXT_PRIMARY: AdaptiveColor = AdaptiveColor::rgb(0x111827, 0xF5F5F7);

    /// Secondary descriptive ink.
    pub const TEXT_SECONDARY: AdaptiveColor = AdaptiveColor::rgb(0x4B5563, 0xAEAEB2);

    /// Tertiary metadata / overline ink.
    pub const TEXT_TERTIARY: AdaptiveColor = AdaptiveColor::rgb(0x6B7280, 0x8E8E93);

    /// High-contrast label rendered over saturated primary pills.
    pub const TEXT_ON_ACCENT: AdaptiveColor = AdaptiveColor::rgb(0xFFFFFF, 0xFFFFFF);

    /// iOS System Blue accent.
    pub const ACCENT_BLUE: AdaptiveColor = AdaptiveColor::rgb(0x007AFF, 0x0A84FF);

    /// Soft blue tint fill for secondary emphasis chips and active pills.
    pub const ACCENT_BLUE_TINT: AdaptiveColor = AdaptiveColor::rgb(0xE5F1FF, 0x0D2A4A);

    /// Live / Connected / Approved green.
    pub const STATUS_LIVE: AdaptiveColor = AdaptiveColor::rgb(0x248A3D, 0x30D158);

    /// Live green soft pill background.
    pub const STATUS_LIVE_TINT: AdaptiveColor = AdaptiveColor::rgb(0xE8F8ED, 0x11331B);

    /// Attention / Needs You / Biometric / OTA Update amber.
    pub const STATUS_AMBER: AdaptiveColor = AdaptiveColor::rgb(0xB25000, 0xFF9F0A);

    /// Soft amber tint background.
    pub const STATUS_AMBER_TINT: AdaptiveColor = AdaptiveColor::rgb(0xFFF3E0, 0x3A2508);

    /// Destructive / Reject / Offline red.
    pub const STATUS_DANGER: AdaptiveColor = AdaptiveColor::rgb(0xD70015, 0xFF453A);

    /// Soft red tint background for secondary Reject / Interrupt pills.
    pub const STATUS_DANGER_TINT: AdaptiveColor = AdaptiveColor::rgb(0xFFE5E7, 0x3B1519);

    /// Monospace diff / code foreground.
    pub const CODE_INK: AdaptiveColor = AdaptiveColor::rgb(0x166534, 0x86EFAC);

    /// Translucent tint for floating Liquid Glass chrome fallback.
    pub fn glass_chrome_tint() -> AdaptiveColor {
        AdaptiveColor::rgb(0xFFFFFF, 0x1C1C1E).opacity(0.22)
    }

    /// Translucent blue tint for interactive Liquid Glass primary pills.
    pub fn glass_accent_tint() -> AdaptiveColor {
        Self::ACCENT_BLUE.opacity(0.24)
    }
}

/// All core surface & ink tokens exposed for contrast / light-dark distinctness verification.
pub fn core_adaptive_tokens() -> [(&'static str, AdaptiveColor); 12] {
    [
        ("bg_canvas", ThemePalette::BG_CANVAS),
        ("surface_card", ThemePalette::SURFACE_CARD),
        ("surface_elevated", ThemePalette::SURFACE_ELEVATED),
        ("surface_code", ThemePalette::SURFACE_CODE),
        ("border_hairline", ThemePalette::BORDER_HAIRLINE),
        ("text_primary", ThemePalette::TEXT_PRIMARY),
        ("text_secondary", ThemePalette::TEXT_SECONDARY),
        ("text_tertiary", ThemePalette::TEXT_TERTIARY),
        ("accent_blue", ThemePalette::ACCENT_BLUE),
        ("status_live", ThemePalette::STATUS_LIVE),
        ("status_amber", ThemePalette::STATUS_AMBER),
        ("status_danger", ThemePalette::STATUS_DANGER),
    ]
}

/// Inline monochrome SVG icons (`currentColor`) sized cleanly for iOS buttons & pills.
pub mod icons {
    use nsh_core::prelude::*;

    pub const FACE_ID: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M4 8V6a2 2 0 0 1 2-2h2"/><path d="M16 4h2a2 2 0 0 1 2 2v2"/><path d="M4 16v2a2 2 0 0 0 2 2h2"/><path d="M16 20h2a2 2 0 0 0 2-2v-2"/><path d="M9 10v1"/><path d="M15 10v1"/><path d="M12 10v3h-1"/><path d="M9.5 15.5c.8.8 1.6 1.2 2.5 1.2s1.7-.4 2.5-1.2"/></svg>"##;

    pub const REFRESH: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M21 12a9 9 0 1 1-2.64-6.36"/><path d="M21 3v6h-6"/></svg>"##;

    pub const MIC: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="9" y="2" width="6" height="12" rx="3"/><path d="M5 10v2a7 7 0 0 0 14 0v-2"/><line x1="12" y1="19" x2="12" y2="22"/></svg>"##;

    pub const ARROW_UP: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"><line x1="12" y1="19" x2="12" y2="5"/><polyline points="6 11 12 5 18 11"/></svg>"##;

    pub const CHEVRON_RIGHT: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><polyline points="9 6 15 12 9 18"/></svg>"##;

    pub const DIFF: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"/><polyline points="14 2 14 8 20 8"/><line x1="9" y1="13" x2="15" y2="13"/><line x1="12" y1="10" x2="12" y2="16"/></svg>"##;

    pub const QR_CODE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="3" width="7" height="7" rx="1"/><rect x="14" y="3" width="7" height="7" rx="1"/><rect x="3" y="14" width="7" height="7" rx="1"/><path d="M14 14h3v3h-3z"/><path d="M20 14v3h-3"/><path d="M14 20h6"/></svg>"##;

    pub const CHECK_CIRCLE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><polyline points="9 12 11 14 15 10"/></svg>"##;

    /// Render an inline SVG icon at `size_pt × size_pt` tinted with `color`.
    pub fn symbol_svg(markup: &'static str, size_pt: f32, color: AdaptiveColor) -> Svg {
        svg(markup).w(px(size_pt)).h(px(size_pt)).text_color(color)
    }
}
