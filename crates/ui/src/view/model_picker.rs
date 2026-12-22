//! The composer's model menu: a pinned search over a hairline, a horizontal
//! logo tab strip (Recent + one logo tab per provider with a smooth sliding
//! active indicator), and the active tab's models. Inside a provider tab,
//! models run by family, newest first, with "Show N older" last. Keyboard:
//! Left/Right switches provider tabs (when search is empty), Up/Down moves the
//! highlight (kept in view), Enter picks (or folds). Effort for the selected
//! model stays below the scrolling list; Tab moves between model search and
//! effort, and Escape closes the menu.
//!
//! Motion: the menu, active tab indicator, and older-versions fold use the
//! strong ease-out (`cubic-bezier(0.23, 1, 0.32, 1)`) at 200 ms or less;
//! frames run only while something moves, and reduced motion cuts instead.

#[path = "model_picker_acp.rs"]
mod acp;

use crate::view::tooltip::TooltipExt;
use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, Bounds, ClickEvent, Context, CursorStyle, DispatchPhase, ElementId, Hsla,
    IntoElement, Keystroke, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    ScrollHandle, Window, canvas, div, point, prelude::*, px, size,
};
use keel_theme::Tokens;

use super::KeelWindow;
use super::composer_view::effort_label;
use super::tooltip::Tip;
use crate::composer::ModelOption;
use crate::icons::Icon;
use crate::model_menu;
use crate::motion::{ease_out_strong, unit};
use crate::style::{KeelStyled, c, zpx};

/// Row heights by tier: a model (and the older-versions line), a provider
/// search header. Then the list's tallest before it scrolls.
const ROW_H: f32 = 30.;
const PROV_H: f32 = 28.;
const LIST_MAX: f32 = 286.;
/// Provider logo tab geometry: uniform width lets the sliding indicator glide
/// cleanly without layout lag.
const TAB_W: f32 = 34.;
const TAB_H: f32 = 28.;
const TAB_GAP: f32 = 2.;
const TAB_SLIDE_DUR: Duration = Duration::from_millis(180);
// Only the indicator travels on a pointer tab switch. Cached text stays in
// place at full ink; navigation never waits for a content transition.
/// Adaptive list-height transition bounds (proportional to height delta).
const HEIGHT_MIN_SECS: f32 = 0.15;
const HEIGHT_MAX_SECS: f32 = 0.25;
/// The one left text edge every tier shares, and the right inset.
const PAD_X: f32 = 10.;
const PAD_R: f32 = 8.;
/// Air between search provider groups, centered hairline divider between model
/// families, and at the list's top and bottom.
const GROUP_GAP: f32 = 4.;
const FAMILY_GAP: f32 = 9.;
const LIST_PAD: f32 = 4.;
/// A family's older versions opening or folding.
const EXPAND: Duration = Duration::from_millis(180);
/// The popover hugs the longest name between these widths.
const MENU_MIN_W: f32 = 316.;
const MENU_MAX_W: f32 = 380.;

/// Adaptive height-transition duration proportional to how much height changed
/// (short jumps stay snappy; large jumps stay silky under 250 ms).
fn adaptive_height_duration(from_h: f32, to_h: f32) -> Duration {
    let delta = (to_h - from_h).abs();
    Duration::from_secs_f32((delta / 700.).clamp(HEIGHT_MIN_SECS, HEIGHT_MAX_SECS))
}

/// A provider logo icon, or a crisp monochrome initial monogram for custom/unknown providers.
pub(super) fn provider_mark(provider: &str, size: f32, color: Hsla, t: Tokens) -> AnyElement {
    if let Some(icon) = Icon::provider_logo(provider) {
        return icon.el(zpx(size)).text_color(color).into_any_element();
    }
    let ch = provider
        .chars()
        .find(|ch| ch.is_alphanumeric())
        .map(|ch| ch.to_ascii_uppercase())
        .unwrap_or('?');
    div()
        .flex_none()
        .size(zpx(size))
        .rounded(zpx((size * 0.28).max(3.)))
        .bg(c(t.surface).opacity(0.9))
        .border_1()
        .border_color(c(t.border).opacity(0.75))
        .flex()
        .items_center()
        .justify_center()
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_size(zpx((size * 0.60).max(8.5)))
        .line_height(zpx(size))
        .text_color(color)
        .child(ch.to_string())
        .into_any_element()
}

/// A tab in the model picker's top provider strip.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ProviderTab {
    Recent,
    Provider(String),
    NativeSetup,
    Agent(String),
}

/// What a keyboard-reachable line does.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Nav {
    Model(String),
    Agent(acp::Choice),
    Connect,
    /// A provider (`p:…`) or its older versions (`o:…`).
    Fold(String),
}

/// Default is a single explicit choice, followed by the available levels.
fn effort_choices(levels: &[String]) -> Vec<&str> {
    if levels.iter().all(String::is_empty) {
        return Vec::new();
    }
    std::iter::once("")
        .chain(
            levels
                .iter()
                .map(String::as_str)
                .filter(|level| !level.is_empty()),
        )
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct EffortStop {
    id: String,
    label: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct EffortBinding {
    surface: u64,
    chat: Option<String>,
    harness: String,
    model: String,
    stops: Vec<String>,
}

/// Painting and hit testing share the same end stops.
#[derive(Clone, Copy)]
struct EffortRail {
    start: Pixels,
    span: Pixels,
    last: usize,
}

/// Tactile timing constants for the effort slider.
const SLIDER_HOVER_DUR: Duration = Duration::from_millis(120);
const SLIDER_PRESS_DUR: Duration = Duration::from_millis(100);
const SLIDER_FOCUS_DUR: Duration = Duration::from_millis(140);
/// Directional roll + crossfade for the effort badge label.
const SLIDER_LABEL_DUR: Duration = Duration::from_millis(160);
const SLIDER_LABEL_TRAVEL: f32 = 7.0;
/// Critically damped spring response for clicks and external updates (no bounce).
const SLIDER_CLICK_RESPONSE: f32 = 0.18;
/// Snappy critically damped spring response for keyboard stepping.
const SLIDER_KEY_RESPONSE: f32 = 0.12;
/// Slightly under-damped spring for drag release (force was applied).
const SLIDER_DRAG_DAMPING: f32 = 0.78;
const SLIDER_DRAG_RESPONSE: f32 = 0.22;
/// Pointer movement hysteresis (px) before a track press turns into a 1:1 drag.
const SLIDER_DRAG_HYSTERESIS: f32 = 3.0;
/// Distance (px) from the thumb center that counts as grabbing the thumb directly.
const SLIDER_THUMB_GRAB_RADIUS: f32 = 14.0;
/// Velocity threshold (rail units/sec) above which a flick projects slightly forward.
const SLIDER_FLICK_VELOCITY: f32 = 2.2;

/// Interruptible 0..=1 scalar eased on [`ease_out_strong`].
#[derive(Debug, Clone, Copy, Default)]
struct SmoothScalar {
    from: f32,
    target: f32,
    at: Option<Instant>,
    duration: Duration,
}

impl SmoothScalar {
    fn set(&mut self, target: f32, duration: Duration, now: Instant, reduced: bool) {
        if (target - self.target).abs() < 0.001 && (self.at.is_none() || !reduced) {
            return;
        }
        let current = self.sample(now);
        self.target = target;
        if reduced || duration.is_zero() {
            self.from = target;
            self.at = None;
        } else {
            self.from = current;
            self.duration = duration;
            self.at = Some(now);
        }
    }

    fn sample(&self, now: Instant) -> f32 {
        let Some(at) = self.at else {
            return self.target;
        };
        let dur = self.duration.as_secs_f32();
        if dur <= 0. {
            return self.target;
        }
        let t = (now.saturating_duration_since(at).as_secs_f32() / dur).clamp(0., 1.);
        let e = unit(ease_out_strong(t));
        self.from + (self.target - self.from) * e
    }

    fn animating(&self, now: Instant) -> bool {
        self.at
            .is_some_and(|at| now.saturating_duration_since(at) < self.duration)
    }
}

/// Active pointer gesture on the effort rail.
#[derive(Debug, Clone, Copy)]
struct EffortDrag {
    /// Stop currently previewed by the gesture.
    stop: usize,
    /// Pointer x (px) at mouse-down, for drag hysteresis.
    origin_x: f32,
    /// Normalized offset between thumb center and pointer when grabbing the thumb.
    grab_offset: f32,
    /// True once tracking 1:1 with the pointer (immediate on thumb grab, or after hysteresis).
    tracking: bool,
    /// Last pointer sample for computing release velocity (rail units/sec).
    last_pos: f32,
    last_at: Instant,
    /// Smoothed pointer velocity (rail units/sec).
    velocity: f32,
}

/// Tactile effort slider state: 1:1 tracking with soft edge rubber-banding,
/// velocity-seeded interruptible spring settle on release, and smooth hover/press/focus.
#[derive(Debug, Clone)]
struct EffortSlider {
    pos: f32,
    vel: f32,
    target: f32,
    damping: f32,
    response: f32,
    last_tick: Option<Instant>,
    seeded: bool,
    drag: Option<EffortDrag>,
    hover_stop: Option<usize>,
    hover_anim: SmoothScalar,
    press_anim: SmoothScalar,
    focus_anim: SmoothScalar,
    /// Directional roll + crossfade state for the effort readout pill.
    label_stop: Option<usize>,
    label_text: String,
    label_prev: Option<String>,
    label_dir: f32,
    label_at: Option<Instant>,
}

impl Default for EffortSlider {
    fn default() -> Self {
        Self {
            pos: 0.,
            vel: 0.,
            target: 0.,
            damping: 1.0,
            response: SLIDER_CLICK_RESPONSE,
            last_tick: None,
            seeded: false,
            drag: None,
            hover_stop: None,
            hover_anim: SmoothScalar::default(),
            press_anim: SmoothScalar::default(),
            focus_anim: SmoothScalar::default(),
            label_stop: None,
            label_text: String::new(),
            label_prev: None,
            label_dir: 1.0,
            label_at: None,
        }
    }
}

/// Normalized position (0..=1) for `stop` out of `last + 1` stops.
fn stop_norm(stop: usize, last: usize) -> f32 {
    if last == 0 {
        0.
    } else {
        (stop.min(last) as f32) / (last as f32)
    }
}

/// Apple-style progressive resistance past either end of the rail.
fn rubberband_norm(raw: f32, reduced: bool) -> f32 {
    if reduced || (0.0..=1.0).contains(&raw) {
        return raw.clamp(0.0, 1.0);
    }
    let limit = 0.055;
    let c = 0.45;
    if raw < 0.0 {
        let over = -raw;
        -((over * limit * c) / (limit + c * over))
    } else {
        let over = raw - 1.0;
        1.0 + (over * limit * c) / (limit + c * over)
    }
}

impl EffortSlider {
    fn reset(&mut self) {
        *self = Self::default();
    }

    fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    fn is_tracking(&self) -> bool {
        self.drag.is_some_and(|d| d.tracking)
    }

    fn drag_stop(&self) -> Option<usize> {
        self.drag.map(|d| d.stop)
    }

    fn is_animating(&self, now: Instant) -> bool {
        self.last_tick.is_some()
            || self.hover_anim.animating(now)
            || self.press_anim.animating(now)
            || self.focus_anim.animating(now)
            || self
                .label_at
                .is_some_and(|at| now.saturating_duration_since(at) < SLIDER_LABEL_DUR)
    }

    fn sync_label(&mut self, stop: usize, text: &str, now: Instant, reduced: bool) -> bool {
        if self.label_stop.is_none() {
            self.label_stop = Some(stop);
            self.label_text.clear();
            self.label_text.push_str(text);
            self.label_prev = None;
            self.label_at = None;
            return false;
        }
        if self.label_text == text {
            self.label_stop = Some(stop);
            return false;
        }
        let prev_stop = self.label_stop.unwrap_or(stop);
        self.label_dir = if stop >= prev_stop { 1.0 } else { -1.0 };
        self.label_stop = Some(stop);
        if reduced {
            self.label_text.clear();
            self.label_text.push_str(text);
            self.label_prev = None;
            self.label_at = None;
            false
        } else {
            let old = std::mem::replace(&mut self.label_text, text.to_string());
            self.label_prev = Some(old);
            self.label_at = Some(now);
            true
        }
    }

    fn label_roll(&self, now: Instant) -> Option<(&str, f32, f32)> {
        let at = self.label_at?;
        let prev = self.label_prev.as_deref()?;
        let t = now.saturating_duration_since(at).as_secs_f32() / SLIDER_LABEL_DUR.as_secs_f32();
        if t >= 1.0 {
            return None;
        }
        Some((prev, unit(ease_out_strong(t.clamp(0., 1.))), self.label_dir))
    }

    fn snap_to_stop(&mut self, stop: usize, last: usize) {
        let norm = stop_norm(stop, last);
        self.pos = norm;
        self.vel = 0.;
        self.target = norm;
        self.last_tick = None;
        self.seeded = true;
    }

    fn animate_to_stop(
        &mut self,
        stop: usize,
        last: usize,
        damping: f32,
        response: f32,
        now: Instant,
        reduced: bool,
    ) {
        let norm = stop_norm(stop, last);
        self.seeded = true;
        if reduced {
            self.pos = norm;
            self.vel = 0.;
            self.target = norm;
            self.last_tick = None;
            return;
        }
        if (self.target - norm).abs() < 0.0005
            && (self.pos - norm).abs() < 0.0005
            && self.vel.abs() < 0.004
        {
            self.pos = norm;
            self.vel = 0.;
            self.target = norm;
            self.last_tick = None;
            return;
        }
        self.target = norm;
        self.damping = damping;
        self.response = response;
        if self.last_tick.is_none() {
            self.last_tick = Some(now);
        }
    }

    fn set_hover(&mut self, stop: Option<usize>, now: Instant, reduced: bool) {
        self.hover_stop = stop;
        let target = if stop.is_some() { 1. } else { 0. };
        self.hover_anim.set(target, SLIDER_HOVER_DUR, now, reduced);
    }

    fn set_focused(&mut self, focused: bool, now: Instant, reduced: bool) {
        let target = if focused { 1. } else { 0. };
        self.focus_anim.set(target, SLIDER_FOCUS_DUR, now, reduced);
    }

    fn begin_pointer(
        &mut self,
        rail: EffortRail,
        pointer_x: Pixels,
        now: Instant,
        reduced: bool,
    ) {
        self.tick(now, reduced);
        let raw = rail.norm(pointer_x);
        let thumb_x = rail.pos_x(self.pos);
        let grabbed_thumb =
            f32::from(pointer_x - thumb_x).abs() <= f32::from(zpx(SLIDER_THUMB_GRAB_RADIUS));
        let (stop, tracking, grab_offset) = if grabbed_thumb {
            let offset = self.pos - raw;
            let pos = rubberband_norm(raw + offset, reduced);
            self.pos = pos;
            self.vel = 0.;
            self.last_tick = None;
            (rail.nearest_norm(pos), true, offset)
        } else {
            let stop = rail.nearest(pointer_x);
            self.animate_to_stop(stop, rail.last, 1.0, SLIDER_CLICK_RESPONSE, now, reduced);
            (stop, false, 0.)
        };
        self.drag = Some(EffortDrag {
            stop,
            origin_x: f32::from(pointer_x),
            grab_offset,
            tracking,
            last_pos: self.pos,
            last_at: now,
            velocity: 0.,
        });
        self.press_anim.set(1., SLIDER_PRESS_DUR, now, reduced);
        self.hover_anim.set(1., SLIDER_HOVER_DUR, now, reduced);
    }

    /// Update pointer position during a drag. Returns `true` if visuals changed.
    fn move_pointer(
        &mut self,
        rail: EffortRail,
        pointer_x: Pixels,
        now: Instant,
        reduced: bool,
    ) -> bool {
        let Some(mut drag) = self.drag else {
            return false;
        };
        if !drag.tracking {
            if (f32::from(pointer_x) - drag.origin_x).abs() < f32::from(zpx(SLIDER_DRAG_HYSTERESIS)) {
                return false;
            }
            drag.tracking = true;
            drag.grab_offset = 0.;
            drag.last_at = now;
            drag.last_pos = self.pos;
        }
        let raw = rail.norm(pointer_x) + drag.grab_offset;
        let next_pos = rubberband_norm(raw, reduced);
        let dt = now.saturating_duration_since(drag.last_at).as_secs_f32();
        if dt > 0.001 {
            let inst_v = ((next_pos - drag.last_pos) / dt).clamp(-8.0, 8.0);
            drag.velocity = drag.velocity * 0.45 + inst_v * 0.55;
            drag.last_pos = next_pos;
            drag.last_at = now;
        }
        let prev_pos = self.pos;
        let prev_stop = drag.stop;
        self.pos = next_pos;
        self.vel = 0.;
        self.last_tick = None;
        drag.stop = rail.nearest_norm(next_pos);
        self.drag = Some(drag);
        (self.pos - prev_pos).abs() > 0.0002 || drag.stop != prev_stop
    }

    /// Finish a pointer drag and launch the release spring. Returns the committed stop.
    fn end_pointer(
        &mut self,
        rail: EffortRail,
        pointer_x: Pixels,
        now: Instant,
        reduced: bool,
    ) -> Option<usize> {
        let drag = self.drag.take()?;
        self.press_anim.set(0., SLIDER_PRESS_DUR, now, reduced);
        let stop = if drag.tracking {
            let base = rail.nearest_norm(self.pos);
            let stale = now.saturating_duration_since(drag.last_at) > Duration::from_millis(60);
            let vel = if stale { 0. } else { drag.velocity };
            let target_stop = if !reduced && vel.abs() > SLIDER_FLICK_VELOCITY {
                let projected = (self.pos + vel * 0.045).clamp(0.0, 1.0);
                let proj_stop = rail.nearest_norm(projected);
                if proj_stop > base {
                    (base + 1).min(rail.last)
                } else if proj_stop < base {
                    base.saturating_sub(1)
                } else {
                    base
                }
            } else {
                base
            };
            self.vel = if reduced { 0. } else { vel.clamp(-6.0, 6.0) };
            self.animate_to_stop(
                target_stop,
                rail.last,
                SLIDER_DRAG_DAMPING,
                SLIDER_DRAG_RESPONSE,
                now,
                reduced,
            );
            target_stop
        } else {
            let stop = rail.nearest(pointer_x);
            self.animate_to_stop(stop, rail.last, 1.0, SLIDER_CLICK_RESPONSE, now, reduced);
            stop
        };
        Some(stop)
    }

    fn cancel_drag(&mut self, now: Instant, reduced: bool) {
        if self.drag.take().is_some() {
            self.press_anim.set(0., SLIDER_PRESS_DUR, now, reduced);
            self.vel = 0.;
            if reduced {
                self.pos = self.target;
                self.last_tick = None;
            } else {
                self.damping = 1.0;
                self.response = SLIDER_CLICK_RESPONSE;
                self.last_tick = Some(now);
            }
        }
    }

    fn tick(&mut self, now: Instant, reduced: bool) {
        if self.is_tracking() {
            self.last_tick = None;
            return;
        }
        if reduced {
            self.pos = self.target;
            self.vel = 0.;
            self.last_tick = None;
            return;
        }
        let Some(last) = self.last_tick else {
            return;
        };
        let total_dt = now.saturating_duration_since(last).as_secs_f32().min(0.064);
        self.last_tick = Some(now);
        if total_dt <= 0. {
            return;
        }
        let omega = std::f32::consts::TAU / self.response.max(0.05);
        let stiffness = omega * omega;
        let damping_coeff = 2.0 * self.damping * omega;
        let mut rem = total_dt;
        while rem > 0. {
            let dt = rem.min(0.004);
            let disp = self.pos - self.target;
            let acc = -stiffness * disp - damping_coeff * self.vel;
            self.vel += acc * dt;
            self.pos += self.vel * dt;
            rem -= dt;
        }
        if (self.pos - self.target).abs() < 0.0008 && self.vel.abs() < 0.004 {
            self.pos = self.target;
            self.vel = 0.;
            self.last_tick = None;
        }
    }
}

/// Visual snapshot passed into the rail's canvas painter.
#[derive(Clone, Copy)]
struct EffortPaintState {
    has_thumb: bool,
    pos: f32,
    hover_stop: Option<usize>,
    hover_t: f32,
    press_t: f32,
    focus_t: f32,
    dragging: bool,
}

impl EffortRail {
    fn new(bounds: Bounds<Pixels>, count: usize) -> Self {
        // Inset stop centers by the thumb radius (7 px) so at stop 0 and stop last
        // the thumb edges sit flush with the header/footer text and every detent
        // pip stays cleanly inside the track capsule.
        let inset = zpx(7.).min(bounds.size.width / 2.);
        Self {
            start: bounds.origin.x + inset,
            span: bounds.size.width - inset * 2.,
            last: count.saturating_sub(1),
        }
    }

    fn x(self, stop: usize) -> Pixels {
        self.start + self.span * stop_norm(stop, self.last)
    }

    fn pos_x(self, norm: f32) -> Pixels {
        self.start + self.span * norm
    }

    fn norm(self, x: Pixels) -> f32 {
        if self.span <= px(0.) {
            return 0.;
        }
        f32::from(x - self.start) / f32::from(self.span)
    }

    fn nearest_norm(self, norm: f32) -> usize {
        if self.span <= px(0.) {
            return 0;
        }
        (unit(norm) * self.last as f32).round() as usize
    }

    fn nearest(self, x: Pixels) -> usize {
        self.nearest_norm(self.norm(x))
    }

    fn paint(
        self,
        bounds: Bounds<Pixels>,
        y: Pixels,
        state: EffortPaintState,
        t: Tokens,
        w: &mut Window,
    ) {
        let thumb_x = self.pos_x(state.pos);
        let track_left = bounds.origin.x;
        let track_w = bounds.size.width;
        let track_right = track_left + track_w;
        let fill_end_x = thumb_x.clamp(track_left, track_right);
        let active_t = state.hover_t.max(state.press_t);
        let paint_pill = |w: &mut Window, x, width, height: Pixels, color: Hsla| {
            w.paint_quad(
                gpui::fill(
                    Bounds::new(point(x, y - height / 2.), size(width, height)),
                    color,
                )
                .corner_radii(height / 2.),
            );
        };
        let paint_circle = |w: &mut Window, cx: Pixels, cy: Pixels, d: Pixels, color: Hsla| {
            w.paint_quad(
                gpui::fill(Bounds::new(point(cx - d / 2., cy - d / 2.), size(d, d)), color)
                    .corner_radii(d / 2.),
            );
        };

        // 1. Flush recessed track capsule spanning the full rail width.
        let track_h = zpx(6.0 + 0.8 * active_t);
        w.paint_quad(
            gpui::fill(
                Bounds::new(point(track_left, y - track_h / 2.), size(track_w, track_h)),
                c(t.text_muted).opacity(0.14 + 0.04 * state.hover_t),
            )
            .corner_radii(track_h / 2.)
            .border_widths(px(1.))
            .border_color(c(t.border).opacity(0.45)),
        );

        // 2. Active fill from left cap smoothly behind the thumb.
        if state.has_thumb && state.pos > 0.002 {
            let fill_w = (fill_end_x - track_left).max(track_h);
            paint_pill(
                w,
                track_left,
                fill_w.min(track_w),
                track_h,
                c(t.accent).opacity(0.86 + 0.12 * active_t),
            );
        }

        // 3. Whisper-quiet detent pips seated cleanly inside the capsule.
        for i in 0..=self.last {
            let sx = self.x(i);
            let is_hover_target = !state.dragging && state.hover_stop == Some(i);
            let covered = state.has_thumb && state.pos > 0.002 && sx < fill_end_x;
            let dot = if is_hover_target {
                zpx(3.0)
            } else {
                zpx(2.0)
            };
            let color = if is_hover_target {
                if covered {
                    c(t.text_on_accent).opacity(0.75)
                } else {
                    c(t.text_muted).opacity(0.75)
                }
            } else if covered {
                c(t.text_on_accent).opacity(0.42)
            } else {
                c(t.text_muted).opacity(0.32 + 0.12 * state.hover_t)
            };
            paint_circle(w, sx, y, dot, color);
        }

        if !state.has_thumb {
            return;
        }
        // 4. Soft focus / active halo around the thumb.
        let halo_alpha = (state.focus_t * 0.20).max(state.press_t * 0.14);
        if halo_alpha > 0.005 {
            let halo = zpx(22.0 + 2.0 * state.press_t);
            paint_circle(w, thumb_x, y, halo, c(t.accent).opacity(halo_alpha));
        }

        // 5. Pure, elevated precision thumb: layered shadow + clean rimmed cap.
        let knob = zpx(14.0 + 0.6 * state.hover_t - 0.8 * state.press_t);
        let shadow_lift = 1.0 - 0.35 * state.press_t;
        paint_circle(
            w,
            thumb_x,
            y + zpx(1.5 * shadow_lift),
            knob + zpx(2.0),
            c(t.shadow).opacity(0.28 + 0.10 * state.hover_t - 0.08 * state.press_t),
        );
        paint_circle(
            w,
            thumb_x,
            y + zpx(0.5 * shadow_lift),
            knob + zpx(0.5),
            c(t.shadow).opacity(0.22),
        );
        let body_color = if active_t > 0.5 {
            c(t.accent_hover)
        } else {
            c(t.accent)
        };
        w.paint_quad(
            gpui::fill(
                Bounds::new(point(thumb_x - knob / 2., y - knob / 2.), size(knob, knob)),
                body_color,
            )
            .corner_radii(knob / 2.)
            .border_widths(px(1.))
            .border_color(c(t.text_on_accent).opacity(0.14)),
        );
    }
}

fn older_key(p: &str) -> String {
    format!("o:{p}")
}

#[derive(Default)]
pub(super) struct ModelMenu {
    pub(super) has_usage: bool,
    /// The highlighted line, an index into `nav`.
    hi: usize,
    nav: Vec<Nav>,
    /// Each line's top and height in the list, for keeping it in view.
    spans: Vec<(f32, f32)>,
    content_h: f32,
    query: String,
    /// Currently visible provider tabs (Recent + providers) when `query` is empty.
    tabs: Vec<ProviderTab>,
    /// Selected tab in the provider tab strip.
    active_tab: Option<ProviderTab>,
    /// Sliding indicator position (in tab indices, 0.0..N-1).
    tab_indicator: SmoothScalar,
    /// One clock survives reopen so exit/entry can reverse from the current pose.
    pub(super) presence: crate::motion::Presence,
    /// Interruptible animated height of the scrollable model list (in scaled px).
    list_h: SmoothScalar,
    list_h_seeded: bool,
    /// Horizontal scroll handle for the provider tab strip when many providers exist.
    tab_scroll: ScrollHandle,
    /// Older-versions folds by key (`o:…`): open, and when that last changed.
    expanded: HashMap<String, (bool, Option<Instant>)>,
    scroll: ScrollHandle,
    /// Bring the highlight into view: `true` centres it (on open).
    reveal: Option<bool>,
    /// Just opened: select the current model's provider tab, highlight the current model.
    fresh: bool,
    effort_hi: Option<usize>,
    effort_binding: Option<EffortBinding>,
    surface: u64,
    /// Tactile slider physics, direct-manipulation drag, and hover/press/focus state.
    effort: EffortSlider,
    /// Pinned popover anchor while open, so model or effort width changes never shift the modal.
    pub(super) anchor_at: Option<gpui::Point<Pixels>>,
    /// Pinned popover width while open, so Recent updates never resize or shift the modal.
    pinned_width: Option<f32>,
    /// Recent can reorder after a pick; retain the model rather than the row index.
    rehighlight: Option<String>,
    pub(super) acp: acp::PickerState,
}

/// How open a fold is (0..1) at `now`, or its settled state in Reduce Motion.
fn fold_amount(state: Option<&(bool, Option<Instant>)>, now: Instant, reduced: bool) -> f32 {
    if reduced {
        return f32::from(u8::from(state.is_some_and(|(open, _)| *open)));
    }
    match state {
        None => 0.,
        Some(&(open, None)) => f32::from(u8::from(open)),
        Some(&(open, Some(at))) => {
            let p = unit(ease_out_strong(unit(
                now.saturating_duration_since(at).as_secs_f32() / EXPAND.as_secs_f32(),
            )));
            if open { p } else { 1. - p }
        }
    }
}

/// The older-versions chevron: down folded, up open.
fn older_turn(amount: f32) -> gpui::Transformation {
    gpui::Transformation::rotate(gpui::radians(std::f32::consts::PI * unit(amount)))
}

/// The popover's width for these names (a rough measure at the 13 px body).
fn menu_width(models: &[ModelOption], recent_ids: &[String]) -> f32 {
    let longest = models
        .iter()
        .map(|m| {
            let extra = if recent_ids
                .iter()
                .take(model_menu::RECENT_MAX)
                .any(|r| r == &m.id)
                && crate::model_menu::display_provider_of(m).is_some()
            {
                // Logo (13 px) + gap (6 px) ≈ 2.6 chars
                3
            } else {
                0
            };
            m.name.chars().count() + extra
        })
        .max()
        .unwrap_or(0) as f32;
    let note = if models.iter().any(|m| m.context_window.is_some()) {
        50.
    } else {
        0.
    };
    // left edge + check + gap + right inset + panel padding + mono context pill
    (longest * 7.4 + PAD_X + 14. + 8. + PAD_R + 8. + note).clamp(MENU_MIN_W, MENU_MAX_W)
}

/// Shared model row: leading explicit choice, optional measured context,
/// and identical keyboard and pointer actions in native and agent lists.
#[allow(clippy::too_many_arguments)]
fn model_picker_row(
    key: &str, m: &ModelOption, nav: &Nav, selected: bool, prov: Option<String>,
    older: bool, ix: usize, hi: usize, enabled: bool, t: Tokens,
    context_upper_bound: Option<&str>, cx: &mut Context<KeelWindow>,
) -> AnyElement {
    let identity = match nav {
        Nav::Agent(acp::Choice::Model { harness, id }) => {
            format!("{harness}:{id}")
        }
        _ => m.id.clone(),
    };
    let nav = nav.clone();
    let value = m.context_window.map(crate::usage::compact);
    let bound = context_upper_bound.filter(|_| value.is_none());
    let note = value.clone().or_else(|| bound.map(str::to_owned));
    let context = value.as_ref().map(|value| format!("{value} context"))
        .or_else(|| bound.map(|bound| format!("Up to {bound} tokens")));
    let tip = context.as_ref().map_or_else(|| m.id.clone(), |context| format!("{} · {context}", m.id));
    let accessible_name = context.as_ref().map_or_else(|| m.name.clone(), |context| format!("{} · {context}", m.name));
    let active_row = selected || ix == hi;
    div()
        .id(ElementId::Name(format!("model-{key}-{identity}").into()))
        .flex_none()
        .h(zpx(ROW_H))
        .pl(zpx(PAD_X))
        .pr(zpx(PAD_R))
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .rounded(crate::style::r_sm())
        .t_body()
        .text_color(c(if older { t.text_muted } else { t.text }))
        .when(enabled, |d| d.cursor_pointer())
        .role(gpui::Role::Button)
        .aria_selected(selected)
        .aria_label(accessible_name)
        .when(selected, |d| d.bg(c(t.selected)))
        .when(ix == hi && !selected, |d| d.bg(c(t.hover)))
        .child(
            div()
                .w(zpx(14.))
                .flex_none()
                .text_color(c(t.accent))
                .when(selected, |d| d.child(Icon::Check.el(zpx(13.)))),
        )
        .child(
            div()
                .flex_initial()
                .min_w_0()
                .flex()
                .flex_row()
                .items_center()
                .gap(zpx(6.))
                .overflow_hidden()
                .when_some(prov, |d, p| {
                    d.child(provider_mark(
                        &p,
                        13.,
                        c(if active_row { t.text } else { t.text_muted }),
                        t,
                    ))
                })
                .child(
                    div()
                        .flex_initial()
                        .min_w_0()
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(m.name.clone()),
                ),
        )
        .child(div().flex_1().min_w(zpx(8.)))
        .when_some(note, |d, n| {
            d.child(
                div()
                    .flex_none()
                    .px(zpx(5.5))
                    .py(zpx(1.5))
                    .rounded(zpx(5.))
                    .bg(c(if active_row { t.floating } else { t.surface }).opacity(0.82))
                    .border_1()
                    .border_color(c(t.border).opacity(if active_row { 0.72 } else { 0.48 }))
                    .font_features(gpui::FontFeatures(std::sync::Arc::new(vec![(
                        "tnum".into(),
                        1,
                    )])))
                    .text_size(zpx(10.5))
                    .line_height(zpx(13.))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(c(if active_row { t.text_muted } else { t.text_faint }))
                    .child(n),
            )
        })
        .keel_tooltip(move |_, cx| cx.new(|_| Tip::new(tip.clone(), t)).into())
        .when(enabled, |d| d
            .on_mouse_move(cx.listener(move |this, _: &MouseMoveEvent, _, cx| {
                this.model_menu_hover(ix, cx)
            }))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.model_menu_hover(ix, cx);
                this.model_menu_activate(nav.clone(), window, cx);
            })))
        .into_any_element()
}

fn model_list_status(label: &str, t: Tokens) -> AnyElement {
    div().flex_none().h(zpx(ROW_H)).px(zpx(PAD_X)).flex().items_center()
        .t_small().text_color(c(t.text_muted)).child(label.to_owned()).into_any_element()
}

impl KeelWindow {
    /// The menu opened: a clean search, the current model highlighted and in view.
    pub(super) fn model_menu_opened(&mut self) {
        let scroll = std::mem::take(&mut self.model_menu.scroll);
        scroll.set_offset(point(px(0.), px(0.)));
        let tab_scroll = std::mem::take(&mut self.model_menu.tab_scroll);
        tab_scroll.set_offset(point(px(0.), px(0.)));
        let anchor_at = self
            .model_chip_bounds
            .get()
            .map(|b| point(b.left().round(), (b.top() - zpx(5.)).round()));
        let mut acp = std::mem::take(&mut self.model_menu.acp);
        acp.reset_surface(self.current_chat.as_deref());
        self.model_menu = ModelMenu {
            scroll,
            presence: self.model_menu.presence,
            acp,
            surface: self.model_menu.surface.wrapping_add(1),
            tab_scroll,
            fresh: true,
            reveal: Some(true),
            anchor_at,
            ..ModelMenu::default()
        };
    }

    /// Sample once per render, also while leaving. Keyboard transitions and
    /// reduced motion cut, pointer reversals keep their current opacity/offset.
    pub(super) fn model_menu_presence(
        &mut self, open: bool, window: &Window,
    ) -> Option<bool> {
        let cut = self.reduced() || self.menus_cut_now || window.last_input_was_keyboard();
        let now = Instant::now();
        let presence = &mut self.model_menu.presence;
        presence.set(open, now, cut);
        if presence.animating(now) {
            window.request_animation_frame();
        }
        presence.mounted(now).then_some(!open)
    }

    #[cfg(debug_assertions)]
    pub(super) fn model_picker_motion_report(&self) -> String {
        let p = self.model_menu.presence;
        let now = Instant::now();
        let pose = p.look_at(now);
        serde_json::json!({
            "open": self.model_picker_is_open(), "mounted": p.mounted(now),
            "animating": p.animating(now), "opacity": pose.opacity, "dy": pose.dy,
            "usage_footer": self.model_menu.has_usage,
        }).to_string()
    }

    /// Repaint while a fold, the provider tab indicator, the list height
    /// transition, or the effort slider moves.
    pub(super) fn model_menu_animating(&self) -> bool {
        let now = Instant::now();
        self.model_picker_is_open()
            && (self
                .model_menu
                .expanded
                .values()
                .any(|(_, at)| at.is_some_and(|at| at.elapsed() < EXPAND))
                || self.model_menu.tab_indicator.animating(now)
                || self.model_menu.list_h.animating(now)
                || self.model_menu.effort.is_animating(now))
    }

    /// Keys while the menu is open, ahead of the search field's own
    /// bindings. True when used.
    pub(super) fn model_menu_key(
        &mut self,
        key: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.model_picker_is_open() {
            return false;
        }
        let m = key.modifiers;
        if m.platform || m.control || m.alt || m.function {
            return false;
        }
        if key.key != "escape" && (key.key == "tab" || self.model_menu.effort_hi.is_some()) {
            let (levels, selected) = self.model_effort_levels();
            let now = Instant::now();
            let reduced = self.reduced();
            let last = levels.len().saturating_sub(1);
            if key.key == "tab" {
                self.model_menu.effort.cancel_drag(now, reduced);
                if self.model_menu.effort_hi.take().is_some() {
                    self.model_menu.effort.set_focused(false, now, reduced);
                    if !levels.is_empty() {
                        let selected = selected.unwrap_or(0);
                        self.model_menu.effort.animate_to_stop(
                            selected,
                            last,
                            1.0,
                            SLIDER_CLICK_RESPONSE,
                            now,
                            reduced,
                        );
                    }
                    self.picker_filter.update(cx, |s, cx| s.focus(window, cx));
                } else if !levels.is_empty() {
                    let selected = selected.unwrap_or(0);
                    self.model_menu.effort_hi = Some(selected);
                    self.model_menu.effort.set_focused(true, now, reduced);
                    window.focus(&self.focus_handle, cx);
                } else {
                    return false;
                }
                if !reduced {
                    self.kick_motion(cx);
                }
                cx.notify();
                return true;
            }
            if let Some(hi) = self.model_menu.effort_hi
                && !levels.is_empty()
            {
                let next = match key.key.as_str() {
                    "left" | "up" => Some(hi.saturating_sub(1)),
                    "right" | "down" => Some((hi + 1).min(last)),
                    "home" => Some(0),
                    "end" => Some(last),
                    "enter" => {
                        let level = levels[hi.min(last)].id.clone();
                        self.model_menu_set_effort(level, cx);
                        None
                    }
                    _ => return false,
                };
                if let Some(next) = next {
                    self.model_menu.effort_hi = Some(next);
                    self.model_menu.effort.animate_to_stop(
                        next,
                        last,
                        1.0,
                        SLIDER_KEY_RESPONSE,
                        now,
                        reduced,
                    );
                    if !reduced {
                        self.kick_motion(cx);
                    }
                }
                cx.notify();
                return true;
            }
        }
        let on = self.model_menu.nav.get(self.model_menu.hi).cloned();
        match key.key.as_str() {
            "up" | "down" => {
                let n = self.model_menu.nav.len();
                if n > 0 {
                    let hi = self.model_menu.hi.min(n - 1);
                    self.model_menu.hi = if key.key == "up" {
                        hi.saturating_sub(1)
                    } else {
                        (hi + 1).min(n - 1)
                    };
                    self.model_menu.reveal = Some(false);
                    cx.notify();
                }
                true
            }
            "enter" => {
                // Input changes can precede the new list's first paint.
                let query = self.picker_filter.read(cx).value().trim().to_lowercase();
                if query == self.model_menu.query && let Some(nav) = on {
                    self.model_menu_activate(nav, window, cx);
                }
                true
            }
            // When search is empty, Left/Right steps cleanly through provider tabs.
            "left" | "right" => {
                if !self.model_menu.query.is_empty() || self.model_menu.tabs.len() <= 1 {
                    return false;
                }
                let cur = self
                    .model_menu
                    .active_tab
                    .as_ref()
                    .and_then(|t| self.model_menu.tabs.iter().position(|x| x == t))
                    .unwrap_or(0);
                let last = self.model_menu.tabs.len().saturating_sub(1);
                let next = if key.key == "left" {
                    cur.saturating_sub(1)
                } else {
                    (cur + 1).min(last)
                };
                if next != cur {
                    let tab = self.model_menu.tabs[next].clone();
                    self.model_menu_select_tab(tab, next, false, cx);
                }
                true
            }
            "escape" => {
                self.menus_cut = true;
                self.set_picker(None, cx);
                self.composer.update(cx, |s, cx| s.focus(window, cx));
                true
            }
            _ => false,
        }
    }

    fn model_menu_activate(&mut self, nav: Nav, window: &mut Window, cx: &mut Context<Self>) {
        match nav {
            Nav::Model(id) => self.model_menu_pick(id, window, cx),
            Nav::Agent(choice) => self.model_menu_choose_acp(choice, window, cx),
            Nav::Connect => self.open_model_accounts(cx),
            Nav::Fold(key) => self.model_menu_toggle(key, false, cx),
        }
    }

    fn model_menu_pick(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.picker_filter.read(cx).value().trim().to_lowercase();
        if !self.model_picker_is_open() || query != self.model_menu.query
            || (query.is_empty() && matches!(self.model_menu.active_tab, Some(ProviderTab::Agent(_)))) {
            return;
        }
        if self.selected_harness_is_external() {
            // Browsing native providers never switches agents. Only a real model
            // row can return a draft or teammate DM to its native harness.
            let native = self.model_menu_native_harness();
            if (self.current_chat.is_some() && self.active_bot().is_none())
                || !self.harnesses.iter().any(|h| h.id == native && h.installed && !h.external)
                || self.models.get(&native).and_then(|list| list.get(&id)).is_none()
            {
                return;
            }
            if self.active_bot().is_some() {
                self.switch_teammate_model(native, id, String::new(), window, cx);
                return;
            }
            self.select_harness(native, cx);
        }
        let now = Instant::now();
        let reduced = self.reduced();
        self.model_menu.effort.cancel_drag(now, reduced);
        if self.model_menu.effort_hi.take().is_some() {
            self.model_menu.effort.set_focused(false, now, reduced);
            self.picker_filter.update(cx, |s, cx| s.focus(window, cx));
            if !reduced {
                self.kick_motion(cx);
            }
            cx.notify();
        }
        if id == self.selected_model {
            return;
        }
        let harness = self.selected_harness.clone();
        if !harness.is_empty() {
            let recent = self
                .state
                .ui_settings
                .recent_models
                .entry(harness)
                .or_default();
            if model_menu::push_recent(recent, &id) {
                self.model_menu.rehighlight = Some(id.clone());
                self.state.save_settings();
            }
        }
        self.select_model(id, None, cx);
    }

    fn model_effort_levels(&self) -> (Vec<EffortStop>, Option<usize>) {
        if self.demo_model_loader { return (Vec::new(), None); }
        let agent_tab = match self.model_menu.active_tab.as_ref() {
            Some(ProviderTab::Agent(id)) => Some(id),
            _ => None,
        };
        let (choices, provider_current) = if self.selected_harness_is_external() {
            if self.model_menu.query.is_empty() && agent_tab != Some(&self.selected_harness) {
                return (Vec::new(), None);
            }
            self.acp_effort_stops()
        } else {
            if agent_tab.is_some() {
                return (Vec::new(), None);
            }
            let choices = effort_choices(self.models.get(&self.selected_harness)
                .map_or(&[][..], |list| list.levels(&self.selected_model)))
                .into_iter().map(|level| EffortStop { id: level.into(), label: effort_label(level) })
                .collect();
            (choices, Some(String::new()))
        };
        let selected = if self.selected_effort.is_empty() {
            provider_current.as_deref()
        } else {
            Some(self.selected_effort.as_str())
        }.and_then(|id| choices.iter().position(|choice| choice.id == id))
            .or_else(|| (!self.selected_harness_is_external() && !choices.is_empty()).then_some(0));
        (choices, selected)
    }

    fn model_effort_binding(&self, stops: &[EffortStop]) -> EffortBinding {
        EffortBinding {
            surface: self.model_menu.surface,
            chat: self.current_chat.clone(),
            harness: self.selected_harness.clone(),
            model: self.selected_model.clone(),
            stops: stops.iter().map(|stop| stop.id.clone()).collect(),
        }
    }

    fn effort_binding_is_live(&self, binding: &EffortBinding) -> bool {
        self.model_picker_is_open() && !self.external_model_save_pending()
            && self.model_menu.effort_binding.as_ref() == Some(binding)
            && self.current_chat == binding.chat && self.selected_harness == binding.harness
            && self.selected_model == binding.model
    }

    fn model_menu_clear_effort_focus(&mut self) {
        self.model_menu.effort_hi = None;
        self.model_menu.effort_binding = None;
        self.model_menu.effort.reset();
    }

    fn model_menu_set_effort(&mut self, level: String, cx: &mut Context<Self>) {
        let (stops, _) = self.model_effort_levels();
        let binding = self.model_effort_binding(&stops);
        if !self.effort_binding_is_live(&binding) || self.selected_effort == level
            || !stops.iter().any(|stop| stop.id == level)
        {
            return;
        }
        if self.selected_harness_is_external() {
            self.commit_acp_effort(level, cx);
        } else {
            self.select_model(self.selected_model.clone(), Some(level), cx);
        }
    }

    fn render_model_effort_footer(
        &self,
        levels: &[EffortStop],
        selected: Option<usize>,
        now: Instant,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let last = levels.len().saturating_sub(1);
        let focus = self.model_menu.effort_hi;
        let drag = self.model_menu.effort.drag_stop();
        let stop = drag.or(focus).or(selected).map(|stop| stop.min(last));
        let title = stop.map_or_else(|| "Not set".to_owned(), |stop| levels[stop].label.clone());
        let start = levels[0].label.clone();
        let end = levels[last].label.clone();
        let pending_key = drag.is_none() && focus.is_some() && stop != selected;
        let dragging = self.model_menu.effort.is_dragging();
        let active_badge = dragging || focus.is_some();
        let paint_state = EffortPaintState {
            has_thumb: stop.is_some(),
            pos: self.model_menu.effort.pos,
            hover_stop: self.model_menu.effort.hover_stop,
            hover_t: self.model_menu.effort.hover_anim.sample(now),
            press_t: self.model_menu.effort.press_anim.sample(now),
            focus_t: self.model_menu.effort.focus_anim.sample(now),
            dragging,
        };
        let binding = self.model_effort_binding(levels);
        let pointer_binding = binding.clone();
        let a11y_value = selected.map_or_else(|| "Not set".to_owned(), |i| levels[i].label.clone());
        let levels: Vec<String> = levels.iter().map(|level| level.id.clone()).collect();
        let up_level = levels[selected.map_or(0, |i| (i + 1).min(last))].clone();
        let down_level = levels[selected.map_or(last, |i| i.saturating_sub(1))].clone();
        let weak = cx.entity().downgrade();
        let rail = canvas(
            |bounds, w, _| w.insert_hitbox(bounds, gpui::HitboxBehavior::Normal),
            move |bounds, hitbox, w, _| {
                let rail = EffortRail::new(bounds, levels.len());
                rail.paint(bounds, bounds.center().y, paint_state, t, w);
                w.set_cursor_style(
                    if paint_state.dragging {
                        CursorStyle::ClosedHand
                    } else {
                        CursorStyle::PointingHand
                    },
                    &hitbox,
                );

                // Pointer down: grab thumb 1:1 with grab offset, or glide cleanly to clicked stop.
                let down = weak.clone();
                let down_binding = pointer_binding.clone();
                let down_hb = hitbox.clone();
                w.on_mouse_event(move |e: &MouseDownEvent, phase, w, cx| {
                    if phase == DispatchPhase::Bubble
                        && e.button == MouseButton::Left
                        && down_hb.is_hovered(w)
                    {
                        let _ = down.update(cx, |this, cx| {
                            if this.effort_binding_is_live(&down_binding) {
                                let now = Instant::now();
                                let reduced = this.reduced();
                                this.model_menu
                                    .effort
                                    .begin_pointer(rail, e.position.x, now, reduced);
                                if !reduced {
                                    this.kick_motion(cx);
                                }
                                cx.notify();
                            }
                        });
                    }
                });

                // Pointer move: 1:1 continuous tracking during drag, or stop hover preview at rest.
                let moved = weak.clone();
                let move_hb = hitbox.clone();
                let move_levels = levels.clone();
                let move_binding = pointer_binding.clone();
                w.on_mouse_event(move |e: &MouseMoveEvent, phase, w, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    let hovered = move_hb.is_hovered(w);
                    let _ = moved.update(cx, |this, cx| {
                        if !this.effort_binding_is_live(&move_binding) {
                            return;
                        }
                        let now = Instant::now();
                        let reduced = this.reduced();
                        if this.model_menu.effort.is_dragging() {
                            if e.pressed_button == Some(MouseButton::Left) {
                                if this.model_menu.effort.move_pointer(
                                    rail,
                                    e.position.x,
                                    now,
                                    reduced,
                                ) {
                                    cx.notify();
                                }
                            } else if let Some(stop) = this.model_menu.effort.end_pointer(
                                rail,
                                e.position.x,
                                now,
                                reduced,
                            ) {
                                if let Some(hi) = &mut this.model_menu.effort_hi {
                                    *hi = stop;
                                }
                                this.model_menu_set_effort(move_levels[stop].clone(), cx);
                                if !reduced {
                                    this.kick_motion(cx);
                                }
                                cx.notify();
                            }
                        } else {
                            let next_hover = hovered.then(|| rail.nearest(e.position.x));
                            if next_hover != this.model_menu.effort.hover_stop {
                                this.model_menu.effort.set_hover(next_hover, now, reduced);
                                if !reduced {
                                    this.kick_motion(cx);
                                }
                                cx.notify();
                            }
                        }
                    });
                });

                // Pointer up: velocity-seeded spring settle and commit.
                let up_hb = hitbox;
                let up_binding = pointer_binding.clone();
                w.on_mouse_event(move |e: &MouseUpEvent, phase, w, cx| {
                    if phase != DispatchPhase::Capture || e.button != MouseButton::Left {
                        return;
                    }
                    let hovered = up_hb.is_hovered(w);
                    let _ = weak.update(cx, |this, cx| {
                        if !this.effort_binding_is_live(&up_binding) {
                            return;
                        }
                        let now = Instant::now();
                        let reduced = this.reduced();
                        if let Some(stop) =
                            this.model_menu
                                .effort
                                .end_pointer(rail, e.position.x, now, reduced)
                        {
                            let next_hover = hovered.then(|| rail.nearest(e.position.x));
                            this.model_menu.effort.set_hover(next_hover, now, reduced);
                            if let Some(hi) = &mut this.model_menu.effort_hi {
                                *hi = stop;
                            }
                            this.model_menu_set_effort(levels[stop].clone(), cx);
                            if !reduced {
                                this.kick_motion(cx);
                            }
                            cx.notify();
                        }
                    });
                });
            },
        )
        .w_full()
        .h(zpx(28.));
        let down_binding = binding.clone();
        let increment = cx.entity().downgrade();
        let decrement = increment.clone();
        div()
            .id("model-thinking-effort")
            .role(gpui::Role::Slider)
            .aria_label("Thinking effort")
            .aria_value(a11y_value)
            .aria_min_numeric_value(0.)
            .aria_max_numeric_value(last as f64)
            .aria_numeric_value_step(1.)
            .when_some(selected, |slider, i| slider.aria_numeric_value(i as f64))
            .on_a11y_action(gpui::AccessibleAction::Increment, move |_, _, cx| {
                let _ = increment.update(cx, |this, cx| {
                    if this.effort_binding_is_live(&binding) {
                        this.model_menu_set_effort(up_level.clone(), cx);
                    }
                });
            })
            .on_a11y_action(gpui::AccessibleAction::Decrement, move |_, _, cx| {
                let _ = decrement.update(cx, |this, cx| {
                    if this.effort_binding_is_live(&down_binding) {
                        this.model_menu_set_effort(down_level.clone(), cx);
                    }
                });
            })
            .flex_none()
            .px(zpx(PAD_X))
            .pt(zpx(10.))
            .pb(zpx(9.))
            .flex()
            .flex_col()
            .gap(zpx(2.))
            .t_caption()
            .border_t_1()
            .border_color(c(t.border).opacity(0.75))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(zpx(8.))
                    .child(
                        div()
                            .flex_none()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(c(t.text_muted))
                            .child("Thinking effort"),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .relative()
                            .min_w_0()
                            .h(zpx(18.))
                            .px(zpx(5.))
                            .mr(zpx(-5.))
                            .flex()
                            .items_center()
                            .overflow_hidden()
                            .rounded(zpx(4.))
                            .when(active_badge, |d| d.bg(c(t.hover)))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(c(t.text))
                            .child(
                                // Flow sizer holds the readout's width for the active label.
                                div()
                                    .opacity(0.)
                                    .whitespace_nowrap()
                                    .child(title.clone()),
                            )
                            .map(|d| {
                                let layer = |text: String| {
                                    div()
                                        .absolute()
                                        .left_0()
                                        .right_0()
                                        .h_full()
                                        .px(zpx(5.))
                                        .flex()
                                        .items_center()
                                        .justify_end()
                                        .whitespace_nowrap()
                                        .child(text)
                                };
                                if let Some((prev, p, dir)) = self.model_menu.effort.label_roll(now)
                                {
                                    d.child(
                                        layer(prev.to_string())
                                            .top(zpx(-dir * SLIDER_LABEL_TRAVEL * p))
                                            .opacity((1.0 - p * 1.6).max(0.0)),
                                    )
                                    .child(
                                        layer(title)
                                            .top(zpx(dir * SLIDER_LABEL_TRAVEL * (1.0 - p)))
                                            .opacity(p),
                                    )
                                } else {
                                    d.child(layer(title).top_0())
                                }
                            }),
                    ),
            )
            .child(rail)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(zpx(8.))
                    .child(
                        div()
                            .flex_none()
                            .text_color(c(if stop == Some(0) {
                                t.text_muted
                            } else {
                                t.text_faint
                            }))
                            .child(start),
                    )
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .justify_center()
                            .text_color(c(t.text_muted))
                            .when(pending_key, |d| d.child("Enter to apply")),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_color(c(if stop == Some(last) {
                                t.text_muted
                            } else {
                                t.text_faint
                            }))
                            .when(last > 0, |d| d.child(end)),
                    ),
            )
            .into_any_element()
    }

    /// New rows are usable immediately; only pointer changes move the indicator.
    fn model_menu_select_tab(
        &mut self, tab: ProviderTab, ix: usize, pointer: bool, cx: &mut Context<Self>,
    ) {
        if !self.model_picker_is_open() || self.model_menu.active_tab.as_ref() == Some(&tab) {
            return;
        }
        let now = Instant::now();
        let reduced = self.reduced() || !pointer;
        if reduced {
            // Lay out this tab at its own height on the first frame.
            self.model_menu.list_h_seeded = false;
        }
        self.model_menu.active_tab = Some(tab.clone());
        self.model_menu.nav.clear();
        self.model_menu.spans.clear();
        self.model_menu.effort_hi = None;
        self.model_menu.effort.set_focused(false, now, reduced);
        self.model_menu.effort.cancel_drag(now, reduced);
        self.model_menu
            .tab_indicator
            .set(ix as f32, TAB_SLIDE_DUR, now, reduced);
        self.model_menu.hi = 0;
        self.model_menu.reveal = Some(false);
        self.model_menu.scroll.set_offset(point(px(0.), px(0.)));
        self.model_menu_reveal_tab(ix);
        if let ProviderTab::Agent(id) = tab {
            self.model_menu_load_acp(id, None, false, cx);
        }
        if !reduced {
            self.kick_motion(cx);
        }
        cx.notify();
    }

    fn model_menu_reveal_tab(&self, ix: usize) {
        // Keep the selected tab in view when the tab strip overflows horizontally.
        let view_w = f32::from(self.model_menu.tab_scroll.bounds().size.width);
        if view_w > 0. {
            let pitch = f32::from(zpx(TAB_W + TAB_GAP));
            let tab_w = f32::from(zpx(TAB_W));
            let tab_left = ix as f32 * pitch;
            let cur_x = -f32::from(self.model_menu.tab_scroll.offset().x);
            let next_x = if tab_left < cur_x {
                tab_left
            } else if tab_left + tab_w > cur_x + view_w {
                tab_left + tab_w - view_w
            } else {
                cur_x
            };
            self.model_menu
                .tab_scroll
                .set_offset(point(px(-next_x.max(0.)), px(0.)));
        }
    }

    /// Local Debug-only check using the exact mounted provider logo action.
    #[cfg(debug_assertions)]
    pub(in crate::view) fn dev_acp_models(&mut self, arg: &str, window: &mut Window, cx: &mut Context<Self>) -> String {
        let browsing_dm = self.active_bot().is_some()
            && self.model_menu.tabs.contains(&ProviderTab::Agent(arg.to_owned()));
        if !self.model_picker_is_open() || (!arg.is_empty() && self.current_chat.is_some() && !browsing_dm) {
            return "error: open the model picker; tests only change New Session search".into();
        }
        if arg.is_empty() {
            let active = match self.model_menu.active_tab.as_ref() {
                Some(ProviderTab::Agent(id)) => Some(id.as_str()),
                _ => None,
            };
            let bound = self.current_chat.as_deref().filter(|_| active == Some(self.selected_harness.as_str()));
            let mut result = self.model_menu.acp.debug_observation(active, bound);
            result["agent_tabs"] = serde_json::json!(self.model_menu.tabs.iter().filter_map(|tab| match tab {
                ProviderTab::Agent(id) => Some(id),
                _ => None,
            }).collect::<Vec<_>>());
            let query = &self.model_menu.query;
            let mut sources = std::collections::BTreeMap::new();
            for item in &self.model_menu.nav {
                if let Nav::Agent(acp::Choice::Model { harness, .. }) = item {
                    *sources.entry(harness.as_str()).or_insert(0usize) += 1;
                }
            }
            result["searching"] = serde_json::json!(!query.is_empty());
            result["native_matches"] = serde_json::json!(
                self.model_menu.nav.iter().filter(|n| matches!(n, Nav::Model(_))).count()
            );
            result["agent_matches"] = serde_json::json!(sources);
            result["selected_harness"] = serde_json::json!(self.selected_harness);
            result["selected_visible"] = serde_json::json!(
                self.model_menu.nav.iter().any(|n| match n {
                    Nav::Model(id) => !self.selected_harness_is_external() && id == &self.selected_model,
                    Nav::Agent(acp::Choice::Model { harness, id }) => harness == &self.selected_harness && id == &self.selected_model,
                    _ => false,
                })
            );
            let (levels, selected) = self.model_effort_levels();
            result["slider_mounted"] = serde_json::json!(self.model_menu.effort_binding.is_some());
            result["slider_stops"] = serde_json::json!(levels.len());
            result["slider_selected"] = serde_json::json!(selected);
            result["slider_focus"] = serde_json::json!(self.model_menu.effort_hi);
            result["selected_model_present"] = serde_json::json!(!self.selected_model.is_empty() && self.selected_model != "agent-default");
            result["selected_effort_present"] = serde_json::json!(!self.selected_effort.is_empty());
            return result.to_string();
        }
        if let Some(arg) = arg.strip_prefix("choose ") {
            let Some((harness, id)) = arg.split_once('/') else {
                return "error: choose requires an exact mounted agent/model".into();
            };
            let target = Nav::Agent(acp::Choice::Model { harness: harness.into(), id: id.into() });
            if !self.model_menu.nav.contains(&target) {
                return "error: no matching mounted model".into();
            }
            self.model_menu_activate(target, window, cx);
            return "ok".into();
        }
        if let Some(id) = arg.strip_prefix("effort ") {
            let (levels, _) = self.model_effort_levels();
            if !self.selected_harness_is_external() || !self.effort_binding_is_live(&self.model_effort_binding(&levels))
                || !levels.iter().any(|level| level.id == id)
            {
                return "error: no matching installed ACP slider stop".into();
            }
            self.model_menu_set_effort(id.to_owned(), cx);
            return "ok".into();
        }
        if arg == "search" || arg.starts_with("search ") {
            let query = arg.strip_prefix("search").unwrap_or_default().trim();
            self.picker_filter.update(cx, |input, cx| input.set_value(query, window, cx));
            // GPUI set_value deliberately suppresses InputEvent::Change.
            // Match the real typing subscriber; rows still render normally.
            self.model_menu_search_acp(cx);
            cx.notify();
            return "ok".into();
        }
        let tab = ProviderTab::Agent(arg.to_owned());
        let Some(ix) = self.model_menu.tabs.iter().position(|visible| visible == &tab) else {
            return "error: no mounted installed agent tab".into();
        };
        self.model_menu_select_tab(tab, ix, true, cx);
        "ok".into()
    }

    /// Open or fold older versions; a reversal mid-way starts from where it is.
    fn model_menu_toggle(&mut self, key: String, animate: bool, cx: &mut Context<Self>) {
        let now = Instant::now();
        let reduced = self.reduced();
        let was = self.model_menu.expanded.get(&key).copied();
        let open = !was.is_some_and(|(open, _)| open);
        let at = if reduced || !animate {
            None
        } else {
            let amount = fold_amount(was.as_ref(), now, false);
            let done = unit(if open { amount } else { 1. - amount });
            Some(now.checked_sub(EXPAND.mul_f32(done * 0.999)).unwrap_or(now))
        };
        self.model_menu.expanded.insert(key, (open, at));
        if at.is_some() {
            self.kick_motion(cx);
        }
        cx.notify();
    }

    fn model_menu_hover(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix != usize::MAX && self.model_menu.hi != ix {
            self.model_menu.hi = ix;
            cx.notify();
        }
    }

    /// The search box and the list, for [`Self::render_picker_menu`]. Also
    /// returns the popover's width.
    pub(super) fn render_model_menu(
        &mut self,
        mut items: Vec<AnyElement>,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> (Vec<AnyElement>, f32) {
        let harness = self.model_menu_native_harness();
        let show_native = self.current_chat.is_none() || self.active_bot().is_some() || !self.selected_harness_is_external();
        let models = if self.demo_model_loader || !show_native {
            None
        } else {
            self.models.get(&harness).cloned()
        };
        let list = models
            .as_ref()
            .map(|l| l.models.clone())
            .unwrap_or_default();
        let recent_ids: &[String] = self
            .state
            .ui_settings
            .recent_models
            .get(&harness)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let width = if let Some(w) = self.model_menu.pinned_width {
            w
        } else {
            let w = menu_width(&list, recent_ids);
            if !list.is_empty() {
                self.model_menu.pinned_width = Some(w);
            }
            w
        };
        let query = self.picker_filter.read(cx).value().trim().to_lowercase();
        let previous_search_pick = (!query.is_empty() && query == self.model_menu.query)
            .then(|| self.model_menu.nav.get(self.model_menu.hi).cloned()).flatten();
        if query != self.model_menu.query {
            self.model_menu.query = query.clone();
            self.model_menu.hi = 0;
            self.model_menu.reveal = Some(false);
            self.model_menu.scroll.set_offset(point(px(0.), px(0.)));
        }
        let (levels, selected_effort) = self.model_effort_levels();
        let binding = (!levels.is_empty()).then(|| self.model_effort_binding(&levels));
        if self.model_menu.effort_binding != binding {
            if self.selected_harness_is_external()
                || self.model_menu.effort_binding.as_ref().is_some_and(|prev| prev.harness != self.selected_harness)
                || binding.is_none()
            {
                self.model_menu_clear_effort_focus();
            }
            self.model_menu.effort_binding = binding;
        }
        // One global search box, independent of the browsed tab.
        let mut search = vec![self.picker_search_box(Icon::Search, t)];
        search.append(&mut items);
        let mut items = search;
        let reduced = self.reduced();

        let now = Instant::now();
        let current = if self.selected_harness_is_external() { String::new() } else { self.selected_model.clone() };
        let current_ix = list.iter().position(|m| m.id == current);
        let mut lines: Vec<AnyElement> = Vec::new();
        let mut nav: Vec<Nav> = Vec::new();
        let mut spans: Vec<(f32, f32)> = Vec::new();
        // The list's own top padding, so nothing sits flush under the search.
        let z = |v: f32| f32::from(zpx(v));
        let mut y = z(LIST_PAD);
        let hi = if self.model_menu.effort_hi.is_some() {
            usize::MAX
        } else {
            self.model_menu.hi
        };
        let gap = |h: f32| div().flex_none().h(zpx(h)).into_any_element();
        let family_divider = || {
            div()
                .flex_none()
                .h(zpx(FAMILY_GAP))
                .px(zpx(PAD_X))
                .flex()
                .items_center()
                .child(div().w_full().h(px(1.)).bg(c(t.border).opacity(0.45)))
                .into_any_element()
        };
        // Search results provider header: logo + provider name + tabular count.
        let search_provider_head = |name: String, count: usize, agent: Option<Icon>| {
            let logo = agent.map_or_else(
                || provider_mark(&name, 13., c(t.text_muted), t),
                |icon| icon.el(zpx(13.)).text_color(c(t.text_muted)).into_any_element(),
            );
            div()
                .flex_none()
                .h(zpx(PROV_H))
                .pl(zpx(PAD_X))
                .pr(zpx(PAD_R))
                .flex()
                .flex_row()
                .items_center()
                .gap(zpx(6.))
                .rounded(crate::style::r_sm())
                .t_small()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(c(t.text_muted))
                .child(logo)
                .child(div().flex_none().whitespace_nowrap().child(name))
                .child(div().flex_1().min_w(zpx(8.)))
                .child(
                    div()
                        .flex_none()
                        .font_features(gpui::FontFeatures(std::sync::Arc::new(vec![(
                            "tnum".into(),
                            1,
                        )])))
                        .text_size(zpx(10.5))
                        .font_weight(gpui::FontWeight::NORMAL)
                        .text_color(c(t.text_faint))
                        .child(count.to_string()),
                )
        };
        let row = |key: &str, m: &ModelOption, ix: usize, older: bool, cx: &mut Context<Self>| {
            let prov = (key == "recent").then(|| model_menu::display_provider_of(m)).flatten();
            model_picker_row(key, m, &Nav::Model(m.id.clone()), m.id == current, prov, older, ix, hi, true, t, None, cx)
        };
        // The provider's last line: "Show N older" / "Hide older", on the
        // model rows' geometry, 12 px faint, with a small trailing chevron.
        let older_toggle =
            |key: String, n: usize, open: bool, amount: f32, ix: usize, cx: &mut Context<Self>| {
                let k = key.clone();
                div()
                    .id(ElementId::Name(format!("model-fold-{key}").into()))
                    .flex_none()
                    .h(zpx(ROW_H))
                    .pl(zpx(PAD_X))
                    .pr(zpx(PAD_R))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .rounded(crate::style::r_sm())
                    .t_small()
                    .text_color(c(if ix == hi { t.text_muted } else { t.text_faint }))
                    .cursor_pointer()
                    .when(ix == hi, |d| d.bg(c(t.hover)))
                    .child(div().w(zpx(14.)).flex_none())
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(zpx(4.))
                            .child(
                                div()
                                    .flex_none()
                                    .whitespace_nowrap()
                                    .child(model_menu::older_label(n, open)),
                            )
                            .child(
                                div().flex_none().flex().items_center().child(
                                    Icon::ChevronDown
                                        .el(zpx(10.))
                                        .with_transformation(older_turn(amount)),
                                ),
                            ),
                    )
                    .on_mouse_move(cx.listener(move |this, _: &gpui::MouseMoveEvent, _, cx| {
                        this.model_menu_hover(ix, cx)
                    }))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.model_menu_toggle(k.clone(), true, cx)
                    }))
                    .into_any_element()
            };
        // Clips a fold's body to its share of `full` (unscaled px).
        let fold_body = |full: f32, amount: f32, children: Vec<AnyElement>| {
            div()
                .flex_none()
                .overflow_hidden()
                .when(amount < 1., |d| d.h(zpx(full * amount)).opacity(amount))
                .child(div().flex().flex_col().children(children))
                .into_any_element()
        };

        if query.is_empty() {
            let recent: Vec<usize> = self
                .state
                .ui_settings
                .recent_models
                .get(&harness)
                .into_iter()
                .flatten()
                .filter_map(|id| list.iter().position(|m| &m.id == id))
                .take(model_menu::RECENT_MAX)
                .collect();
            let sections = model_menu::sections(&list);

            // Build the provider tab order: Recent (clock) first when non-empty, then each provider.
            let mut tabs: Vec<ProviderTab> = Vec::with_capacity(sections.len() + 1);
            if !recent.is_empty() {
                tabs.push(ProviderTab::Recent);
            }
            for s in &sections {
                tabs.push(ProviderTab::Provider(s.provider.clone()));
            }
            if tabs.is_empty() && show_native {
                tabs.push(ProviderTab::NativeSetup);
            }
            tabs.extend(self.picker_agent_tabs());

            if self.model_menu.fresh {
                // Open directly on the current model's provider tab (or Recent / first tab).
                let bound_agent = ProviderTab::Agent(self.selected_harness.clone());
                let initial_tab = tabs.contains(&bound_agent).then_some(bound_agent)
                    .or_else(|| current_ix.and_then(|ci| sections.iter().find(|s| s.contains(ci)))
                        .map(|s| ProviderTab::Provider(s.provider.clone())))
                    .or_else(|| tabs.first().cloned());
                self.model_menu.active_tab = initial_tab;
                for s in &sections {
                    let older_current = current_ix.is_some_and(|i| s.older.contains(&i));
                    self.model_menu
                        .expanded
                        .insert(older_key(&s.provider), (older_current, None));
                }
                if let Some(ix) = self
                    .model_menu
                    .active_tab
                    .as_ref()
                    .and_then(|active| tabs.iter().position(|x| x == active))
                {
                    self.model_menu
                        .tab_indicator
                        .set(ix as f32, Duration::ZERO, now, true);
                }
            }

            // Ensure active_tab always resolves to a valid tab (e.g., if recent changed).
            let active_ix = self
                .model_menu
                .active_tab
                .as_ref()
                .and_then(|active| tabs.iter().position(|x| x == active))
                .unwrap_or(0);
            let active_tab = tabs.get(active_ix).cloned();
            if self.model_menu.active_tab != active_tab {
                self.model_menu.active_tab = active_tab.clone();
            }
            // If tabs shifted (e.g. Recent tab appeared after first pick) while indicator is idle, sync it.
            if !self.model_menu.tab_indicator.animating(now)
                && (self.model_menu.tab_indicator.target - active_ix as f32).abs() > 0.001
            {
                self.model_menu
                    .tab_indicator
                    .set(active_ix as f32, Duration::ZERO, now, true);
            }
            self.model_menu.tabs = tabs.clone();
            if matches!(active_tab, Some(ProviderTab::Agent(_))) && query.is_empty() {
                self.model_menu_reveal_tab(active_ix);
            }

            // Render the horizontal provider logo tab strip pinned directly under the search bar.
            if !tabs.is_empty() && query.is_empty() {
                let slide_pos = self.model_menu.tab_indicator.sample(now);
                let pill_left = zpx(slide_pos * (TAB_W + TAB_GAP));
                let tab_buttons: Vec<AnyElement> = tabs
                    .iter()
                    .enumerate()
                    .map(|(ti, tab)| {
                        let is_active = ti == active_ix;
                        let icon_color = c(if is_active { t.text } else { t.text_muted });
                        let (id_str, tip_text, glyph) = match tab {
                            ProviderTab::Recent => (
                                "model-tab-recent".to_string(),
                                format!("Recent · {}", recent.len()),
                                Icon::History
                                    .el(zpx(15.))
                                    .text_color(icon_color)
                                    .into_any_element(),
                            ),
                            ProviderTab::Provider(name) => {
                                let count = sections
                                    .iter()
                                    .find(|s| &s.provider == name)
                                    .map_or(0, model_menu::Section::count);
                                (
                                    format!("model-tab-prov-{name}"),
                                    format!("{name} · {count}"),
                                    provider_mark(name, 15., icon_color, t),
                                )
                            }
                            ProviderTab::NativeSetup => (
                                "model-tab-native-setup".into(), "Model providers".into(),
                                Icon::LogoKeel.el(zpx(15.)).text_color(icon_color).into_any_element(),
                            ),
                            ProviderTab::Agent(id) => (
                                format!("model-tab-agent-{id}"),
                                crate::composer::external_agent_setup(id).map_or(id.as_str(), |(name, _)| name).to_owned(),
                                Icon::harness(id).el(zpx(15.)).text_color(icon_color).into_any_element(),
                            ),
                        };
                        let accessible_label = tip_text.clone();
                        let tab_click = tab.clone();
                        div()
                            .id(ElementId::Name(id_str.into()))
                            .role(gpui::Role::Button)
                            .aria_label(accessible_label)
                            .aria_selected(is_active)
                            .flex_none()
                            .w(zpx(TAB_W))
                            .h(zpx(TAB_H))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(crate::style::r_md())
                            .cursor_pointer()
                            .when(!is_active, |d| {
                                d.hover(|h| h.bg(c(t.hover).opacity(0.85)).text_color(c(t.text)))
                            })
                            .active(|a| a.opacity(crate::style::PRESS_OPACITY))
                            .child(glyph)
                            .keel_tooltip(move |_, cx| {
                                cx.new(|_| Tip::new(tip_text.clone(), t)).into()
                            })
                            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                                this.model_menu_select_tab(tab_click.clone(), ti, !event.is_keyboard(), cx);
                            }))
                            .into_any_element()
                    })
                    .collect();

                items.push(
                    div()
                        .flex_none()
                        .px(zpx(PAD_X))
                        .py(zpx(6.))
                        .border_b_1()
                        .border_color(c(t.border).opacity(0.65))
                        .child(
                            div()
                                .id("model-provider-tabs")
                                .track_scroll(&self.model_menu.tab_scroll)
                                .w_full()
                                .overflow_x_scroll()
                                .child(
                                    div()
                                        .relative()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(zpx(TAB_GAP))
                                        // Smooth sliding active tab highlight pill.
                                        .child(
                                            div()
                                                .absolute()
                                                .top_0()
                                                .left(pill_left)
                                                .w(zpx(TAB_W))
                                                .h(zpx(TAB_H))
                                                .rounded(crate::style::r_md())
                                                .bg(c(t.selected))
                                                .border_1()
                                                .border_color(c(t.border).opacity(0.65)),
                                        )
                                        .children(tab_buttons),
                                ),
                        )
                        .into_any_element(),
                );
            }

            // Populate the list for whichever tab is active.
            let mut fold_animating = false;
            let mut visual_y = y;
            match active_tab {
                Some(ProviderTab::Recent) => {
                    for i in recent {
                        let ix = nav.len();
                        lines.push(row("recent", &list[i], ix, false, cx));
                        nav.push(Nav::Model(list[i].id.clone()));
                        spans.push((y, z(ROW_H)));
                        y += z(ROW_H);
                        visual_y += z(ROW_H);
                    }
                }
                Some(ProviderTab::Provider(ref prov_name)) => {
                    if let Some(s) = sections.into_iter().find(|s| &s.provider == prov_name) {
                        // Family order, newest first; sleek hairline divider between families.
                        for (i, family_break) in s.listed() {
                            if family_break {
                                lines.push(family_divider());
                                y += z(FAMILY_GAP);
                                visual_y += z(FAMILY_GAP);
                            }
                            let ix = nav.len();
                            lines.push(row("list", &list[i], ix, false, cx));
                            nav.push(Nav::Model(list[i].id.clone()));
                            spans.push((y, z(ROW_H)));
                            y += z(ROW_H);
                            visual_y += z(ROW_H);
                        }
                        if !s.older.is_empty() {
                            let okey = older_key(&s.provider);
                            let ostate = self.model_menu.expanded.get(&okey).copied();
                            let oopen = ostate.is_some_and(|(open, _)| open);
                            let oamount = fold_amount(ostate.as_ref(), now, reduced);
                            if ostate.is_some_and(|(_, at)| at.is_some_and(|at| at.elapsed() < EXPAND)) {
                                fold_animating = true;
                            }
                            if oamount > 0. {
                                let mut older = Vec::new();
                                for &i in &s.older {
                                    let ix = if oopen {
                                        let ix = nav.len();
                                        nav.push(Nav::Model(list[i].id.clone()));
                                        spans.push((y, z(ROW_H)));
                                        y += z(ROW_H);
                                        ix
                                    } else {
                                        usize::MAX
                                    };
                                    older.push(row("older", &list[i], ix, true, cx));
                                }
                                let ofull = s.older.len() as f32 * ROW_H;
                                lines.push(fold_body(ofull, oamount, older));
                                visual_y += z(ofull * oamount);
                            }
                            let ix = nav.len();
                            nav.push(Nav::Fold(okey.clone()));
                            spans.push((y, z(ROW_H)));
                            y += z(ROW_H);
                            visual_y += z(ROW_H);
                            lines.push(older_toggle(okey, s.older.len(), oopen, oamount, ix, cx));
                        }
                    }
                }
                Some(ProviderTab::Agent(id)) => {
                    for (element, entry) in self.render_acp_model_rows(&id, hi, t, cx) {
                        lines.push(element);
                        if let Some(entry) = entry {
                            nav.push(entry);
                            spans.push((y, z(ROW_H)));
                        }
                        y += z(ROW_H);
                        visual_y += z(ROW_H);
                    }
                }
                Some(ProviderTab::NativeSetup) => {
                    if let Some(err) = self.models_error.get(&harness).cloned() {
                        let retry = harness.clone();
                        lines.push(super::menu_item("model-retry", t, true, false)
                            .text_color(c(t.danger)).child(format!("{err}. Retry"))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.ensure_models(retry.clone(), cx);
                                cx.notify();
                            })).into_any_element());
                        visual_y += z(ROW_H);
                    } else if self.demo_model_loader || self.models_loading.contains(&harness) {
                        let clock = self.clock_epoch.elapsed().as_secs_f32() * 1000.;
                        let skeleton = super::composer_view::model_skeleton(t, clock, reduced);
                        visual_y += z(ROW_H * skeleton.len() as f32);
                        lines.extend(skeleton);
                    } else if harness == "keel" && models.is_some() {
                        lines.push(super::menu_item("model-connect-provider", t, true, false)
                            .child("Connect provider").role(gpui::Role::Button)
                            .focusable().tab_stop(true)
                            .focus_visible(move |s| s.shadow(super::controls::settings_focus_outline(t)))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.open_model_accounts(cx)))
                            .into_any_element());
                        nav.push(Nav::Connect);
                        spans.push((y, z(ROW_H)));
                        visual_y += z(ROW_H);
                    } else {
                        lines.push(super::menu_label("No models reported", t).into_any_element());
                        visual_y += z(ROW_H);
                    }
                }
                None => {}
            }
            let _ = (visual_y, fold_animating);
            // Stash visual height + fold state for the smooth list-height transition below.
            let target_h = (visual_y + z(LIST_PAD)).min(z(LIST_MAX));
            if !self.model_menu.list_h_seeded {
                self.model_menu
                    .list_h
                    .set(target_h, Duration::ZERO, now, true);
                self.model_menu.list_h_seeded = true;
            } else if fold_animating {
                self.model_menu
                    .list_h
                    .set(target_h, Duration::ZERO, now, true);
            } else if (self.model_menu.list_h.target - target_h).abs() > 0.5 {
                let cur_h = self.model_menu.list_h.sample(now);
                let dur = adaptive_height_duration(cur_h, target_h);
                self.model_menu.list_h.set(target_h, dur, now, reduced);
                if !reduced {
                    self.kick_motion(cx);
                }
            }
        } else {
            self.model_menu.tabs.clear();
            let hits = model_menu::search_by_provider(&list, &query);
            let (acp_hits, cold_loading, incomplete) = self.global_acp_hits(&query);
            if hits.is_empty() && acp_hits.is_empty() {
                let label = if cold_loading { "Checking external agent models…" }
                    else if incomplete { "No matches in available models" } else { "No models match" };
                lines.push(model_list_status(label, t));
                y += z(ROW_H);
            }
            // Keep providers distinct even when advertised names/IDs collide.
            type Group = (i32, String, Option<String>, Vec<(ModelOption, Option<String>)>);
            let mut groups: Vec<Group> = hits.into_iter().map(|(provider, hits)| {
                let options: Vec<_> = hits.into_iter().map(|i| (list[i].clone(), None)).collect();
                let best = options.first().and_then(|(m, _)| model_menu::fuzzy_score(&query, &m.name, &m.id)).unwrap_or(0);
                (best, provider, None, options)
            }).collect();
            groups.extend(acp_hits.into_iter().map(|(id, options)| {
                let provider = crate::composer::external_agent_setup(&id).map_or(id.as_str(), |(name, _)| name).to_owned();
                let best = options.first().and_then(|row| model_menu::fuzzy_score(&query, &row.name, &row.id)).unwrap_or(0);
                let options = options.into_iter().map(|row| (row.as_model(), row.context_bound().map(str::to_owned))).collect();
                (best, provider, Some(id), options)
            }));
            groups.sort_by_key(|(score, _, _, _)| std::cmp::Reverse(*score));
            for (pi, (_, provider, agent, options)) in groups.into_iter().enumerate() {
                if pi > 0 {
                    lines.push(gap(GROUP_GAP));
                    y += z(GROUP_GAP);
                }
                lines.push(search_provider_head(provider, options.len(), agent.as_deref().map(Icon::harness)).into_any_element());
                y += z(PROV_H);
                for (m, bound) in options {
                    let ix = nav.len();
                    let entry = if let Some(agent) = &agent {
                        Nav::Agent(acp::Choice::Model { harness: agent.clone(), id: m.id.clone() })
                    } else { Nav::Model(m.id.clone()) };
                    let selected = agent.as_ref().map_or(!self.selected_harness_is_external(), |id| id == &self.selected_harness)
                        && m.id == self.selected_model;
                    let enabled = agent.is_none() || !self.external_model_save_pending();
                    lines.push(model_picker_row("hit", &m, &entry, selected, None, false, ix, hi, enabled, t, bound.as_deref(), cx));
                    if enabled {
                        nav.push(entry);
                        spans.push((y, z(ROW_H)));
                    }
                    y += z(ROW_H);
                }
            }
            let target_h = (y + z(LIST_PAD)).min(z(LIST_MAX));
            if !self.model_menu.list_h_seeded {
                self.model_menu
                    .list_h
                    .set(target_h, Duration::ZERO, now, true);
                self.model_menu.list_h_seeded = true;
            } else if (self.model_menu.list_h.target - target_h).abs() > 0.5 {
                let cur_h = self.model_menu.list_h.sample(now);
                let dur = adaptive_height_duration(cur_h, target_h);
                self.model_menu.list_h.set(target_h, dur, now, reduced);
                if !reduced {
                    self.kick_motion(cx);
                }
            }
        }
        y += z(LIST_PAD);

        let menu = &mut self.model_menu;
        if std::mem::take(&mut menu.fresh) {
            menu.hi = nav
                .iter()
                .position(|n| *n == Nav::Model(current.clone()))
                .unwrap_or(0);
            // Re-render so the highlight shows on the current model.
            cx.notify();
        }
        if let Some(previous) = previous_search_pick
            && let Some(i) = nav.iter().position(|entry| entry == &previous)
            && i != menu.hi
        {
            menu.hi = i;
            menu.reveal = Some(false);
            cx.notify();
        }
        if let Some(model) = menu.rehighlight.take()
            && let Some((i, _)) = nav
                .iter()
                .enumerate()
                .filter(|(_, entry)| matches!(entry, Nav::Model(id) if *id == model))
                .min_by_key(|(i, _)| i.abs_diff(menu.hi))
            && i != menu.hi
        {
            menu.hi = i;
            menu.reveal = Some(false);
            cx.notify();
        }
        menu.hi = menu.hi.min(nav.len().saturating_sub(1));
        menu.nav = nav;
        menu.spans = spans;
        menu.content_h = y;
        if let Some(centre) = menu.reveal {
            let view = f32::from(menu.scroll.bounds().size.height);
            match menu.spans.get(menu.hi).copied() {
                Some((top, h)) if view > 0. => {
                    let at = -f32::from(menu.scroll.offset().y);
                    let max = (menu.content_h - view).max(0.);
                    let next = if centre {
                        top + h / 2. - view / 2.
                    } else if top < at {
                        top
                    } else if top + h > at + view {
                        top + h - view
                    } else {
                        at
                    };
                    menu.scroll
                        .set_offset(point(px(0.), px(-next.clamp(0., max))));
                    menu.reveal = None;
                }
                // Not measured yet (the first frame): next frame.
                Some(_) => cx.notify(),
                None => menu.reveal = None,
            }
        }
        self.model_menu.has_usage = false;
        if query.is_empty() && !self.demo_model_loader {
            let provider = match self.model_menu.active_tab.as_ref() {
                Some(ProviderTab::Agent(id)) => Some(id.clone()),
                Some(ProviderTab::Provider(name)) if name == "OpenAI"
                    && list.iter().any(|m| m.id.starts_with("openai/")) => Some("openai".into()),
                _ => None,
            };
            if let Some(id) = provider
                && let Some(panel) = self.usage_panel(&id, true, t, cx)
            {
                self.model_menu.has_usage = true;
                items.push(panel.into_any_element());
            }
        }
        // Rows are live, not an outgoing snapshot. Moving/fading them while
        // the indicator and panel already move makes selections hard to track.
        let animating_h = self.model_menu.list_h.animating(now);
        let live_h = self.model_menu.list_h.sample(now);
        items.push(
            div()
                .id("model-list")
                .track_scroll(&self.model_menu.scroll)
                .when(animating_h, |d| d.h(px(live_h)))
                .when(!animating_h, |d| d.max_h(zpx(LIST_MAX)))
                .min_h_0()
                .py(zpx(LIST_PAD))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .children(lines)
                .into_any_element(),
        );
        if !levels.is_empty() {
            let last = levels.len().saturating_sub(1);
            let logical_stop = self.model_menu.effort.drag_stop()
                .or(self.model_menu.effort_hi).or(selected_effort);
            let stop = logical_stop.unwrap_or(0).min(last);
            if !self.model_menu.effort.seeded {
                self.model_menu.effort.snap_to_stop(stop, last);
            } else if !self.model_menu.effort.is_dragging() {
                let target_norm = stop_norm(stop, last);
                if (self.model_menu.effort.target - target_norm).abs() > 0.0005 {
                    self.model_menu.effort.animate_to_stop(
                        stop,
                        last,
                        1.0,
                        SLIDER_CLICK_RESPONSE,
                        now,
                        reduced,
                    );
                    if !reduced {
                        self.kick_motion(cx);
                    }
                }
            }
            self.model_menu.effort.tick(now, reduced);
            let title = logical_stop.map_or("Not set", |_| levels[stop].label.as_str());
            if self
                .model_menu
                .effort
                .sync_label(stop, title, now, reduced)
            {
                self.kick_motion(cx);
            }
            items.push(self.render_model_effort_footer(&levels, selected_effort, now, t, cx));
        }
        (items, width)
    }
}

// The anchor already includes the trigger gap. Leave room for GPUI's
// window inset and the panel's outer margin so snapping cannot push it down.
fn picker_height(has_usage: bool, anchor_y: Option<f32>, zoom: f32) -> f32 {
    let cap: f32 = if has_usage { 404. } else { 360. };
    anchor_y.map_or(cap, |y| cap.min((y / zoom - 14.).max(0.)))
}

/// The model menu's shared panel, clipping its own scrollable list while
/// keeping the ordinary anchored menu motion.
#[allow(clippy::too_many_arguments)]
pub(super) fn model_menu_shell(
    id: &'static str,
    t: Tokens,
    width: f32,
    has_usage: bool,
    anchor: gpui::Anchor,
    at: Option<gpui::Point<gpui::Pixels>>,
    up: bool,
    leaving: bool,
    pose: crate::motion::Look,
    on_dismiss: impl Fn(&gpui::MouseDownEvent, &mut Window, &mut gpui::App) + 'static,
    items: Vec<AnyElement>,
) -> AnyElement {
    // Reserve room below the provider tabs without squeezing the model list away.
    let max_h = picker_height(
        has_usage,
        at.filter(|_| up).map(|point| f32::from(point.y)),
        crate::style::zoom(),
    );
    let panel = super::menu_panel_with_max_h(id, t, width, max_h, up, items)
        .overflow_hidden()
        .relative()
        .top(zpx(if up { pose.dy } else { -pose.dy }))
        .opacity(pose.opacity)
        .when(!leaving, |d| d.on_mouse_down_out(on_dismiss))
        // The outgoing visual must not pick a row or drag the effort rail.
        .when(leaving, |d| d.child(div().absolute().inset_0().occlude()));
    super::anchored_menu_positioned(anchor, at, panel.into_any_element())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picker_shell_reverses_without_a_flash_and_cuts_for_keyboard_or_reduced_motion() {
        let mut menu = ModelMenu::default();
        let start = Instant::now();
        menu.presence.set(true, start, false);
        let partial = start + Duration::from_millis(34);
        let entering = menu.presence.look_at(partial);
        assert!(entering.opacity > 0. && entering.opacity < 1.);
        menu.presence.set(false, partial, false);
        assert_eq!(menu.presence.look_at(partial), entering);
        let reverse = partial + Duration::from_millis(15);
        let exiting = menu.presence.look_at(reverse);
        assert!(exiting.opacity < entering.opacity);
        menu.presence.set(true, reverse, false);
        assert_eq!(menu.presence.look_at(reverse), exiting);
        menu.presence.set(true, reverse, true);
        assert_eq!(menu.presence.look_at(reverse), crate::motion::Look::REST);
        menu.presence.set(false, reverse, true);
        assert!(!menu.presence.mounted(reverse));
    }

    #[test]
    fn picker_height_keeps_usage_above_the_trigger_at_every_zoom() {
        for zoom in [0.8, 1., 1.25, 1.5] {
            for y in [300., 415., 720.] {
                assert!((picker_height(true, Some(y), zoom) + 14.) * zoom <= y + 0.01);
            }
        }
        assert_eq!(picker_height(false, Some(600.), 1.), 360.);
        assert_eq!(picker_height(true, Some(600.), 1.), 404.);
    }

    #[test]
    fn footer_offers_default_once_before_supported_levels() {
        let levels = ["low".into(), "".into(), "max".into()];
        assert_eq!(effort_choices(&levels), ["", "low", "max"]);
        assert!(effort_choices(&[]).is_empty());
        assert!(effort_choices(&[String::new()]).is_empty());
    }

    #[test]
    fn rail_snaps_to_every_supported_stop_and_clamps_off_track() {
        for count in [2, 3, 7] {
            let bounds = Bounds::new(point(px(132.), px(50.)), size(px(272.), px(28.)));
            let rail = EffortRail::new(bounds, count);
            assert_eq!(rail.nearest(px(100.)), 0);
            assert_eq!(rail.nearest(px(440.)), count - 1);
            for i in 0..count {
                assert_eq!(rail.nearest(rail.x(i)), i);
            }
            for i in 1..count {
                let halfway = (rail.x(i - 1) + rail.x(i)) / 2.;
                assert_eq!(rail.nearest(halfway - px(0.5)), i - 1);
                assert_eq!(rail.nearest(halfway + px(0.5)), i);
            }
        }
    }

    #[test]
    fn rail_handles_collapsed_width() {
        let bounds = Bounds::new(point(px(0.), px(0.)), size(px(0.), px(28.)));
        assert_eq!(EffortRail::new(bounds, 7).nearest(px(22.)), 0);
    }

    #[test]
    fn fold_amount_stays_a_fraction() {
        let now = Instant::now();
        assert_eq!(fold_amount(None, now, false), 0.);
        assert_eq!(fold_amount(Some(&(true, None)), now, false), 1.);
        assert_eq!(fold_amount(Some(&(false, None)), now, false), 0.);
        assert_eq!(fold_amount(Some(&(true, Some(now))), now, true), 1.);
        assert_eq!(fold_amount(Some(&(false, Some(now))), now, true), 0.);
        // A start in the future, mid-way and long done, both directions.
        let later = now + Duration::from_secs(1);
        for at in [later, now, now - EXPAND / 2, now - EXPAND * 10] {
            for open in [true, false] {
                let a = fold_amount(Some(&(open, Some(at))), now, false);
                assert!((0. ..=1.).contains(&a), "{a}");
            }
        }
    }

    #[test]
    fn older_turn_takes_any_amount() {
        for a in [0., 0.5, 1., -3., 7., f32::NAN] {
            let _ = older_turn(a);
        }
    }

    #[test]
    fn older_fold_keys_are_distinct_per_provider() {
        assert_ne!(older_key("OpenAI"), older_key("xAI"));
        assert!(older_key("OpenAI").starts_with("o:"));
    }

    #[test]
    fn adaptive_height_duration_scales_with_delta_and_clamps() {
        assert_eq!(adaptive_height_duration(100., 100.), Duration::from_secs_f32(HEIGHT_MIN_SECS));
        assert_eq!(adaptive_height_duration(60., 120.), Duration::from_secs_f32(HEIGHT_MIN_SECS));
        let mid = adaptive_height_duration(80., 220.);
        assert!(mid > Duration::from_secs_f32(HEIGHT_MIN_SECS));
        assert!(mid < Duration::from_secs_f32(HEIGHT_MAX_SECS));
        assert_eq!(adaptive_height_duration(60., 360.), Duration::from_secs_f32(HEIGHT_MAX_SECS));
    }

    #[test]
    fn provider_logo_resolves_bundled_providers_and_none_for_custom() {
        assert_eq!(Icon::provider_logo("OpenAI"), Some(Icon::LogoOpenAi));
        assert_eq!(Icon::provider_logo("OpenCode"), Some(Icon::LogoOpenCode));
        assert_eq!(Icon::provider_logo("MiniMax"), Some(Icon::LogoMiniMax));
        assert_eq!(
            Icon::provider_logo("NeuralWatt"),
            Some(Icon::LogoNeuralWatt)
        );
        assert_eq!(Icon::provider_logo("Anthropic"), Some(Icon::LogoClaude));
        assert_eq!(Icon::provider_logo("xAI"), Some(Icon::LogoGrok));
        assert_eq!(Icon::provider_logo("LM Studio"), None);
    }

    #[test]
    fn rubberband_is_identity_in_bounds_and_resists_edges() {
        assert_eq!(rubberband_norm(0.0, false), 0.0);
        assert_eq!(rubberband_norm(0.5, false), 0.5);
        assert_eq!(rubberband_norm(1.0, false), 1.0);
        let over_hi = rubberband_norm(1.3, false);
        assert!(over_hi > 1.0 && over_hi < 1.055, "over_hi={over_hi}");
        let over_lo = rubberband_norm(-0.3, false);
        assert!(over_lo < 0.0 && over_lo > -0.055, "over_lo={over_lo}");
        assert_eq!(rubberband_norm(1.3, true), 1.0);
        assert_eq!(rubberband_norm(-0.3, true), 0.0);
    }

    #[test]
    fn slider_click_spring_is_critically_damped_and_settles() {
        let mut s = EffortSlider::default();
        s.snap_to_stop(0, 4);
        let t0 = Instant::now();
        s.animate_to_stop(4, 4, 1.0, SLIDER_CLICK_RESPONSE, t0, false);
        assert!(s.is_animating(t0));
        let mut t = t0;
        for _ in 0..40 {
            t += Duration::from_millis(16);
            s.tick(t, false);
            assert!(
                s.pos <= 1.001,
                "critically damped click should not overshoot: {}",
                s.pos
            );
        }
        assert_eq!(s.pos, 1.0);
        assert!(!s.is_animating(t));
    }

    #[test]
    fn slider_drag_tracks_1_to_1_and_releases_with_spring() {
        let bounds = Bounds::new(point(px(100.), px(40.)), size(px(260.), px(30.)));
        let rail = EffortRail::new(bounds, 5);
        let mut s = EffortSlider::default();
        s.snap_to_stop(1, 4);
        let t0 = Instant::now();
        // Grab thumb slightly off-center (+4 px): should keep grab offset without jumping.
        let grab_x = rail.x(1) + px(4.);
        s.begin_pointer(rail, grab_x, t0, false);
        assert!(s.is_tracking());
        assert!((s.pos - 0.25).abs() < 0.001);
        // Drag right by half the rail: position moves 1:1 to ~0.75.
        let t1 = t0 + Duration::from_millis(32);
        assert!(s.move_pointer(rail, grab_x + rail.span * 0.5, t1, false));
        assert!((s.pos - 0.75).abs() < 0.01, "pos={}", s.pos);
        // Release: commits stop and launches settle spring.
        let t2 = t1 + Duration::from_millis(80);
        let stop = s.end_pointer(rail, grab_x + rail.span * 0.5, t2, false);
        assert_eq!(stop, Some(3));
        assert!(!s.is_dragging());
        let mut t = t2;
        for _ in 0..60 {
            t += Duration::from_millis(16);
            s.tick(t, false);
        }
        assert_eq!(s.pos, 0.75);
        assert!(!s.is_animating(t));
    }

    #[test]
    fn slider_interruptible_retarget_preserves_live_position() {
        let mut s = EffortSlider::default();
        s.snap_to_stop(0, 4);
        let t0 = Instant::now();
        s.animate_to_stop(4, 4, 1.0, SLIDER_CLICK_RESPONSE, t0, false);
        let t1 = t0 + Duration::from_millis(48);
        s.tick(t1, false);
        let mid_pos = s.pos;
        assert!(mid_pos > 0.05 && mid_pos < 0.95, "mid_pos={mid_pos}");
        // Redirect mid-flight back to stop 1: must start from live position, no jump.
        s.animate_to_stop(1, 4, 1.0, SLIDER_CLICK_RESPONSE, t1, false);
        assert_eq!(s.pos, mid_pos);
    }

    #[test]
    fn slider_reduced_motion_cuts_immediately() {
        let mut s = EffortSlider::default();
        s.snap_to_stop(0, 4);
        let t0 = Instant::now();
        s.animate_to_stop(3, 4, 1.0, SLIDER_CLICK_RESPONSE, t0, true);
        assert_eq!(s.pos, 0.75);
        assert!(!s.is_animating(t0));
    }

    #[test]
    fn smooth_scalar_interrupts_without_restarting() {
        let mut sc = SmoothScalar::default();
        let t0 = Instant::now();
        sc.set(1.0, Duration::from_millis(120), t0, false);
        let t1 = t0 + Duration::from_millis(40);
        let mid = sc.sample(t1);
        assert!(mid > 0.1 && mid < 0.95, "mid={mid}");
        sc.set(0.0, Duration::from_millis(120), t1, false);
        assert!((sc.sample(t1) - mid).abs() < 0.001);
        assert_eq!(sc.sample(t1 + Duration::from_millis(130)), 0.0);
    }

    #[test]
    fn effort_label_roll_tracks_direction_and_respects_reduced_motion() {
        let mut s = EffortSlider::default();
        let t0 = Instant::now();
        // Initial seed does not animate.
        assert!(!s.sync_label(1, "Low", t0, false));
        assert!(s.label_roll(t0).is_none());
        // Moving to a higher stop rolls up (+1.0).
        assert!(s.sync_label(3, "High", t0, false));
        let (prev, p, dir) = s
            .label_roll(t0 + Duration::from_millis(50))
            .expect("rolling");
        assert_eq!(prev, "Low");
        assert!(p > 0.1 && p < 1.0);
        assert_eq!(dir, 1.0);
        assert!(
            s.label_roll(t0 + SLIDER_LABEL_DUR + Duration::from_millis(10))
                .is_none()
        );
        // Moving to a lower stop rolls down (-1.0).
        let t1 = t0 + Duration::from_millis(200);
        assert!(s.sync_label(0, "Default", t1, false));
        let (prev, _, dir) = s
            .label_roll(t1 + Duration::from_millis(30))
            .expect("rolling");
        assert_eq!(prev, "High");
        assert_eq!(dir, -1.0);
        // Reduced motion cuts immediately.
        let t2 = t1 + Duration::from_millis(200);
        assert!(!s.sync_label(2, "Medium", t2, true));
        assert!(s.label_roll(t2).is_none());
    }
}
