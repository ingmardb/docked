//! "Steam Big Picture Lite" dark visual theme, centralized 10-foot design tokens,
//! and responsive resolution/aspect-ratio zoom scaling.

use eframe::egui::{self, Color32, CornerRadius, Margin, Shadow, Stroke};

use crate::config::UiScale;

/// Reference logical viewport width (720p 16:9) used for responsive 10-foot zoom scaling.
pub const BASE_VIEWPORT_WIDTH: f32 = 1280.0;

/// Reference logical viewport height (720p) used to compute automatic 10-foot zoom scaling.
pub const BASE_VIEWPORT_HEIGHT: f32 = 720.0;

/// Standard UI transition duration when Performance Mode is disabled.
pub const ANIMATION_DURATION_SECS: f32 = 0.14;

/// Brief press/confirm visual feedback pulse duration (seconds).
pub const CONFIRM_PULSE_DURATION_SECS: f32 = 0.11;

// ---------------------------------------------------------------------------
// Surface elevation tiers
// ---------------------------------------------------------------------------

/// Tier 0: Primary canvas background behind the library and fullscreen settings.
pub const BG_BASE: Color32 = Color32::from_rgb(13, 19, 26);

/// Tier 1: Top status bar and bottom controller hint bar surface.
pub const BG_BAR: Color32 = Color32::from_rgb(19, 28, 37);

/// Tier 2: Sidebar, modals, settings rail, and OSK overlay surface.
pub const BG_OVERLAY: Color32 = Color32::from_rgb(18, 26, 36);

/// Tier 3: Unfocused library tile, settings row, and list item surface.
pub const BG_CARD: Color32 = Color32::from_rgb(24, 35, 48);

/// Tier 4: Slightly raised inset/chip surface inside cards and nested drawers.
pub const BG_CARD_ELEVATED: Color32 = Color32::from_rgb(30, 44, 60);

/// Tier 5: Focused library tile and list item surface with strong 10-foot contrast.
pub const BG_CARD_FOCUSED: Color32 = Color32::from_rgb(40, 60, 84);

/// Semi-transparent backdrop dimming content behind modals and overlays.
pub const BG_SCRIM: Color32 = Color32::from_rgba_premultiplied(5, 8, 13, 185);

/// High-contrast floating toast surface.
pub const BG_TOAST: Color32 = Color32::from_rgb(22, 35, 50);

/// Subtle dark crimson surface for unfocused destructive actions.
pub const BG_DANGER_SUBTLE: Color32 = Color32::from_rgb(50, 24, 30);

/// Focused crimson surface for destructive actions and armed confirmations.
pub const BG_DANGER_FOCUSED: Color32 = Color32::from_rgb(86, 31, 40);

/// Subtle dark emerald surface for confirm/done keys.
pub const BG_SUCCESS_SUBTLE: Color32 = Color32::from_rgb(22, 56, 42);

// ---------------------------------------------------------------------------
// Borders
// ---------------------------------------------------------------------------

/// Subtle structural divider and unfocused card border.
pub const BORDER_SUBTLE: Color32 = Color32::from_rgb(44, 61, 80);

/// Muted border for unfocused destructive controls.
pub const BORDER_DANGER: Color32 = Color32::from_rgb(112, 50, 58);

/// Subtle crosshair guide stroke inside analog stick preview.
pub const BORDER_GUIDE: Color32 = Color32::from_rgb(36, 49, 64);

// ---------------------------------------------------------------------------
// Semantic accents
// ---------------------------------------------------------------------------

/// Steam-inspired crisp cyan-blue focus highlight.
pub const ACCENT_FOCUS: Color32 = Color32::from_rgb(102, 192, 244);

/// Positive/online/connected indicator color.
pub const ACCENT_SUCCESS: Color32 = Color32::from_rgb(74, 222, 128);

/// Warning / armed-confirm / performance-mode accent color.
pub const ACCENT_WARNING: Color32 = Color32::from_rgb(251, 191, 36);

/// Destructive / danger action accent color.
pub const ACCENT_DANGER: Color32 = Color32::from_rgb(248, 113, 113);

/// Muted/offline indicator color.
pub const ACCENT_MUTED: Color32 = Color32::from_rgb(142, 158, 179);

// ---------------------------------------------------------------------------
// Text contrast tiers
// ---------------------------------------------------------------------------

/// High-contrast primary foreground text (AAA contrast on dark surfaces).
pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(243, 246, 250);

/// Secondary metadata, subtitles, and helper descriptions (AA+ 10-foot contrast).
pub const TEXT_SECONDARY: Color32 = Color32::from_rgb(156, 171, 191);

/// Dark foreground text used on bright focused pills, buttons, and keys.
pub const TEXT_ON_ACCENT: Color32 = Color32::from_rgb(11, 17, 25);

// ---------------------------------------------------------------------------
// Controller face-button colors (shared by glyphs and Controller Tester)
// ---------------------------------------------------------------------------

/// `PlayStation` Cross (South) accent.
pub const PS_CROSS: Color32 = Color32::from_rgb(124, 178, 232);
/// `PlayStation` Circle (East) accent.
pub const PS_CIRCLE: Color32 = Color32::from_rgb(242, 116, 116);
/// `PlayStation` Square (West) accent.
pub const PS_SQUARE: Color32 = Color32::from_rgb(230, 146, 200);
/// `PlayStation` Triangle (North) accent.
pub const PS_TRIANGLE: Color32 = Color32::from_rgb(95, 212, 166);

/// Xbox A (South) accent.
pub const XBOX_A: Color32 = Color32::from_rgb(74, 222, 128);
/// Xbox B (East) accent.
pub const XBOX_B: Color32 = Color32::from_rgb(248, 113, 113);
/// Xbox X (West) accent.
pub const XBOX_X: Color32 = Color32::from_rgb(96, 165, 250);
/// Xbox Y (North) accent.
pub const XBOX_Y: Color32 = Color32::from_rgb(251, 191, 36);

// ---------------------------------------------------------------------------
// Corner radii
// ---------------------------------------------------------------------------

/// Compact badge/bar radius (`4px`).
pub const RADIUS_XS: u8 = 4;
/// Small pill/keycap radius (`5px`).
pub const RADIUS_SM: u8 = 5;
/// Compact button / sub-row radius (`6px`).
pub const RADIUS_MD: u8 = 6;
/// Standard settings row / card radius (`8px`).
pub const RADIUS_CARD: u8 = 8;
/// Library tile radius (`10px`).
pub const RADIUS_TILE: u8 = 10;
/// Modal dialog radius (`12px`).
pub const RADIUS_MODAL: u8 = 12;
/// Hero card / tester panel radius (`14px`).
pub const RADIUS_HERO: u8 = 14;

// ---------------------------------------------------------------------------
// Stroke widths
// ---------------------------------------------------------------------------

/// Standard subtle 1px border.
pub const STROKE_THIN: f32 = 1.0;
/// Medium emphasis border (badges, active pills, panels).
pub const STROKE_MEDIUM: f32 = 1.5;
/// Focused element crisp border.
pub const STROKE_FOCUS: f32 = 2.0;
/// Strong focus ring / armed confirmation border.
pub const STROKE_FOCUS_STRONG: f32 = 2.5;

// ---------------------------------------------------------------------------
// Typography scale (logical px at 720p base)
// ---------------------------------------------------------------------------

/// Compact badge / micro label text (`11.5px`).
pub const FONT_MICRO: f32 = 11.5;
/// Caption / small secondary metadata (`12.5px`).
pub const FONT_CAPTION: f32 = 12.5;
/// Row subtitle / footer prompt label (`13.5px`).
pub const FONT_SMALL: f32 = 13.5;
/// Sub-item title / body label (`14.5px`).
pub const FONT_SUB_TITLE: f32 = 14.5;
/// Standard button / toast / body text (`15.0px`).
pub const FONT_BODY: f32 = 15.0;
/// Primary settings row title (`16.5px`).
pub const FONT_ROW_TITLE: f32 = 16.5;
/// Sub-heading / clock / CTA button (`18.0px`).
pub const FONT_SUBHEADING: f32 = 18.0;
/// Tile title / modal section title (`20.0px`).
pub const FONT_TILE_TITLE: f32 = 20.0;
/// Modal / settings header title (`22.0px`).
pub const FONT_HEADING: f32 = 22.0;
/// Library primary page display heading (`28.0px`).
pub const FONT_DISPLAY: f32 = 28.0;

// ---------------------------------------------------------------------------
// TV-safe outer margins, spacing & layout dimensions
// ---------------------------------------------------------------------------

/// TV-safe horizontal outer padding for primary content views.
pub const SAFE_MARGIN_X: i8 = 24;
/// TV-safe vertical outer padding for primary content views.
pub const SAFE_MARGIN_Y: i8 = 18;
/// Horizontal padding for top status bar and bottom hint bar.
pub const BAR_MARGIN_X: i8 = 20;
/// Vertical padding for top status bar.
pub const TOP_BAR_MARGIN_Y: i8 = 10;
/// Vertical padding for bottom hint bar.
pub const BOTTOM_BAR_MARGIN_Y: i8 = 8;

/// Standard vertical spacing between top-level settings rows.
pub const ROW_GAP: f32 = 8.0;
/// Compact vertical spacing between nested sub-item rows.
pub const SUB_ROW_GAP: f32 = 5.0;
/// Vertical spacing between grouped sections or cards.
pub const SECTION_GAP: f32 = 10.0;
/// Spacing between tiles in the main library grid.
pub const GRID_SPACING: f32 = 18.0;
/// Comfortable lead-in margin above/below focused elements during auto-scroll.
pub const SCROLL_LEAD_IN: f32 = 44.0;

/// Fullscreen Settings top header height.
pub const SETTINGS_HEADER_HEIGHT: f32 = 56.0;
/// Fullscreen Settings bottom hint bar height.
pub const SETTINGS_FOOTER_HEIGHT: f32 = 44.0;
/// Standard modal primary/cancel button height.
pub const MODAL_BUTTON_HEIGHT: f32 = 46.0;
/// Standard modal inner padding.
pub const MODAL_MARGIN: Margin = Margin::symmetric(28, 24);
/// Maximum content width for modal dialogs.
pub const MODAL_MAX_WIDTH: f32 = 540.0;
/// Minimum content width for modal dialogs when viewport allows.
pub const MODAL_MIN_WIDTH: f32 = 340.0;

/// Smooth cubic-out easing (`0.0..=1.0` -> `0.0..=1.0`) for 10-foot focus and toast motion.
#[must_use]
pub fn ease_out_cubic(t: f32) -> f32 {
    let clamped = t.clamp(0.0, 1.0);
    let inv = 1.0 - clamped;
    1.0 - inv * inv * inv
}

/// Computes a clamped responsive modal width that respects TV-safe outer margins on any viewport.
#[must_use]
pub fn responsive_modal_width(viewport_width: f32, max_width: f32) -> f32 {
    let safe_avail = (viewport_width - f32::from(SAFE_MARGIN_X) * 2.0).max(260.0);
    safe_avail
        .min(max_width)
        .max(MODAL_MIN_WIDTH.min(safe_avail))
}

/// Computes a crisp focus ring color blended slightly brighter during a confirm press pulse.
#[must_use]
pub fn focus_ring_color(confirm_pulse: f32) -> Color32 {
    let t = confirm_pulse.clamp(0.0, 1.0);
    if t <= 0.01 {
        return ACCENT_FOCUS;
    }
    lerp_color(ACCENT_FOCUS, TEXT_PRIMARY, t * 0.55)
}

/// Linearly interpolates two opaque `Color32` values in sRGB space.
#[must_use]
pub fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let clamped = t.clamp(0.0, 1.0);
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "interpolated channel values remain in 0.0..=255.0"
    )]
    let mix = |c0: u8, c1: u8| -> u8 {
        (f32::from(c0) + (f32::from(c1) - f32::from(c0)) * clamped).round() as u8
    };
    Color32::from_rgba_unmultiplied(
        mix(a.r(), b.r()),
        mix(a.g(), b.g()),
        mix(a.b(), b.b()),
        mix(a.a(), b.a()),
    )
}

/// Returns `color` with its alpha channel scaled by `alpha` (`0.0..=1.0`).
#[must_use]
pub fn with_alpha(color: Color32, alpha: f32) -> Color32 {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "scaled alpha remains in 0.0..=255.0"
    )]
    let a = (f32::from(color.a()) * alpha.clamp(0.0, 1.0)).round() as u8;
    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), a)
}

/// Ensures `PlayStation` geometric symbols (`×`, `○`, `□`, `△`) render cleanly by adding the
/// bundled `Hack` font as a fallback in `FontFamily::Proportional`.
pub fn configure_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    if let Some(proportional) = fonts.families.get_mut(&egui::FontFamily::Proportional)
        && !proportional.iter().any(|name| name == "Hack")
    {
        proportional.push("Hack".to_owned());
    }
    ctx.set_fonts(fonts);
}

/// Applies the minimalist dark console theme to `ctx`.
///
/// When `performance_mode` is `true`, `animation_time` is forced to `0.0` so `egui`
/// performs zero transition frames.
pub fn apply_theme(ctx: &egui::Context, performance_mode: bool) {
    ctx.set_theme(egui::Theme::Dark);
    let mut style = (*ctx.style_of(egui::Theme::Dark)).clone();
    style.animation_time = if performance_mode {
        0.0
    } else {
        ANIMATION_DURATION_SECS
    };

    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BG_BASE;
    visuals.window_fill = BG_OVERLAY;
    visuals.extreme_bg_color = BG_BAR;
    visuals.faint_bg_color = BG_CARD;
    visuals.window_shadow = Shadow::NONE;
    visuals.popup_shadow = Shadow::NONE;
    visuals.window_corner_radius = CornerRadius::same(RADIUS_CARD);
    visuals.widgets.noninteractive.bg_fill = BG_CARD;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(STROKE_THIN, TEXT_PRIMARY);
    visuals.widgets.inactive.bg_fill = BG_CARD;
    visuals.widgets.inactive.fg_stroke = Stroke::new(STROKE_THIN, TEXT_PRIMARY);
    visuals.widgets.hovered.bg_fill = BG_CARD_FOCUSED;
    visuals.widgets.hovered.fg_stroke = Stroke::new(STROKE_MEDIUM, TEXT_PRIMARY);
    visuals.widgets.active.bg_fill = ACCENT_FOCUS;
    visuals.widgets.active.fg_stroke = Stroke::new(STROKE_MEDIUM, TEXT_ON_ACCENT);
    visuals.selection.bg_fill = ACCENT_FOCUS;
    visuals.selection.stroke = Stroke::new(STROKE_MEDIUM, TEXT_ON_ACCENT);

    style.visuals = visuals;
    ctx.set_style_of(egui::Theme::Dark, style);
}

/// Computes the target `egui` zoom factor from the unzoomed viewport dimensions and user
/// [`UiScale`] preference.
///
/// Taking `min(width / 1280, height / 720)` keeps 16:9 (`720p`/`1080p`/`1440p`/`4K`) at a crisp
/// 1280×720 logical canvas, gives 16:10 (`1280x800`) extra vertical breathing room without
/// cramping horizontal chrome, and expands ultrawide displays cleanly.
#[must_use]
pub fn compute_target_zoom(unzoomed_width: f32, unzoomed_height: f32, ui_scale: UiScale) -> f32 {
    if !unzoomed_width.is_finite()
        || !unzoomed_height.is_finite()
        || unzoomed_width < 200.0
        || unzoomed_height < 120.0
    {
        return 1.0;
    }

    let width_ratio = unzoomed_width / BASE_VIEWPORT_WIDTH;
    let height_ratio = unzoomed_height / BASE_VIEWPORT_HEIGHT;
    let base_zoom = width_ratio.min(height_ratio).clamp(0.75, 3.0);
    (base_zoom * ui_scale.multiplier()).clamp(0.65, 3.5)
}

/// Synchronizes `egui`'s global zoom factor from the unzoomed viewport size and user [`UiScale`]
/// preference so `720p`, `800p`, `1080p`, `1440p`, and `4K` displays maintain consistent 10-foot
/// readability.
///
/// Only updates `ctx.set_zoom_factor` when the target differs by more than `0.01`, preventing
/// layout oscillation and redundant idle repaints.
pub fn sync_zoom_factor(ctx: &egui::Context, ui_scale: UiScale) {
    let current_zoom = ctx.zoom_factor();
    let rect = ctx.content_rect();
    let unzoomed_width = rect.width() * current_zoom;
    let unzoomed_height = rect.height() * current_zoom;
    if !unzoomed_width.is_finite()
        || !unzoomed_height.is_finite()
        || unzoomed_width < 200.0
        || unzoomed_height < 120.0
    {
        return;
    }

    let target_zoom = compute_target_zoom(unzoomed_width, unzoomed_height, ui_scale);
    if (target_zoom - current_zoom).abs() > 0.01 {
        ctx.set_zoom_factor(target_zoom);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_target_zoom_scales_all_supported_resolutions_cleanly() {
        let cases = [
            (1280.0, 720.0, UiScale::Scale100, 1.0),
            (1280.0, 800.0, UiScale::Scale100, 1.0),
            (1920.0, 1080.0, UiScale::Scale100, 1.5),
            (2560.0, 1440.0, UiScale::Scale100, 2.0),
            (3840.0, 2160.0, UiScale::Scale100, 3.0),
            (1920.0, 1080.0, UiScale::Scale115, 1.725),
            (3840.0, 2160.0, UiScale::Scale125, 3.5),
        ];

        for (w, h, scale, expected) in cases {
            let actual = compute_target_zoom(w, h, scale);
            assert!(
                (actual - expected).abs() < 0.005,
                "for {w}x{h} @ {scale:?}, expected {expected}, got {actual}"
            );
            let logical_w = w / actual;
            let logical_h = h / actual;
            assert!(
                logical_w >= 900.0 && logical_h >= 500.0,
                "logical viewport {logical_w}x{logical_h} at {w}x{h} @ {scale:?} is too cramped"
            );
        }
    }

    #[test]
    fn ease_out_cubic_hits_endpoints_and_accelerates_early() {
        assert!((ease_out_cubic(0.0) - 0.0).abs() < f32::EPSILON);
        assert!((ease_out_cubic(1.0) - 1.0).abs() < f32::EPSILON);
        assert!(ease_out_cubic(0.5) > 0.8);
    }

    #[test]
    fn responsive_modal_width_never_exceeds_viewport_safe_area() {
        assert!(responsive_modal_width(1280.0, MODAL_MAX_WIDTH) <= MODAL_MAX_WIDTH);
        assert!(responsive_modal_width(480.0, MODAL_MAX_WIDTH) <= 480.0 - 48.0);
    }
}
