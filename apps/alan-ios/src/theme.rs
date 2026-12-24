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

    /// Native iOS Inset Grouped sheet background (`#F2F2F7` light / `#000000` OLED dark).
    pub const BG_GROUPED: AdaptiveColor = AdaptiveColor::rgb(0xF2F2F7, 0x000000);

    /// Native iOS Inset Grouped card fill (`#FFFFFF` light / `#1C1C1E` dark).
    pub const SURFACE_GROUPED_CARD: AdaptiveColor = AdaptiveColor::rgb(0xFFFFFF, 0x1C1C1E);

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

/// Crisp 24×24 vector monochrome icons rendered via native `nsh` `CanvasView` + CoreGraphics
/// paths using `SvgPaint::CurrentColor` so every glyph adapts dynamically to Light & Dark mode.
pub mod icons {
    use nsh_core::SvgPaint;
    use nsh_core::canvas::{LineCap, LineJoin};
    use nsh_core::prelude::*;

    /// Vector icon specification on a 24×24 coordinate grid.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct IconSpec {
        /// SVG path data (`d` attribute) on a `0 0 24 24` coordinate box.
        pub path: &'static str,
        /// Stroke width in 24×24 grid units (ignored when `filled` is `true`).
        pub stroke_width: f32,
        /// Whether to fill the path (`true`) or stroke it with round caps/joins (`false`).
        pub filled: bool,
    }

    pub const GEAR: IconSpec = IconSpec {
        path: "M15 12a3 3 0 1 1-6 0a3 3 0 0 1 6 0zM19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33a1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82a1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51a1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z",
        stroke_width: 1.9,
        filled: false,
    };

    pub const CHEVRON_LEFT: IconSpec = IconSpec {
        path: "M15 18L9 12L15 6",
        stroke_width: 2.3,
        filled: false,
    };

    pub const CHEVRON_RIGHT: IconSpec = IconSpec {
        path: "M9 18L15 12L9 6",
        stroke_width: 2.3,
        filled: false,
    };

    pub const CHEVRON_DOWN: IconSpec = IconSpec {
        path: "M6 9L12 15L18 9",
        stroke_width: 2.2,
        filled: false,
    };

    pub const LAPTOP: IconSpec = IconSpec {
        path: "M5 4H19a2 2 0 0 1 2 2V14a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2zM2 20H22",
        stroke_width: 1.9,
        filled: false,
    };

    pub const FILTER: IconSpec = IconSpec {
        path: "M4 6H20M7 12H17M10 18H14",
        stroke_width: 1.9,
        filled: false,
    };

    pub const FOLDER: IconSpec = IconSpec {
        path: "M22 19a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h5l2 3h9a2 2 0 0 1 2 2z",
        stroke_width: 1.9,
        filled: false,
    };

    pub const PLUS: IconSpec = IconSpec {
        path: "M12 5V19M5 12H19",
        stroke_width: 2.2,
        filled: false,
    };

    pub const ELLIPSIS: IconSpec = IconSpec {
        path: "M6.9 12a1.9 1.9 0 1 1-3.8 0a1.9 1.9 0 0 1 3.8 0zM13.9 12a1.9 1.9 0 1 1-3.8 0a1.9 1.9 0 0 1 3.8 0zM20.9 12a1.9 1.9 0 1 1-3.8 0a1.9 1.9 0 0 1 3.8 0z",
        stroke_width: 0.0,
        filled: true,
    };

    pub const CLOSE: IconSpec = IconSpec {
        path: "M18 6L6 18M6 6L18 18",
        stroke_width: 2.2,
        filled: false,
    };

    pub const FACE_ID: IconSpec = IconSpec {
        path: "M4 8V6a2 2 0 0 1 2-2h2M16 4h2a2 2 0 0 1 2 2v2M4 16v2a2 2 0 0 0 2 2h2M16 20h2a2 2 0 0 0 2-2v-2M9 10v1M15 10v1M12 10v3h-1M9.5 15.5c.8.8 1.6 1.2 2.5 1.2s1.7-.4 2.5-1.2",
        stroke_width: 2.0,
        filled: false,
    };

    pub const MIC: IconSpec = IconSpec {
        path: "M12 2a3 3 0 0 1 3 3v6a3 3 0 0 1-6 0V5a3 3 0 0 1 3-3zM5 10v2a7 7 0 0 0 14 0v-2M12 19v3",
        stroke_width: 2.0,
        filled: false,
    };

    pub const ARROW_UP: IconSpec = IconSpec {
        path: "M12 19V5M5 12L12 5L19 12",
        stroke_width: 2.4,
        filled: false,
    };

    pub const QR_CODE: IconSpec = IconSpec {
        path: "M4 3h5a1 1 0 0 1 1 1v5a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1zM15 3h5a1 1 0 0 1 1 1v5a1 1 0 0 1-1 1h-5a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1zM4 14h5a1 1 0 0 1 1 1v5a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1v-5a1 1 0 0 1 1-1zM14 14h3v3h-3zM20 14v3h-3M14 20h6",
        stroke_width: 2.0,
        filled: false,
    };

    /// All icons defined in the app, exposed for SVG path parser validation tests.
    pub const ALL: [(&str, IconSpec); 14] = [
        ("gear", GEAR),
        ("chevron_left", CHEVRON_LEFT),
        ("chevron_right", CHEVRON_RIGHT),
        ("chevron_down", CHEVRON_DOWN),
        ("laptop", LAPTOP),
        ("filter", FILTER),
        ("folder", FOLDER),
        ("plus", PLUS),
        ("ellipsis", ELLIPSIS),
        ("close", CLOSE),
        ("face_id", FACE_ID),
        ("mic", MIC),
        ("arrow_up", ARROW_UP),
        ("qr_code", QR_CODE),
    ];

    /// Canonical desktop `Alan` wordmark vector outline (Go Medium, 22pt, tracking -1.1pt,
    /// `43×22` coordinate box), shared directly with `apps/alan-gui/src/desktop/alan.path`.
    pub const ALAN_WORDMARK_PATH: &str = include_str!("../../alan-gui/src/desktop/alan.path");

    /// Render the canonical desktop `Alan` wordmark at `height_pt` tall tinted with `color`.
    pub fn alan_wordmark(height_pt: f32, color: AdaptiveColor) -> CanvasView {
        let scale = height_pt / 22.0;
        let width_pt = 43.0 * scale;
        canvas(move || {
            Painter::new()
                .scale(scale, scale)
                .fill_style_from_view(SvgPaint::CurrentColor)
                .fill_svg(ALAN_WORDMARK_PATH)
        })
        .w(px(width_pt))
        .h(px(height_pt))
        .flex_shrink_0()
        .text_color(color)
    }

    /// Render a crisp vector icon at `size_pt × size_pt` tinted with `color` via CoreGraphics canvas.
    pub fn symbol_svg(icon: IconSpec, size_pt: f32, color: AdaptiveColor) -> CanvasView {
        let scale = size_pt / 24.0;
        canvas(move || {
            let painter = Painter::new().scale(scale, scale);
            if icon.filled {
                painter
                    .fill_style_from_view(SvgPaint::CurrentColor)
                    .fill_svg(icon.path)
            } else {
                painter
                    .stroke_style_from_view(SvgPaint::CurrentColor)
                    .line_width(icon.stroke_width)
                    .line_cap(LineCap::Round)
                    .line_join(LineJoin::Round)
                    .stroke_svg(icon.path)
            }
        })
        .w(px(size_pt))
        .h(px(size_pt))
        .flex_shrink_0()
        .text_color(color)
    }
}
