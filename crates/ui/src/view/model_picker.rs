//! The composer's model menu: a pinned search over a hairline, "Recent",
//! then "All models" by provider. Three tiers share one left edge and differ
//! by type: section labels (11 px faint), provider headers (12 px semibold,
//! trailing chevron), models (13 px, check on the left). Inside a provider,
//! models run by family, newest first, with "Show N older" last. Keyboard: Up/Down move the highlight (kept in view), Enter picks
//! (or folds). Effort for the selected model stays below the scrolling list;
//! Tab moves between model search and effort, and Escape closes the menu.
//!
//! Motion: the menu and a family's fold use the strong ease-out
//! (`cubic-bezier(0.23, 1, 0.32, 1)`) at 200 ms or less; frames run only
//! while something moves, and reduced motion cuts instead.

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
use super::dotify_ui::Tip;
use crate::composer::ModelOption;
use crate::icons::Icon;
use crate::model_menu;
use crate::motion::{ease_out_strong, unit};
use crate::style::{KeelStyled, RADIUS_SM, c, zpx};

/// Row heights by tier: a model (and the older-versions line), a provider
/// header, a section label. Then the list's tallest before it scrolls (the
/// search above it stays put; the whole menu stays near 360 px).
const ROW_H: f32 = 30.;
const PROV_H: f32 = 28.;
const LABEL_H: f32 = 24.;
const LIST_MAX: f32 = 308.;
/// The one left text edge every tier shares, and the right inset.
const PAD_X: f32 = 10.;
const PAD_R: f32 = 8.;
/// Air between provider groups, centered hairline divider between model
/// families, air above Recent's divider, and at the list's top and bottom.
const GROUP_GAP: f32 = 4.;
const FAMILY_GAP: f32 = 9.;
const DIVIDER_GAP: f32 = 6.;
const LIST_PAD: f32 = 4.;
/// A family's older versions opening or folding.
const EXPAND: Duration = Duration::from_millis(180);
/// The menu arriving and leaving.
const MENU_IN: Duration = Duration::from_millis(140);
const MENU_OUT: Duration = Duration::from_millis(100);
/// The popover hugs the longest name between these widths.
const MENU_MIN_W: f32 = 294.;
const MENU_MAX_W: f32 = 380.;

/// What a keyboard-reachable line does.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Nav {
    Model(String),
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
        if state.pos > 0.002 {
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
            let covered = state.pos > 0.002 && sx < fill_end_x;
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

fn provider_key(p: &str) -> String {
    format!("p:{p}")
}

fn older_key(p: &str) -> String {
    format!("o:{p}")
}

#[derive(Default)]
pub(super) struct ModelMenu {
    /// The highlighted line, an index into `nav`.
    hi: usize,
    nav: Vec<Nav>,
    /// Each line's top and height in the list, for keeping it in view.
    spans: Vec<(f32, f32)>,
    content_h: f32,
    query: String,
    /// Folds by key (see [`Nav::Fold`]): open, and when that last changed.
    expanded: HashMap<String, (bool, Option<Instant>)>,
    scroll: ScrollHandle,
    /// Bring the highlight into view: `true` centres it (on open).
    reveal: Option<bool>,
    /// Just opened: set the folds, highlight the current model.
    fresh: bool,
    effort_hi: Option<usize>,
    /// Tactile slider physics, direct-manipulation drag, and hover/press/focus state.
    effort: EffortSlider,
    /// Pinned popover anchor while open, so model or effort width changes never shift the modal.
    pub(super) anchor_at: Option<gpui::Point<Pixels>>,
    /// Pinned popover width while open, so Recent updates never resize or shift the modal.
    pinned_width: Option<f32>,
    /// Recent can reorder after a pick; retain the model rather than the row index.
    rehighlight: Option<String>,
}

/// How open a fold is (0..1) at `now`.
fn fold_amount(state: Option<&(bool, Option<Instant>)>, now: Instant) -> f32 {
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

/// The fold row's chevron: right (-90°) folded, down open. In radians, since
/// gpui's `percentage()` only takes 0..=1 and this turns backwards.
fn chevron_turn(amount: f32) -> gpui::Transformation {
    gpui::Transformation::rotate(gpui::radians(
        -std::f32::consts::FRAC_PI_2 * (1. - unit(amount)),
    ))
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
            {
                crate::model_menu::display_provider_of(m).map_or(0, |p| p.chars().count() + 3)
            } else {
                0
            };
            m.name.chars().count() + extra
        })
        .max()
        .unwrap_or(0) as f32;
    let note = if models.iter().any(|m| m.context_window.is_some()) {
        48.
    } else {
        0.
    };
    // left edge + gap + trailing check + right inset + panel padding
    (longest * 7.4 + PAD_X + 8. + 14. + PAD_R + 8. + note).clamp(MENU_MIN_W, MENU_MAX_W)
}

impl KeelWindow {
    /// The menu opened: a clean search, the current model highlighted and in view.
    pub(super) fn model_menu_opened(&mut self) {
        let scroll = std::mem::take(&mut self.model_menu.scroll);
        scroll.set_offset(point(px(0.), px(0.)));
        let anchor_at = self
            .model_chip_bounds
            .get()
            .map(|b| point(b.left().round(), (b.top() - zpx(5.)).round()));
        self.model_menu = ModelMenu {
            scroll,
            fresh: true,
            reveal: Some(true),
            anchor_at,
            ..ModelMenu::default()
        };
    }

    /// Repaint while a fold or the effort slider moves.
    pub(super) fn model_menu_animating(&self) -> bool {
        self.show_model_picker
            && (self
                .model_menu
                .expanded
                .values()
                .any(|(_, at)| at.is_some_and(|at| at.elapsed() < EXPAND))
                || self.model_menu.effort.is_animating(Instant::now()))
    }

    /// Keys while the menu is open, ahead of the search field's own
    /// bindings. True when used.
    pub(super) fn model_menu_key(
        &mut self,
        key: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.show_model_picker {
            return false;
        }
        let m = key.modifiers;
        if m.platform || m.control || m.alt || m.function {
            return false;
        }
        if key.key == "enter" && self.model_setup_needed() {
            self.open_model_accounts(cx);
            return true;
        }
        if key.key != "escape" && (key.key == "tab" || self.model_menu.effort_hi.is_some()) {
            let levels = effort_choices(
                self.models
                    .get(&self.selected_harness)
                    .map_or(&[][..], |list| list.levels(&self.selected_model)),
            );
            let now = Instant::now();
            let reduced = self.reduced();
            let last = levels.len().saturating_sub(1);
            if key.key == "tab" {
                self.model_menu.effort.cancel_drag(now, reduced);
                if self.model_menu.effort_hi.take().is_some() {
                    self.model_menu.effort.set_focused(false, now, reduced);
                    if !levels.is_empty() {
                        let selected = levels
                            .iter()
                            .position(|level| *level == self.selected_effort.as_str())
                            .unwrap_or(0);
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
                    let selected = levels
                        .iter()
                        .position(|level| *level == self.selected_effort.as_str())
                        .unwrap_or(0);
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
                        let level = levels[hi.min(last)].to_string();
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
                match on {
                    Some(Nav::Model(id)) => self.model_menu_pick(id, window, cx),
                    Some(Nav::Fold(key)) => self.model_menu_toggle(key, false, cx),
                    None => {}
                }
                true
            }
            // On group rows, Left folds and Right unfolds.
            "left" | "right" => {
                let Some(Nav::Fold(fold)) = on else {
                    return false;
                };
                let open = self
                    .model_menu
                    .expanded
                    .get(&fold)
                    .is_some_and(|(open, _)| *open);
                if open != (key.key == "right") {
                    self.model_menu_toggle(fold, false, cx);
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

    fn model_menu_pick(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        if !self.show_model_picker {
            return;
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

    fn model_menu_set_effort(&mut self, level: String, cx: &mut Context<Self>) {
        if self.show_model_picker && self.selected_effort != level {
            self.select_model(self.selected_model.clone(), Some(level), cx);
        }
    }

    fn render_model_effort_footer(
        &self,
        levels: &[&str],
        now: Instant,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let last = levels.len().saturating_sub(1);
        let selected = levels
            .iter()
            .position(|&level| level == self.selected_effort)
            .unwrap_or(0);
        let focus = self.model_menu.effort_hi;
        let drag = self.model_menu.effort.drag_stop();
        let stop = drag.or(focus).unwrap_or(selected).min(last);
        let title = effort_label(levels[stop]);
        let end = effort_label(levels[last]);
        let pending_key = drag.is_none() && focus.is_some() && stop != selected;
        let dragging = self.model_menu.effort.is_dragging();
        let active_badge = dragging || focus.is_some();
        let paint_state = EffortPaintState {
            pos: self.model_menu.effort.pos,
            hover_stop: self.model_menu.effort.hover_stop,
            hover_t: self.model_menu.effort.hover_anim.sample(now),
            press_t: self.model_menu.effort.press_anim.sample(now),
            focus_t: self.model_menu.effort.focus_anim.sample(now),
            dragging,
        };
        let levels: Vec<String> = levels.iter().map(|&level| level.to_string()).collect();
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
                let down_hb = hitbox.clone();
                w.on_mouse_event(move |e: &MouseDownEvent, phase, w, cx| {
                    if phase == DispatchPhase::Bubble
                        && e.button == MouseButton::Left
                        && down_hb.is_hovered(w)
                    {
                        let _ = down.update(cx, |this, cx| {
                            if this.show_model_picker {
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
                w.on_mouse_event(move |e: &MouseMoveEvent, phase, w, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    let hovered = move_hb.is_hovered(w);
                    let _ = moved.update(cx, |this, cx| {
                        if !this.show_model_picker {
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
                w.on_mouse_event(move |e: &MouseUpEvent, phase, w, cx| {
                    if phase != DispatchPhase::Capture || e.button != MouseButton::Left {
                        return;
                    }
                    let hovered = up_hb.is_hovered(w);
                    let _ = weak.update(cx, |this, cx| {
                        if !this.show_model_picker {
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
        div()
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
                            .text_color(c(if stop == 0 {
                                t.text_muted
                            } else {
                                t.text_faint
                            }))
                            .child("Default"),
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
                            .text_color(c(if stop == last {
                                t.text_muted
                            } else {
                                t.text_faint
                            }))
                            .child(end),
                    ),
            )
            .into_any_element()
    }

    /// Open or fold; a reversal mid-way starts from where it is. A
    /// provider's state is remembered for this harness.
    fn model_menu_toggle(&mut self, key: String, animate: bool, cx: &mut Context<Self>) {
        let now = Instant::now();
        let reduced = self.reduced();
        let was = self.model_menu.expanded.get(&key).copied();
        let open = !was.is_some_and(|(open, _)| open);
        let at = if reduced || !animate {
            None
        } else {
            let amount = fold_amount(was.as_ref(), now);
            let done = unit(if open { amount } else { 1. - amount });
            Some(now.checked_sub(EXPAND.mul_f32(done * 0.999)).unwrap_or(now))
        };
        self.model_menu.expanded.insert(key.clone(), (open, at));
        if key.starts_with("p:") && !self.selected_harness.is_empty() {
            let mut providers: Vec<String> = self
                .model_menu
                .expanded
                .iter()
                .filter(|(k, (open, _))| *open && k.starts_with("p:"))
                .map(|(k, _)| k[2..].to_string())
                .collect();
            providers.sort();
            self.state
                .ui_settings
                .open_model_providers
                .insert(self.selected_harness.clone(), providers);
            self.state.save_settings();
        }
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
        let harness = self.selected_harness.clone();
        let models = if self.demo_model_loader {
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
        if self.model_setup_needed() {
            items.push(super::menu_label("No models available", t).into_any_element());
            items.push(
                super::menu_item("model-connect-provider", t, true, false)
                    .child("Connect provider")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.open_model_accounts(cx);
                    }))
                    .into_any_element(),
            );
            return (items, width);
        }
        let levels = effort_choices(
            models
                .as_ref()
                .map_or(&[][..], |list| list.levels(&self.selected_model)),
        );
        if levels.is_empty() {
            self.model_menu.effort.reset();
        }
        let query = self.picker_filter.read(cx).value().trim().to_lowercase();
        if query != self.model_menu.query {
            self.model_menu.query = query.clone();
            self.model_menu.hi = 0;
            self.model_menu.reveal = Some(false);
            self.model_menu.scroll.set_offset(point(px(0.), px(0.)));
        }
        // A fixed header: the search, whose own hairline the list scrolls under.
        let mut search = vec![self.picker_search_box(Icon::Search, t)];
        search.append(&mut items);
        let mut items = search;

        if let Some(err) = self.models_error.get(&harness).cloned() {
            let h = harness.clone();
            items.push(
                super::menu_item("model-retry", t, true, false)
                    .text_color(c(t.danger))
                    .child(format!("{err}. Retry"))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.ensure_models(h.clone(), cx);
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }
        let clock = self.clock_epoch.elapsed().as_secs_f32() * 1000.;
        let reduced = self.reduced();
        match models {
            None if self.demo_model_loader || self.models_loading.contains(&harness) => {
                items.push(
                    div()
                        .flex()
                        .flex_col()
                        .children(super::composer_view::model_skeleton(t, clock, reduced))
                        .into_any_element(),
                );
                return (items, width);
            }
            None => return (items, width),
            Some(l) if l.models.is_empty() => {
                items.push(super::menu_label("No models reported", t).into_any_element());
                return (items, width);
            }
            Some(_) => {}
        }

        let now = Instant::now();
        let current = self.selected_model.clone();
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
        // Every tier starts at the same left edge (PAD_X); hierarchy comes
        // from type, colour and spacing, not indents.
        let section_label = |text: &'static str| {
            div()
                .flex_none()
                .h(zpx(LABEL_H))
                .pl(zpx(PAD_X))
                .pr(zpx(PAD_R))
                .pb(zpx(4.))
                .flex()
                .items_end()
                .t_caption()
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(c(t.text_faint))
                .child(text)
                .into_any_element()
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
        // Provider name (12 px semibold, secondary) and its count (faint).
        let provider_inner = |name: String, count: usize| {
            div()
                .flex_none()
                .h(zpx(PROV_H))
                .pl(zpx(PAD_X))
                .pr(zpx(PAD_R))
                .flex()
                .flex_row()
                .items_center()
                .gap(zpx(6.))
                .rounded(RADIUS_SM)
                .t_small()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(c(t.text_muted))
                .child(div().flex_none().whitespace_nowrap().child(name))
                .child(
                    div()
                        .flex_none()
                        .font_weight(gpui::FontWeight::NORMAL)
                        .text_color(c(t.text_faint))
                        .child(count.to_string()),
                )
                .child(div().flex_1().min_w(zpx(8.)))
        };
        // A foldable provider header: the chevron trails at the right edge.
        let provider_head = |key: String,
                             name: String,
                             count: usize,
                             amount: f32,
                             ix: usize,
                             cx: &mut Context<Self>| {
            let k = key.clone();
            provider_inner(name, count)
                .id(ElementId::Name(format!("model-fold-{key}").into()))
                .cursor_pointer()
                .when(ix == hi, |d| d.bg(c(t.hover)))
                .child(
                    div()
                        .w(zpx(14.))
                        .flex_none()
                        .flex()
                        .justify_center()
                        .text_color(c(t.text_faint))
                        .child(
                            Icon::ChevronDown
                                .el(zpx(11.))
                                .with_transformation(chevron_turn(amount)),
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
        // One model line: 13 px name, with the check on the left.
        // `key` keeps a model listed twice (Recent and its provider)
        // apart; `older` lines read one step quieter.
        let row = |key: &str, m: &ModelOption, ix: usize, older: bool, cx: &mut Context<Self>| {
            let (id, tip) = (m.id.clone(), m.id.clone());
            let note = m
                .context_window
                .map(|w| format!("{} ctx", crate::usage::compact(w)));
            let selected = m.id == current;
            let prov = (key == "recent")
                .then(|| crate::model_menu::display_provider_of(m))
                .flatten();
            div()
                .id(ElementId::Name(format!("model-{key}-{}", m.id).into()))
                .flex_none()
                .h(zpx(ROW_H))
                .pl(zpx(PAD_X))
                .pr(zpx(PAD_R))
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .rounded(RADIUS_SM)
                .t_body()
                .text_color(c(if older { t.text_muted } else { t.text }))
                .cursor_pointer()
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
                        .overflow_hidden()
                        .when_some(prov, |d, p| {
                            d.child(
                                div()
                                    .flex_none()
                                    .whitespace_nowrap()
                                    .text_color(c(t.text_muted))
                                    .child(p),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .px(zpx(4.))
                                    .text_color(c(t.text_faint))
                                    .child("/"),
                            )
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
                            .t_caption()
                            .text_color(c(t.text_faint))
                            .child(n),
                    )
                })
                .tooltip(move |_, cx| cx.new(|_| Tip::new(tip.clone(), t)).into())
                .tooltip_show_delay(crate::view::tooltip::delay())
                .on_mouse_move(cx.listener(move |this, _: &gpui::MouseMoveEvent, _, cx| {
                    this.model_menu_hover(ix, cx)
                }))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.model_menu_hover(ix, cx);
                    this.model_menu_pick(id.clone(), window, cx)
                }))
                .into_any_element()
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
                    .rounded(RADIUS_SM)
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
            if !recent.is_empty() {
                lines.push(section_label("Recent"));
                y += z(LABEL_H);
                for i in recent {
                    let ix = nav.len();
                    lines.push(row("recent", &list[i], ix, false, cx));
                    nav.push(Nav::Model(list[i].id.clone()));
                    spans.push((y, z(ROW_H)));
                    y += z(ROW_H);
                }
                lines.push(
                    div()
                        .flex_none()
                        .pt(zpx(DIVIDER_GAP))
                        .child(div().h(zpx(1.)).bg(c(t.border)))
                        .into_any_element(),
                );
                y += z(DIVIDER_GAP + 1.);
            }
            lines.push(section_label("All models"));
            y += z(LABEL_H);
            let sections = model_menu::sections(&list);
            if self.model_menu.fresh {
                let saved = self
                    .state
                    .ui_settings
                    .open_model_providers
                    .get(&harness)
                    .map(Vec::as_slice);
                let open = model_menu::open_providers(saved, &sections, current_ix);
                for s in &sections {
                    let is_open = open.contains(&s.provider);
                    self.model_menu
                        .expanded
                        .insert(provider_key(&s.provider), (is_open, None));
                    let older_current = current_ix.is_some_and(|i| s.older.contains(&i));
                    self.model_menu
                        .expanded
                        .insert(older_key(&s.provider), (is_open && older_current, None));
                }
            }
            for (si, s) in sections.into_iter().enumerate() {
                if si > 0 {
                    lines.push(gap(GROUP_GAP));
                    y += z(GROUP_GAP);
                }
                let pkey = provider_key(&s.provider);
                let pstate = self.model_menu.expanded.get(&pkey).copied();
                let popen = pstate.is_some_and(|(open, _)| open);
                let pamount = fold_amount(pstate.as_ref(), now);
                let ix = nav.len();
                nav.push(Nav::Fold(pkey.clone()));
                spans.push((y, z(PROV_H)));
                y += z(PROV_H);
                lines.push(provider_head(
                    pkey,
                    s.provider.clone(),
                    s.count(),
                    pamount,
                    ix,
                    cx,
                ));
                if pamount <= 0. {
                    continue;
                }
                // The body; only an open provider's lines take the keyboard.
                let mut body = Vec::new();
                let mut full = 0f32;
                let line = |nav: &mut Vec<Nav>,
                            spans: &mut Vec<(f32, f32)>,
                            y: &mut f32,
                            n: Option<Nav>,
                            h: f32|
                 -> usize {
                    match n.filter(|_| popen) {
                        Some(n) => {
                            nav.push(n);
                            spans.push((*y, z(h)));
                            *y += z(h);
                            nav.len() - 1
                        }
                        None => {
                            if popen {
                                *y += z(h);
                            }
                            usize::MAX
                        }
                    }
                };
                // Family order, newest first; sleek hairline divider between families.
                for (i, family_break) in s.listed() {
                    if family_break {
                        body.push(family_divider());
                        line(&mut nav, &mut spans, &mut y, None, FAMILY_GAP);
                        full += FAMILY_GAP;
                    }
                    let ix = line(
                        &mut nav,
                        &mut spans,
                        &mut y,
                        Some(Nav::Model(list[i].id.clone())),
                        ROW_H,
                    );
                    body.push(row("list", &list[i], ix, false, cx));
                    full += ROW_H;
                }
                if !s.older.is_empty() {
                    let okey = older_key(&s.provider);
                    let ostate = self.model_menu.expanded.get(&okey).copied();
                    let oopen = ostate.is_some_and(|(open, _)| open);
                    let oamount = fold_amount(ostate.as_ref(), now);
                    if oamount > 0. {
                        let mut older = Vec::new();
                        for &i in &s.older {
                            let ix = if oopen {
                                line(
                                    &mut nav,
                                    &mut spans,
                                    &mut y,
                                    Some(Nav::Model(list[i].id.clone())),
                                    ROW_H,
                                )
                            } else {
                                usize::MAX
                            };
                            older.push(row("older", &list[i], ix, true, cx));
                        }
                        let ofull = s.older.len() as f32 * ROW_H;
                        body.push(fold_body(ofull, oamount, older));
                        full += ofull * oamount;
                    }
                    let ix = line(
                        &mut nav,
                        &mut spans,
                        &mut y,
                        Some(Nav::Fold(okey.clone())),
                        ROW_H,
                    );
                    body.push(older_toggle(okey, s.older.len(), oopen, oamount, ix, cx));
                    full += ROW_H;
                }
                lines.push(fold_body(full, pamount, body));
            }
        } else {
            let hits = model_menu::search_by_provider(&list, &query);
            if hits.is_empty() {
                lines.push(
                    div()
                        .h(zpx(ROW_H))
                        .pl(zpx(PAD_X))
                        .flex()
                        .items_center()
                        .t_small()
                        .text_color(c(t.text_muted))
                        .child("No models match")
                        .into_any_element(),
                );
            }
            // Flat, folds ignored, still under their providers.
            for (pi, (provider, hits)) in hits.into_iter().enumerate() {
                if pi > 0 {
                    lines.push(gap(GROUP_GAP));
                    y += z(GROUP_GAP);
                }
                lines.push(provider_inner(provider, hits.len()).into_any_element());
                y += z(PROV_H);
                for i in hits {
                    let ix = nav.len();
                    lines.push(row("hit", &list[i], ix, false, cx));
                    nav.push(Nav::Model(list[i].id.clone()));
                    spans.push((y, z(ROW_H)));
                    y += z(ROW_H);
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
        // A list arriving while the menu was open fades in.
        let fade = self
            .models_ready_at
            .get(&harness)
            .map(|at| at.elapsed().as_secs_f32() * 1000. / super::MODEL_FADE_MS as f32)
            .filter(|p| !reduced && *p < 1.)
            .map_or(1., |p| unit(ease_out_strong(unit(p))));
        items.push(
            div()
                .id("model-list")
                .track_scroll(&self.model_menu.scroll)
                .max_h(zpx(LIST_MAX))
                .min_h_0()
                .py(zpx(LIST_PAD))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .opacity(fade)
                .children(lines)
                .into_any_element(),
        );
        if !levels.is_empty() {
            let last = levels.len().saturating_sub(1);
            let selected = levels
                .iter()
                .position(|&level| level == self.selected_effort)
                .unwrap_or(0);
            let logical_stop = self
                .model_menu
                .effort
                .drag_stop()
                .or(self.model_menu.effort_hi)
                .unwrap_or(selected)
                .min(last);
            if !self.model_menu.effort.seeded {
                self.model_menu.effort.snap_to_stop(logical_stop, last);
            } else if !self.model_menu.effort.is_dragging() {
                let target_norm = stop_norm(logical_stop, last);
                if (self.model_menu.effort.target - target_norm).abs() > 0.0005 {
                    self.model_menu.effort.animate_to_stop(
                        logical_stop,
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
            let title = effort_label(levels[logical_stop]);
            if self
                .model_menu
                .effort
                .sync_label(logical_stop, &title, now, reduced)
            {
                self.kick_motion(cx);
            }
            items.push(self.render_model_effort_footer(&levels, now, t, cx));
        }
        (items, width)
    }
}

/// The model menu's surface: the shared menu panel, with its own entrance
/// and exit on the strong ease-out.
#[allow(clippy::too_many_arguments)]
pub(super) fn model_menu_shell(
    id: &'static str,
    t: Tokens,
    width: f32,
    anchor: gpui::Anchor,
    at: Option<gpui::Point<gpui::Pixels>>,
    up: bool,
    leaving: Option<u64>,
    reduced: bool,
    on_dismiss: impl Fn(&gpui::MouseDownEvent, &mut Window, &mut gpui::App) + 'static,
    items: Vec<AnyElement>,
) -> AnyElement {
    use gpui::AnimationExt as _;
    let panel = super::menu_panel(id, t, width, up, items)
        .overflow_hidden()
        .when(leaving.is_none(), |d| d.on_mouse_down_out(on_dismiss));
    let rise = if up { 3. } else { -3. };
    let curve = |p: f32| ease_out_strong(p);
    let el = match leaving {
        Some(_) if reduced => gpui::Empty.into_any_element(),
        _ if reduced => panel.into_any_element(),
        None => panel
            .with_animation(
                ElementId::Name(format!("{id}-in").into()),
                gpui::Animation::new(MENU_IN).with_easing(curve),
                move |el, d| el.opacity(d).relative().top(zpx(rise * (1. - d))),
            )
            .into_any_element(),
        Some(n) => panel
            .with_animation(
                ElementId::Name(format!("{id}-out-{n}").into()),
                gpui::Animation::new(MENU_OUT).with_easing(curve),
                move |el, d| el.opacity(1. - d).relative().top(zpx(rise * 0.66 * d)),
            )
            .into_any_element(),
    };
    super::anchored_menu_positioned(anchor, at, el)
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(fold_amount(None, now), 0.);
        assert_eq!(fold_amount(Some(&(true, None)), now), 1.);
        assert_eq!(fold_amount(Some(&(false, None)), now), 0.);
        // A start in the future, mid-way and long done, both directions.
        let later = now + Duration::from_secs(1);
        for at in [later, now, now - EXPAND / 2, now - EXPAND * 10] {
            for open in [true, false] {
                let a = fold_amount(Some(&(open, Some(at))), now);
                assert!((0. ..=1.).contains(&a), "{a}");
            }
        }
    }

    #[test]
    fn chevron_turn_takes_any_amount() {
        // The old `percentage(-0.25 * (1 - amount))` panicked for every folded row.
        for a in [0., 0.5, 1., -3., 7., f32::NAN] {
            let _ = chevron_turn(a);
        }
    }

    #[test]
    fn older_turn_takes_any_amount() {
        for a in [0., 0.5, 1., -3., 7., f32::NAN] {
            let _ = older_turn(a);
        }
    }

    #[test]
    fn fold_keys_are_distinct_per_provider() {
        assert_ne!(provider_key("OpenAI"), older_key("OpenAI"));
        assert!(provider_key("xAI").starts_with("p:"));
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
        let (prev, p, dir) = s.label_roll(t0 + Duration::from_millis(50)).expect("rolling");
        assert_eq!(prev, "Low");
        assert!(p > 0.1 && p < 1.0);
        assert_eq!(dir, 1.0);
        assert!(s.label_roll(t0 + SLIDER_LABEL_DUR + Duration::from_millis(10)).is_none());
        // Moving to a lower stop rolls down (-1.0).
        let t1 = t0 + Duration::from_millis(200);
        assert!(s.sync_label(0, "Default", t1, false));
        let (prev, _, dir) = s.label_roll(t1 + Duration::from_millis(30)).expect("rolling");
        assert_eq!(prev, "High");
        assert_eq!(dir, -1.0);
        // Reduced motion cuts immediately.
        let t2 = t1 + Duration::from_millis(200);
        assert!(!s.sync_label(2, "Medium", t2, true));
        assert!(s.label_roll(t2).is_none());
    }
}
