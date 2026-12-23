//! Design scale: color conversion, type ramp, radii, spacing, and the
//! projection of Keel tokens onto `gpui-base`'s theme. Views use these
//! instead of literal sizes and colors.

use gpui::{App, FontWeight, Hsla, Pixels, Styled, px, rgba};
use gpui_base::Theme;
use keel_theme::Tokens;

/// `0xRRGGBBAA` token to a paint color.
pub fn c(rgba_value: u32) -> Hsla {
    rgba(rgba_value).into()
}

/// Paint an outgoing chat bubble using pure tonal fill with no border stroke.
pub fn user_message_bubble<S: Styled>(d: S, t: Tokens, dark_fill: u32) -> S {
    let fill = if t == Tokens::dark() {
        t.floating
    } else if t == Tokens::light() {
        t.surface
    } else {
        dark_fill
    };
    d.bg(c(fill))
}

/// Solid body-prose ink that avoids alpha-blending shifts across surfaces and
/// softens pure-white halation in dark mode (APCA Lc -90 on #111113).
pub fn body_ink(t: Tokens) -> Hsla {
    if t == Tokens::dark() {
        c(0xE3E3E9FF)
    } else if t == Tokens::light() {
        c(0x262421FF)
    } else {
        c(t.text)
    }
}

/// Solid inline-code ink with a distinct cool-slate tint so literal tokens
/// stand apart from body prose even without a background slab (11.0:1 dark).
pub fn inline_code_ink(t: Tokens) -> Hsla {
    if t == Tokens::dark() {
        c(0xBFC6D6FF)
    } else if t == Tokens::light() {
        c(0x3A4150FF)
    } else {
        c(t.text)
    }
}

/// An accessible foreground for a customizable, opaque accent swatch.
pub fn on_custom_accent(accent: u32) -> Hsla {
    const LIGHT: u32 = 0xFFFFFFFF;
    const DARK: u32 = 0x000000FF;
    if keel_theme::contrast(LIGHT, accent) >= keel_theme::contrast(DARK, accent) {
        c(LIGHT)
    } else {
        c(DARK)
    }
}

/// Theme-aware foreground at a fractional strength.
pub fn ink(t: Tokens, opacity: f32) -> Hsla {
    c(t.text).opacity(opacity)
}

/// Override the alpha byte when preserving an existing exact tint.
pub fn with_alpha(token: u32, alpha: u8) -> u32 {
    (token & 0xFFFF_FF00) | u32::from(alpha)
}

/// Geist: bundled modern sans-serif UI typeface (see `load_fonts`).
pub const SANS: &str = "Geist";
/// Geist Mono: reserved for literal code, terminal output, and technical inputs.
pub const MONO: &str = "Geist Mono";

/// Register Keel's bundled typefaces (Geist + Geist Mono + hero headline) with GPUI.
pub fn load_fonts(cx: &gpui::App) {
    let faces: Vec<std::borrow::Cow<'static, [u8]>> = vec![
        // Empty-state hero headline (Cormorant Garamond SemiBold Italic).
        std::borrow::Cow::Borrowed(include_bytes!("../assets/fonts/hero-title.ttf")),
        // UI chrome & transcript prose (Geist).
        std::borrow::Cow::Borrowed(include_bytes!("../assets/fonts/Geist-Regular.ttf")),
        std::borrow::Cow::Borrowed(include_bytes!("../assets/fonts/Geist-Medium.ttf")),
        std::borrow::Cow::Borrowed(include_bytes!("../assets/fonts/Geist-SemiBold.ttf")),
        std::borrow::Cow::Borrowed(include_bytes!("../assets/fonts/Geist-Bold.ttf")),
        // Literal code, command output and diffs (Geist Mono).
        std::borrow::Cow::Borrowed(include_bytes!("../assets/fonts/GeistMono-Regular.ttf")),
        std::borrow::Cow::Borrowed(include_bytes!("../assets/fonts/GeistMono-Medium.ttf")),
        std::borrow::Cow::Borrowed(include_bytes!("../assets/fonts/GeistMono-SemiBold.ttf")),
        std::borrow::Cow::Borrowed(include_bytes!("../assets/fonts/GeistMono-Bold.ttf")),
    ];
    if let Err(err) = cx.text_system().add_fonts(faces) {
        eprintln!("keel: failed to register bundled fonts: {err}");
    }
}

/// Radii: badges `SM`, buttons and inputs `MD`, cards `LG`, modals `XL`.
/// These are the unscaled base metrics. View chrome uses the corresponding
/// zoom-aware helpers; native clipping geometry can use the base metrics.
pub const RADIUS_SM: Pixels = px(4.);
pub const RADIUS_MD: Pixels = px(6.);
pub const RADIUS_LG: Pixels = px(10.);
pub const RADIUS_XL: Pixels = px(14.);

/// Spacing scale in logical pixels. Paint with [`zpx`].
pub const SP: [f32; 9] = [2., 4., 6., 8., 12., 16., 20., 24., 32.];

/// Common gaps and padding for application chrome, not document geometry.
#[repr(usize)]
#[derive(Clone, Copy, Debug)]
pub enum Space {
    Xxs, Xs, Sm, Md, Lg, Xl, Xxl, Xxxl, Wide,
}

impl Space {
    pub fn px(self) -> Pixels {
        zpx(SP[self as usize])
    }
}

/// Fixed control and settings-chrome heights, logical pixels. Paint with [`zpx`].
pub const CONTROL_H: f32 = 26.;

/// Pressed opacity for ordinary interactive chrome.
pub const PRESS_OPACITY: f32 = 0.8;
pub const INPUT_H: f32 = 28.;
pub const NAV_ITEM_H: f32 = 30.;
pub const ROW_MIN_H: f32 = 44.;
pub const HEADER_H: f32 = 46.;

/// Zoom-aware radii for application chrome.
pub fn r_sm() -> Pixels {
    zpx(f32::from(RADIUS_SM))
}
pub fn r_md() -> Pixels {
    zpx(f32::from(RADIUS_MD))
}
pub fn r_lg() -> Pixels {
    zpx(f32::from(RADIUS_LG))
}
pub fn r_xl() -> Pixels {
    zpx(f32::from(RADIUS_XL))
}

/// Native window chrome uses the same base metric as page chrome, but stays
/// unscaled to align with macOS window controls and reserved titlebar insets.
pub const HEADER_HEIGHT: Pixels = px(HEADER_H);
/// Space the macOS traffic lights take at the left of the title bar.
pub const TRAFFIC_LIGHTS_WIDTH: Pixels = px(78.);
pub const TRANSCRIPT_MAX_WIDTH: Pixels = px(760.);
/// Comfortable reading measure for prose inside the wider code/diagram column.
pub const PROSE_READ_MAX: f32 = 640.;
/// Horizontal padding on each side of the reading column (`px_4`).
pub const COLUMN_PAD: f32 = 16.;

/// UI zoom (⌘+ / ⌘- / ⌘0): a factor every fixed size goes through via
/// [`zpx`]. Process-wide, set from the view and `ui-settings.json`.
static ZOOM_BITS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0x3F80_0000); // 1.0

/// Zoom levels ⌘+ / ⌘- step through.
pub const ZOOM_STEPS: [f32; 10] = [0.67, 0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0];

/// GPUI defaults a window to 16 px per rem. Scale this unit once at the
/// window boundary: rem shorthand scales there; explicit zpx values already
/// carry zoom and native/measured/authored px values remain absolute.
pub const BASE_REM_SIZE: f32 = 16.;

pub fn ui_rem_size() -> Pixels {
    zpx(BASE_REM_SIZE)
}

pub fn zoom() -> f32 {
    f32::from_bits(ZOOM_BITS.load(std::sync::atomic::Ordering::Relaxed))
}

pub fn set_zoom(factor: f32) {
    let factor = factor.clamp(ZOOM_STEPS[0], ZOOM_STEPS[ZOOM_STEPS.len() - 1]);
    ZOOM_BITS.store(factor.to_bits(), std::sync::atomic::Ordering::Relaxed);
}

/// The zoom step after (`up`) or before `current`, staying at the ends.
pub fn zoom_step(current: f32, up: bool) -> f32 {
    let next = if up {
        ZOOM_STEPS
            .iter()
            .copied()
            .find(|step| *step > current + 0.001)
    } else {
        ZOOM_STEPS
            .iter()
            .rev()
            .copied()
            .find(|step| *step < current - 0.001)
    };
    next.unwrap_or(current)
}

/// `n` logical pixels at the current zoom. Use for fixed sizes in the UI;
/// measured positions and sizes stay in plain `px`.
pub fn zpx(n: f32) -> Pixels {
    px(n * zoom())
}

/// Both sides of [`COLUMN_PAD`], in logical pixels at the current zoom.
pub fn column_gutter() -> Pixels {
    zpx(COLUMN_PAD * 2.)
}

/// The docked composer's max width, and the transcript prose measure, in
/// logical pixels: the reading column less `px_4` on each side.
pub fn column_content_max() -> Pixels {
    TRANSCRIPT_MAX_WIDTH - column_gutter()
}

/// One step of the type ramp: size, line height, weight.
#[derive(Clone, Copy)]
pub struct TypeStep {
    pub size: f32,
    pub line: f32,
    pub weight: FontWeight,
}

/// Desktop-dense ramp. Body is 13 px like native macOS lists.
pub const CAPTION: TypeStep = TypeStep {
    size: 11.,
    line: 14.,
    weight: FontWeight::NORMAL,
};
pub const SMALL: TypeStep = TypeStep {
    size: 12.,
    line: 16.,
    weight: FontWeight::NORMAL,
};
pub const BODY: TypeStep = TypeStep {
    size: 13.,
    line: 18.,
    weight: FontWeight::NORMAL,
};
pub const READING: TypeStep = TypeStep {
    size: 14.,
    line: 22.,
    weight: FontWeight::NORMAL,
};
pub const TITLE: TypeStep = TypeStep {
    size: 15.,
    line: 20.,
    weight: FontWeight::SEMIBOLD,
};
pub const CODE: TypeStep = TypeStep {
    size: 12.5,
    line: 18.,
    weight: FontWeight::NORMAL,
};

/// Elevation levels use the theme shadow color in either appearance.
fn elevation(t: Tokens, y: f32, blur: f32, spread: f32) -> Vec<gpui::BoxShadow> {
    vec![gpui::BoxShadow {
        color: c(t.shadow),
        offset: gpui::point(px(0.), zpx(y)),
        blur_radius: zpx(blur),
        spread_radius: zpx(spread),
        inset: false,
    }]
}

pub fn elevation_control(t: Tokens) -> Vec<gpui::BoxShadow> {
    elevation(t, 1., 2., 0.)
}

pub fn elevation_raised(t: Tokens) -> Vec<gpui::BoxShadow> {
    elevation(t, 4., 8., -2.)
}

pub fn elevation_floating(t: Tokens) -> Vec<gpui::BoxShadow> {
    elevation(t, 8., 24., -4.)
}

pub fn elevation_modal(t: Tokens) -> Vec<gpui::BoxShadow> {
    elevation(t, 16., 40., -6.)
}

/// Type and surface shorthands on any styled element.
pub trait KeelStyled: Styled + Sized {
    fn type_step(self, step: TypeStep) -> Self {
        self.text_size(zpx(step.size))
            .line_height(zpx(step.line))
            .font_weight(step.weight)
    }
    /// Align changing counts without making their surrounding UI text monospace.
    fn tabular_figures(self) -> Self {
        static FEATURES: std::sync::LazyLock<gpui::FontFeatures> =
            std::sync::LazyLock::new(|| {
                gpui::FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)]))
            });
        self.font_features(FEATURES.clone())
    }
    fn t_caption(self) -> Self {
        self.type_step(CAPTION)
    }
    fn t_small(self) -> Self {
        self.type_step(SMALL)
    }
    fn t_body(self) -> Self {
        self.type_step(BODY)
    }
    fn t_reading(self) -> Self {
        self.type_step(READING)
    }
    fn t_title(self) -> Self {
        self.type_step(TITLE)
    }
    fn t_code(self) -> Self {
        self.type_step(CODE).font_family(MONO)
    }
    /// Popover / menu surface: floating fill, hairline, large radius, shadow.
    fn floating_surface(self, t: Tokens) -> Self {
        self.bg(c(t.floating))
            .border_1()
            .border_color(c(t.border))
            .rounded(r_lg())
            .shadow(elevation_floating(t))
    }
}

impl<E: Styled> KeelStyled for E {}

/// Make `gpui-base` components (inputs, popovers, scrollbars) paint with Keel's
/// tokens. Its defaults are fully transparent, so this runs before first paint
/// and again whenever the appearance changes.
pub fn apply_base_theme(t: Tokens, cx: &mut App) {
    let theme = Theme::global_mut(cx);
    let colors = &mut theme.tokens.colors;
    colors.background = c(t.window);
    colors.foreground = c(t.text);
    colors.surface = c(t.floating);
    colors.surface_foreground = c(t.text);
    colors.primary = c(t.accent);
    colors.primary_foreground = c(t.text_on_accent);
    colors.secondary = c(t.surface);
    colors.secondary_foreground = c(t.text);
    colors.muted = c(t.surface);
    colors.muted_foreground = c(t.text_muted);
    colors.accent = c(t.hover);
    colors.accent_foreground = c(t.text);
    colors.destructive = c(t.danger);
    colors.destructive_foreground = c(t.text_on_accent);
    colors.border = c(t.border);
    colors.input = c(t.input);
    colors.ring = c(t.focus);
    theme.tokens.typography.sans = SANS.into();
    theme.tokens.typography.mono = MONO.into();
    let mut shadow = gpui_base::theme_tokens::ShadowTokens::elevations(c(t.shadow));
    shadow.sm = elevation_control(t);
    shadow.md = elevation_raised(t);
    shadow.lg = elevation_floating(t);
    theme.tokens.shadow = shadow;
    theme.resizable.handle = Some(c(t.border));
    theme.resizable.active_handle = Some(c(t.accent));
}

#[cfg(test)]
mod zoom_tests {
    use super::*;

    #[test]
    fn legacy_spacing_rem_keeps_the_same_logical_scale() {
        for factor in [0.75, 1.0, 1.25, 2.0] {
            let window_rem = px(BASE_REM_SIZE * factor);
            assert_eq!(gpui::rems(0.5).to_pixels(window_rem), px(8. * factor));
        }
    }

    #[test]
    fn custom_accent_uses_higher_contrast_ink() {
        assert_eq!(on_custom_accent(0xD4D4D8FF), c(0x000000FF));
        assert_eq!(on_custom_accent(0x18181BFF), c(0xFFFFFFFF));
    }

    #[test]
    fn zoom_steps_and_clamps() {
        assert_eq!(zoom_step(1.0, true), 1.1);
        assert_eq!(zoom_step(1.0, false), 0.9);
        assert_eq!(zoom_step(2.0, true), 2.0);
        assert_eq!(zoom_step(0.67, false), 0.67);
        // Off-step values snap to the next step in that direction.
        assert_eq!(zoom_step(1.05, true), 1.1);
    }
}
