//! Shared Keel control primitives: buttons, cards, toggles, and segmented controls.
//!
//! Motion that is specific to Settings lives here. Shared helpers in
//! `crate::motion` (`appear`, `dismiss`, `scrim`) stay as they are.

use gpui::{
    AnimationExt, AnyElement, ClickEvent, Context, ElementId, IntoElement, SharedString,
    SpringAnimation, div, prelude::*,
};
use keel_theme::Tokens;

use super::KeelWindow;
use crate::hover_fade::HoverFadeExt;
use crate::icons::{Icon, IconSize};
use crate::motion::{KNOB_SPRING, PILL_SPRING};
use crate::style::{CONTROL_H, INPUT_H, KeelStyled, ROW_MIN_H, c, r_lg, r_md, r_sm, zpx};

/// The four button treatments Settings uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ButtonKind {
    /// Accent fill, text on accent.
    Primary,
    /// Hairline outline, no fill.
    Secondary,
    /// No chrome until hover.
    Ghost,
    /// Danger text and a danger outline. For a destructive confirm.
    Danger,
}

/// One settings button: [`CONTROL_H`] tall, medium small type, 10px of
/// horizontal padding, press opacity 0.8. `enabled` drops the fill and the
/// pointer instead of washing the control with opacity.
pub(crate) fn button(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    kind: ButtonKind,
    enabled: bool,
    t: Tokens,
) -> gpui::Stateful<gpui::Div> {
    let label = label.into();
    div()
        .id(ElementId::Name(id.into()))
        .role(gpui::Role::Button)
        .aria_label(label.clone())
        .when(!enabled, |d| d.aria_description("Unavailable"))
        .h(zpx(CONTROL_H))
        .px(zpx(10.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(r_md())
        .border_1()
        .t_small()
        .font_weight(gpui::FontWeight::MEDIUM)
        .map(|d| {
            if !enabled {
                // A disabled ghost stays chromeless; the rest keep their outline.
                let edge = if kind == ButtonKind::Ghost {
                    gpui::transparent_black()
                } else {
                    c(t.border)
                };
                return d
                    .border_color(edge)
                    .text_color(c(t.text_faint))
                    .cursor_default();
            }
            match kind {
                ButtonKind::Primary => d
                    .bg(c(t.accent))
                    .border_color(c(t.accent))
                    .text_color(c(t.text_on_accent))
                    .cursor_pointer()
                    .active(|s| s.opacity(crate::style::PRESS_OPACITY)),
                ButtonKind::Secondary => d
                    .border_color(c(t.border))
                    .text_color(c(t.text))
                    .cursor_pointer()
                    .hover_fade(c(t.hover), None)
                    .active(|s| s.opacity(crate::style::PRESS_OPACITY)),
                ButtonKind::Ghost => d
                    .border_color(gpui::transparent_black())
                    .text_color(c(t.text))
                    .cursor_pointer()
                    .hover_fade(c(t.hover), None)
                    .active(|s| s.opacity(crate::style::PRESS_OPACITY)),
                ButtonKind::Danger => d
                    .border_color(c(t.danger))
                    .text_color(c(t.danger))
                    .cursor_pointer()
                    .hover_fade(c(t.hover), None)
                    .active(|s| s.opacity(crate::style::PRESS_OPACITY)),
            }
        })
        .when(enabled, |d| {
            d.focusable()
                .tab_stop(true)
                .focus_visible(|style| style.border_color(c(t.focus)))
        })
        .child(label)
}

/// A standard ghost icon button on a 26 pt control.
pub(crate) fn icon_button(
    id: impl Into<SharedString>,
    icon: Icon,
    t: Tokens,
) -> gpui::Stateful<gpui::Div> {
    icon_button_at_size(id, icon, IconSize::Sm, t)
}

/// A persistent panel toggle uses the same outline/filled language as navigation.
pub(crate) fn toggle_icon_button(
    id: &'static str,
    icon: Icon,
    active: bool,
    t: Tokens,
) -> gpui::Stateful<gpui::Div> {
    icon_button_surface(id.into(), t)
        .role(gpui::Role::Button)
        .aria_expanded(active)
        .hover_probe(id)
        .child(crate::hover_fade::hover_nav_icon(
            "toggle-icon",
            id,
            icon,
            IconSize::Sm.px(),
            c(t.text_muted),
            c(t.text),
            active,
        ))
}

/// A dialog's Close glyph is 12 pt without shrinking its hit area.
pub(crate) fn close_icon_button(
    id: impl Into<SharedString>,
    t: Tokens,
) -> gpui::Stateful<gpui::Div> {
    icon_button_at_size(id, Icon::Close, IconSize::Xs, t)
}

fn icon_button_at_size(
    id: impl Into<SharedString>,
    icon: Icon,
    glyph_size: IconSize,
    t: Tokens,
) -> gpui::Stateful<gpui::Div> {
    icon_button_surface(id.into(), t).child(icon.sized(glyph_size))
}

fn icon_button_surface(id: SharedString, t: Tokens) -> gpui::Stateful<gpui::Div> {
    div()
        .id(ElementId::Name(id))
        .size(zpx(CONTROL_H))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(r_md())
        .text_color(c(t.text_muted))
        .cursor_pointer()
        .hover(|s| s.text_color(c(t.text)))
        .hover_fade(c(t.hover), None)
        .active(|s| s.opacity(crate::style::PRESS_OPACITY))
}

/// Sentence-case group label, 8px above its card. `info` is a one-line
/// caption under the label, for context the rows don't already give.
pub(crate) fn card_group_header(
    title: &'static str,
    info: Option<&'static str>,
    right: Option<AnyElement>,
    t: Tokens,
) -> gpui::Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(zpx(12.))
        .pb(zpx(8.))
        .child(
            div()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(zpx(2.))
                .child(
                    div()
                        .t_small()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(c(t.text_muted))
                        .child(title),
                )
                .children(
                    info.map(|text| div().t_caption().text_color(c(t.text_faint)).child(text)),
                ),
        )
        .children(right)
}

/// Bordered card, no fill. Rows inside pick up a hairline between them.
pub(crate) fn settings_card(
    rows: impl IntoIterator<Item = impl IntoElement>,
    t: Tokens,
) -> gpui::Div {
    div()
        .w_full()
        .rounded(r_lg())
        .border_1()
        .border_color(c(t.border))
        .px(zpx(16.))
        .flex()
        .flex_col()
        .children(rows.into_iter().enumerate().map(|(ix, row)| {
            div()
                .w_full()
                .when(ix > 0, |d| d.border_t_1().border_color(c(t.border)))
                .child(row)
        }))
}

/// Legacy alias kept for `updates.rs`.
pub(in crate::view) fn settings_list(rows: Vec<gpui::Div>, t: Tokens) -> gpui::Div {
    settings_card(rows, t)
}

/// Legacy section header kept for `updates.rs`. The subtitle is a caption.
pub(in crate::view) fn section_header(
    title: &'static str,
    subtitle: &'static str,
    right: Option<AnyElement>,
    t: Tokens,
) -> gpui::Div {
    let tip = (!subtitle.is_empty()).then_some(subtitle);
    card_group_header(title, tip, right, t)
}

/// Label on the left, control on the right. `hint` sits under the label in
/// muted small type; leave it out when the label says enough.
pub(crate) fn setting_row(
    t: Tokens,
    label: &'static str,
    hint: Option<&'static str>,
    control: AnyElement,
) -> gpui::Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .min_h(zpx(ROW_MIN_H))
        .py(zpx(10.))
        .gap(zpx(16.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .justify_center()
                .gap(zpx(2.))
                .child(div().t_body().text_color(c(t.text)).child(label))
                .when_some(hint, |d, hint| {
                    d.child(div().t_small().text_color(c(t.text_muted)).child(hint))
                }),
        )
        .child(control)
}

/// [`setting_row`] under its older name; `hint` is the line under the label.
pub(crate) fn setting_row_info(
    t: Tokens,
    label: &'static str,
    hint: Option<&'static str>,
    control: AnyElement,
) -> gpui::Div {
    setting_row(t, label, hint, control)
}

pub(in crate::view) fn focus_ring(t: Tokens) -> Vec<gpui::BoxShadow> {
    vec![gpui::BoxShadow {
        color: c(t.focus),
        offset: gpui::point(zpx(0.), zpx(0.)),
        blur_radius: zpx(0.),
        spread_radius: zpx(1.),
        inset: false,
    }]
}

/// Settings' transparent keyboard targets need a true outline rather than
/// an outer spread shadow, whose fill is visible through the entire target.
pub(in crate::view) fn settings_focus_outline(t: Tokens) -> Vec<gpui::BoxShadow> {
    inset_focus_outline(c(t.accent))
}

fn inset_focus_outline(color: gpui::Hsla) -> Vec<gpui::BoxShadow> {
    vec![gpui::BoxShadow {
        color,
        offset: gpui::point(zpx(0.), zpx(0.)),
        blur_radius: zpx(0.),
        spread_radius: zpx(1.),
        inset: true,
    }]
}

/// The editor owns focus. Paint its shell stroke without another focusable
/// element; an invalid editor keeps its red border outside the focus stroke.
pub(crate) fn input_shell(
    t: Tokens,
    editor_focus: gpui::FocusHandle,
    invalid: bool,
) -> gpui::Div {
    div()
        .relative()
        .flex_1()
        .min_w_0()
        .h(zpx(INPUT_H))
        .px(zpx(8.))
        .flex()
        .items_center()
        .rounded(r_md())
        .border_1()
        .border_color(c(if invalid { t.danger } else { t.border }))
        .t_body()
        .child(
            gpui::canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    if editor_focus.is_focused(window) {
                        let inset = input_focus_inset(invalid);
                        window.paint_quad(gpui::quad(
                            bounds.inset(inset),
                            (r_md() - inset).max(gpui::px(0.)),
                            gpui::transparent_black(),
                            gpui::px(1.),
                            c(t.focus),
                            gpui::BorderStyle::default(),
                        ));
                    }
                },
            )
            .absolute()
            .inset_0(),
        )
}

fn input_focus_inset(invalid: bool) -> gpui::Pixels {
    gpui::px(if invalid { 1. } else { 0. })
}

#[cfg(test)]
mod input_focus_tests {
    #[test]
    fn validation_border_keeps_its_own_pixel_when_editor_is_focused() {
        assert_eq!(super::input_focus_inset(false), gpui::px(0.));
        assert_eq!(super::input_focus_inset(true), gpui::px(1.));
    }
}

/// 1px drop under a raised pill or knob, painted with the shadow role.
fn raised_shadow(t: Tokens) -> Vec<gpui::BoxShadow> {
    vec![gpui::BoxShadow {
        color: c(t.shadow),
        offset: gpui::point(zpx(0.), zpx(1.)),
        blur_radius: zpx(1.),
        spread_radius: zpx(0.),
        inset: false,
    }]
}

/// White would blow out on `window` (contrast above 7): a dark theme.
pub(crate) fn is_dark(t: Tokens) -> bool {
    keel_theme::contrast(0xFFFF_FFFF, t.window) > 7.0
}

/// Toggle knob colors, off then on. Light: white both ways. Dark: a light
/// gray on the dark off track, `text_on_accent` on the light accent track.
fn knob_fills(t: Tokens) -> (gpui::Hsla, gpui::Hsla) {
    if is_dark(t) {
        (c(t.text_muted), c(t.text_on_accent))
    } else {
        let white = gpui::hsla(0., 0., 1., 1.);
        (white, white)
    }
}

/// Soft halo a toggle gains on hover.
fn hover_halo(t: Tokens) -> Vec<gpui::BoxShadow> {
    vec![gpui::BoxShadow {
        color: c(t.hover),
        offset: gpui::point(zpx(0.), zpx(0.)),
        blur_radius: zpx(0.),
        spread_radius: zpx(3.),
        inset: false,
    }]
}

/// An optional accessible name opts a segmented group into ordinary Tab
/// traversal. Other callers keep their existing interaction and layout.
pub(crate) struct SegmentedGroup {
    id: &'static str,
    name: Option<&'static str>,
}

impl SegmentedGroup {
    pub(crate) const fn labeled(id: &'static str, name: &'static str) -> Self {
        Self {
            id,
            name: Some(name),
        }
    }
}

impl From<&'static str> for SegmentedGroup {
    fn from(id: &'static str) -> Self {
        Self { id, name: None }
    }
}

fn toggled_state(selected: bool) -> gpui::Toggled {
    if selected {
        gpui::Toggled::True
    } else {
        gpui::Toggled::False
    }
}

impl KeelWindow {
    /// Segmented control. The track is the input fill at [`CONTROL_H`]; the
    /// selected pill sits 1px inside its border on every side. The pill is a
    /// raised, hairline-bordered surface (window in light, a lifted overlay
    /// in dark), not an accent fill. Its left edge springs per group.
    pub(crate) fn render_segmented_control<T: Copy + PartialEq + 'static, F>(
        &self,
        group: impl Into<SegmentedGroup>,
        options: &[(&'static str, T)],
        current: T,
        item_w: f32,
        t: Tokens,
        cx: &mut Context<Self>,
        on_select: F,
    ) -> gpui::Div
    where
        F: Fn(&mut Self, T, &mut Context<Self>) + Copy + 'static,
    {
        let SegmentedGroup { id: group_id, name } = group.into();
        let current_ix = options
            .iter()
            .position(|(_, val)| *val == current)
            .unwrap_or(0);
        let count = options.len();
        // Absolute children are placed inside the track's 1px border.
        const BORDER: f32 = 1.;
        const PAD: f32 = 1.;
        let pill_h = CONTROL_H - BORDER * 2. - PAD * 2.;
        let total_w = BORDER * 2. + PAD * 2. + item_w * count as f32;
        let left = PAD + current_ix as f32 * item_w;
        let pill_fill = if is_dark(t) {
            c(t.selected)
        } else {
            c(t.window)
        };

        let pill = div()
            .absolute()
            .top(zpx(PAD))
            .w(zpx(item_w))
            .h(zpx(pill_h))
            .rounded(r_sm())
            .bg(pill_fill)
            .border_1()
            .border_color(c(t.border))
            .shadow(raised_shadow(t))
            .with_spring(
                ElementId::Name(format!("settings-seg-{group_id}").into()),
                SpringAnimation::new(PILL_SPRING).to(zpx(left)),
                |el, x| el.left(x),
            );

        let hit_targets = div()
            .absolute()
            .top(zpx(PAD))
            .left(zpx(PAD))
            .h(zpx(pill_h))
            .flex()
            .flex_row()
            .items_center()
            .children(options.iter().enumerate().map(|(ix, (label, val))| {
                let selected = ix == current_ix;
                let val = *val;
                div()
                    .id(ElementId::Name(format!("{group_id}-{label}").into()))
                    .when(name.is_some(), |d| {
                        d.role(gpui::Role::Button)
                            .aria_label(*label)
                            .aria_toggled(toggled_state(selected))
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(move |style| style.shadow(settings_focus_outline(t)))
                    })
                    .w(zpx(item_w))
                    .h(zpx(pill_h))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(r_sm())
                    .cursor_pointer()
                    .t_small()
                    .font_weight(if selected {
                        gpui::FontWeight::MEDIUM
                    } else {
                        gpui::FontWeight::NORMAL
                    })
                    .text_color(c(if selected { t.text } else { t.text_muted }))
                    .hover_fade_when(!selected, c(t.hover), None)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        on_select(this, val, cx);
                        cx.notify();
                    }))
                    .child(*label)
            }));
        let hit_targets = if let Some(name) = name {
            hit_targets
                .id(ElementId::Name(format!("{group_id}-options").into()))
                .role(gpui::Role::Group)
                .aria_label(name)
                .into_any_element()
        } else {
            hit_targets.into_any_element()
        };

        div()
            .relative()
            .flex_none()
            .w(zpx(total_w))
            .h(zpx(CONTROL_H))
            .rounded(r_md())
            .bg(c(t.input))
            .border_1()
            .border_color(c(t.border))
            .child(pill)
            .child(hit_targets)
    }
}

/// A 30×18 switch. The knob springs on a bool; the track color follows the
/// same phase as an interpolated [`gpui::Hsla`].
pub(in crate::view) fn toggle(id: String, on: bool, t: Tokens) -> gpui::Stateful<gpui::Div> {
    let track = toggle_track(id.clone(), on, t, false);
    div()
        .id(ElementId::Name(id.into()))
        .flex_none()
        .rounded_full()
        .cursor_pointer()
        .hover(|s| s.shadow(hover_halo(t)))
        .child(track)
}

fn toggle_track(id: String, on: bool, t: Tokens, hover_track: bool) -> impl IntoElement {
    const TRACK_W: f32 = 30.;
    const TRACK_H: f32 = 18.;
    const BORDER: f32 = 1.;
    const KNOB: f32 = 14.;
    // Knob gap inside the border: 16px inner height - 14px knob = 1px a side.
    const INSET: f32 = 1.;
    let (knob_off, knob_on) = knob_fills(t);
    let off_fill = c(t.input);
    let on_fill = c(t.accent);
    let off_edge = c(t.border);
    let on_edge = c(t.accent);
    let shadow = raised_shadow(t);

    div()
        .w(zpx(TRACK_W))
        .h(zpx(TRACK_H))
        .relative()
        .flex_none()
        .rounded_full()
        .border_1()
        .when(hover_track, |d| d.hover(|s| s.shadow(hover_halo(t))))
        .with_spring(
            ElementId::Name(format!("settings-toggle-{id}").into()),
            SpringAnimation::new(KNOB_SPRING).to(on),
            move |el, phase| {
                let left = phase.interpolate(zpx(INSET), zpx(TRACK_W - BORDER * 2. - KNOB - INSET));
                el.bg(phase.interpolate_clamped(off_fill, on_fill))
                    .border_color(phase.interpolate_clamped(off_edge, on_edge))
                    .child(
                        div()
                            .absolute()
                            .top(zpx(INSET))
                            .left(left)
                            .size(zpx(KNOB))
                            .rounded_full()
                            .bg(phase.interpolate_clamped(knob_off, knob_on))
                            .shadow(shadow.clone()),
                    )
            },
        )
}

/// One click target sits above the track: GPUI paints an inset shadow before
/// children, so an opaque child track would otherwise cover the focus ring.
pub(in crate::view) fn labeled_toggle(
    id: String,
    label: &'static str,
    on: bool,
    t: Tokens,
    on_click: impl Fn(&ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> gpui::Div {
    let outline = c(if on { t.text_on_accent } else { t.accent });
    div()
        .relative()
        .flex_none()
        .child(toggle_track(id.clone(), on, t, true))
        .child(
            div()
                .id(ElementId::Name(id.into()))
                .absolute()
                .inset_0()
                .rounded_full()
                .cursor_pointer()
                .role(gpui::Role::Switch)
                .aria_label(label)
                .aria_toggled(toggled_state(on))
                .focusable()
                .tab_stop(true)
                .focus_visible(move |style| style.shadow(inset_focus_outline(outline)))
                .on_click(on_click),
        )
}

/// Preview control. A bool spring crossfades idle and playing; reduced motion
/// snaps because gpui springs do.
pub(crate) fn render_sound_preview_btn(
    id: &'static str,
    is_playing: bool,
    t: Tokens,
) -> gpui::Stateful<gpui::Div> {
    let idle_bg = c(t.input);
    let play_bg = c(t.window);
    let idle_edge = c(t.border);
    let play_edge = c(t.accent);
    let idle_text = c(t.text_muted);
    let play_text = c(t.accent);

    let body = div()
        .w(zpx(88.))
        .h(zpx(CONTROL_H))
        .relative()
        .rounded(r_md())
        .overflow_hidden()
        .border_1()
        .with_spring(
            id,
            SpringAnimation::new(KNOB_SPRING).to(is_playing),
            move |el, phase| {
                let play = phase.clamp(0.0..=1.0);
                let text = play.interpolate(idle_text, play_text);
                el.bg(play.interpolate_clamped(idle_bg, play_bg))
                    .border_color(play.interpolate_clamped(idle_edge, play_edge))
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_center()
                            .gap(zpx(6.))
                            .opacity(play.interpolate(1., 0.))
                            .child(Icon::Play.el(zpx(10.)).text_color(text))
                            .child(div().t_small().text_color(text).child("Preview")),
                    )
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_center()
                            .gap(zpx(6.))
                            .opacity(play.0)
                            .child(Icon::Volume2.el(zpx(12.)).text_color(text))
                            .child(div().t_small().text_color(text).child("Playing…")),
                    )
            },
        );

    div()
        .id(id)
        .tab_stop(true)
        .focus_visible(move |style| style.shadow(focus_ring(t)))
        .flex_none()
        .cursor_pointer()
        .active(|s| s.opacity(crate::style::PRESS_OPACITY))
        .child(body)
}

pub(crate) fn reveal_in_finder(path: &str) {
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open")
        .args(["-R", path])
        .spawn();
    #[cfg(not(target_os = "macos"))]
    {
        let folder = std::path::Path::new(path)
            .parent()
            .unwrap_or(std::path::Path::new(path));
        let _ = std::process::Command::new("xdg-open").arg(folder).spawn();
    }
}

pub(crate) fn open_browser_url(url: &str) {
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return;
    }
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(url).spawn();
    #[cfg(not(target_os = "macos"))]
    let _ = std::process::Command::new("xdg-open").arg(url).spawn();
}

/// Shared empty view hierarchy: title and supporting text, with optional
/// recovery action. Compact is for a docked pane; Page is for the main view.
#[derive(Clone, Copy)]
pub(in crate::view) enum EmptyDensity {
    Compact,
    Page,
}

pub(in crate::view) fn empty_state(
    icon: Icon,
    title: &'static str,
    hint: Option<SharedString>,
    action: Option<AnyElement>,
    density: EmptyDensity,
    t: Tokens,
) -> gpui::Div {
    let compact = matches!(density, EmptyDensity::Compact);
    let content = div()
        .flex()
        .flex_col()
        .items_center()
        .gap(zpx(8.))
        .child(
            icon.sized(crate::icons::IconSize::Lg)
                .text_color(c(t.text_faint)),
        )
        .child(
            div()
                .type_step(if compact {
                    crate::style::SMALL
                } else {
                    crate::style::BODY
                })
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(c(t.text))
                .child(title),
        )
        .children(hint.map(|hint| {
            div()
                .max_w(zpx(if compact { 240. } else { 360. }))
                .text_center()
                .type_step(if compact {
                    crate::style::CAPTION
                } else {
                    crate::style::SMALL
                })
                .text_color(c(if compact { t.text_faint } else { t.text_muted }))
                .child(hint)
        }))
        .children(action.map(|action| div().pt(zpx(4.)).child(action)));
    div()
        .flex_1()
        .min_h_0()
        .w_full()
        .flex()
        .items_center()
        .justify_center()
        .p(zpx(if compact { 24. } else { 32. }))
        .child(content)
}

/// Quiet label above a card/list collection, distinct from page headings.
pub(in crate::view) fn section_label(title: &str, t: Tokens) -> gpui::Div {
    div()
        .pb(crate::style::Space::Md.px())
        .t_small()
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(c(t.text_muted))
        .child(title.to_string())
}
