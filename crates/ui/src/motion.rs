//! Motion: one place for durations and curves. Nothing runs longer than
//! 200 ms except loops (spinner, pulse), springs, and the long travels
//! (sidebar width, the new-chat composer drop, and the wide right-side
//! panels). Reduced motion turns every transition into an instant cut.

pub use crate::hover_fade::{
    HOVER_IN, HOVER_OUT, HoverFadeExt, reveal_on_hover, reveal_on_hover_curved,
};
use crate::style::zpx;
use std::time::{Duration, Instant};

use gpui::{
    Animation, AnimationExt, ElementId, InteractiveElement, IntoElement, ParentElement, SpringConfig,
    Styled, Transformation, percentage,
};

/// Chips and small state changes. Anchored menus use `POPOVER_IN` / `POPOVER_OUT`.
pub const FAST: Duration = Duration::from_millis(120);
/// Ordinary anchored menus: enter quickly and leave even sooner.
pub const POPOVER_IN: Duration = Duration::from_millis(150);
pub const POPOVER_OUT: Duration = Duration::from_millis(100);
/// Settings catalog list/detail navigation. Section/tab switches use `BASE`.
pub const DETAIL_NAV: Duration = Duration::from_millis(200);
/// Blocking cards and their independent backdrop wash.
pub const MODAL_IN: Duration = Duration::from_millis(180);
pub const MODAL_OUT: Duration = Duration::from_millis(120);
/// Studio modal (Customize teammate): slightly richer asymmetric enter/exit.
pub const STUDIO_MODAL_IN: Duration = Duration::from_millis(220);
pub const STUDIO_MODAL_OUT: Duration = Duration::from_millis(150);
/// Floating in-conversation Search (`Find`) bar anchored beneath the DM header.
pub const FIND_IN: Duration = Duration::from_millis(180);
pub const FIND_OUT: Duration = Duration::from_millis(125);
/// Floating live activity pill tucked beneath the centered DM avatar name.
pub const ACTIVITY_IN: Duration = Duration::from_millis(230);
pub const ACTIVITY_OUT: Duration = Duration::from_millis(170);
/// Calm luminous sweep across the active teammate pill.
pub const ACTIVITY_SHIMMER: Duration = Duration::from_millis(1900);
/// Asymmetric crossfade-slide when live activity text swaps mid-run:
/// old text clears upward (`150ms`), new text settles from below (`230ms`).
pub const ACTIVITY_TEXT_IN: Duration = Duration::from_millis(230);
pub const ACTIVITY_TEXT_OUT: Duration = Duration::from_millis(150);
pub const MODAL_SCRIM_ALPHA: f32 = 0.36;
pub const LIGHTBOX_SCRIM_ALPHA: f32 = 0.85;
/// Rows appearing.
pub const BASE: Duration = Duration::from_millis(160);
/// Sidebar re-sort glide. The ceiling for one-shot motion.
pub const SLOW: Duration = Duration::from_millis(200);
/// Sidebar open/close and the composer dropping from the new-chat hero:
/// long travel needs a little longer to read as motion, not a jump.
pub const SPATIAL: Duration = Duration::from_millis(420);
/// The docked sidebar opening and closing, both on [`glide_curve`]: the same
/// feel each way, the close a touch quicker (<250ms for responsive navigation).
pub const SHEET_OPEN: Duration = Duration::from_millis(240);
pub const SHEET_CLOSE: Duration = Duration::from_millis(180);
/// Right side panels (browser, files, terminal) on [`drawer_curve`].
/// Stays under the 300 ms UI budget with a snappy deceleration and no long
/// creeping tail; the close is quicker so exits get out of the way.
pub const PANEL_OPEN: Duration = Duration::from_millis(260);
pub const PANEL_CLOSE: Duration = Duration::from_millis(200);
/// Retargetable rail/segment position. Critically damped, with no overshoot.
pub(crate) const PILL_SPRING: SpringConfig = SpringConfig::new(1400., 74.8, 1.);
/// Retargetable toggle/audio phase. GPUI springs settle in one frame under Reduce Motion.
pub(crate) const KNOB_SPRING: SpringConfig = SpringConfig::new(2100., 91.6, 1.);
/// Loops.
pub const SPIN: Duration = Duration::from_millis(900);
pub(crate) const DOT_GRID_PERIOD: Duration = Duration::from_millis(1200);
pub const PULSE: Duration = Duration::from_millis(1600);
/// One skeleton sweep.
pub const SHIMMER: Duration = Duration::from_millis(1400);

/// Fast start, soft landing: the default for anything entering.
pub fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}

/// Evaluate cubic-bezier control points on a normalized timeline.
pub fn cubic_bezier(x1: f32, y1: f32, x2: f32, y2: f32, t: f32) -> f32 {
    if t <= 0. {
        return 0.;
    }
    if t >= 1. {
        return 1.;
    }
    let bez = |a: f32, b: f32, s: f32| {
        3. * a * s * (1. - s).powi(2) + 3. * b * s * s * (1. - s) + s.powi(3)
    };
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    for _ in 0..24 {
        let mid = (lo + hi) / 2.;
        if bez(x1, x2, mid) < t {
            lo = mid
        } else {
            hi = mid
        }
    }
    bez(y1, y2, (lo + hi) / 2.)
}

/// `cubic-bezier(0.23, 1, 0.32, 1)`: the entrance curve. Stronger than
/// [`ease_out`], so the first frames move at once.
pub fn ease_out_strong(t: f32) -> f32 {
    cubic_bezier(0.23, 1.0, 0.32, 1.0, t)
}

/// `cubic-bezier(0.32, 0.72, 0, 1)`, the iOS sheet curve: moves at once
/// (no hesitation) without a first-frame lurch, then settles long and soft.
/// For a long move from one resting spot to another, like the composer's drop.
pub fn glide_curve(t: f32) -> f32 {
    cubic_bezier(0.32, 0.72, 0.0, 1.0, t)
}

/// `cubic-bezier(0.25, 1, 0.5, 1)`: strong, snappy ease-out with clean
/// deceleration and no lingering creep tail at the end of a drawer slide.
pub fn drawer_curve(t: f32) -> f32 {
    cubic_bezier(0.25, 1.0, 0.5, 1.0, t)
}

/// A damped spring: shoots toward the target, overshoots it by about 6%
/// (under a third of the way through), and settles. Exactly 0 and 1 at the ends.
/// Not an easing: gpui panics on eased values outside 0..1, so run the
/// animation linear and apply this inside its animator.
pub fn spring(t: f32) -> f32 {
    if t >= 1.0 {
        return 1.0;
    }
    1.0 - (-8.5 * t).exp() * (8.0 * t).cos()
}

/// `cubic-bezier(0.65, 0, 0.35, 1)`: symmetric in-out, for folds closing.
pub fn ease_in_out(t: f32) -> f32 {
    if t <= 0. {
        return 0.;
    }
    if t >= 1. {
        return 1.;
    }
    cubic_bezier(0.65, 0., 0.35, 1., t)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PopoverPhase {
    Enter,
    Exit(u64),
    Visible,
    Gone,
}

fn popover_phase(leaving: Option<u64>, reduced: bool) -> PopoverPhase {
    match (leaving, reduced) {
        (None, false) => PopoverPhase::Enter,
        (Some(id), false) => PopoverPhase::Exit(id),
        (None, true) => PopoverPhase::Visible,
        (Some(_), true) => PopoverPhase::Gone,
    }
}

fn popover_frame(opens_up: bool, exiting: bool, eased: f32) -> (f32, f32) {
    let opacity = if exiting { 1. - eased } else { eased };
    let from_trigger = if opens_up { 4. } else { -4. };
    (opacity, from_trigger * (1. - opacity))
}

fn popover_curve(exiting: bool) -> (Duration, fn(f32) -> f32) {
    if exiting {
        (POPOVER_OUT, ease_out)
    } else {
        (POPOVER_IN, ease_out_strong)
    }
}

/// The same menu motion for a renderer that already owns a running clock.
pub fn popover_at_ms(elapsed_ms: f32, opens_up: bool, exiting: bool) -> (f32, f32) {
    let (duration, ease) = popover_curve(exiting);
    let elapsed = unit(elapsed_ms / duration.as_millis() as f32);
    popover_frame(opens_up, exiting, ease(elapsed))
}

/// Animate a menu that is already anchored to its trigger. Layout, anchor,
/// focus and dismissal remain with the caller. Open over [`POPOVER_IN`] using
/// strong ease-out and leave over [`POPOVER_OUT`] using regular ease-out; the
/// 4 px offset starts and ends toward the trigger. Under Reduce Motion the
/// element is immediately visible or absent, with no animation wrapper.
/// A keyboard dismissal should skip the exit and remove its menu directly.
pub fn popover<E: IntoElement + Styled + 'static>(
    el: E,
    id: &str,
    opens_up: bool,
    leaving: Option<u64>,
    reduced: bool,
) -> gpui::AnyElement {
    let (id, exiting) = match popover_phase(leaving, reduced) {
        PopoverPhase::Visible => return el.into_any_element(),
        PopoverPhase::Gone => return gpui::Empty.into_any_element(),
        PopoverPhase::Enter => (format!("{id}-popover-in"), false),
        PopoverPhase::Exit(generation) => (format!("{id}-popover-out-{generation}"), true),
    };
    let (duration, ease) = popover_curve(exiting);
    el.with_animation(
        ElementId::Name(id.into()),
        Animation::new(duration).with_easing(ease),
        move |el, eased| {
            let (opacity, dy) = popover_frame(opens_up, exiting, eased);
            el.opacity(opacity).relative().top(zpx(dy))
        },
    )
    .into_any_element()
}

/// Sibling tabs share the ordinary directional transition.
pub const TAB_SWITCH: Duration = Duration::from_millis(160);
pub const TAB_TRAVEL: f32 = 8.;

pub fn tab_transition<E: IntoElement + Styled + 'static>(
    el: E,
    id: impl Into<ElementId>,
    forward: bool,
    started: Option<Instant>,
    reduced: bool,
) -> gpui::AnyElement {
    if reduced
        || started.is_none_or(|at| at.elapsed() >= TAB_SWITCH + Duration::from_millis(40))
    {
        return el.into_any_element();
    }
    let from = if forward { TAB_TRAVEL } else { -TAB_TRAVEL };
    el.with_animation(
        id,
        Animation::new(TAB_SWITCH).with_easing(ease_out_strong),
        move |el, p| el.opacity(p).relative().left(zpx(from * (1. - p))),
    )
    .into_any_element()
}

fn detail_nav_is_current(
    started: Option<std::time::Instant>,
    now: std::time::Instant,
    reduced: bool,
) -> bool {
    !reduced
        && started.is_some_and(|at| {
            now.saturating_duration_since(at) < DETAIL_NAV + Duration::from_millis(20)
        })
}

/// Settings catalog detail navigation uses the established 14 px direction,
/// strong ease-out, and a 200 ms settling curve. Each caller retains its own
/// navigation generation and event timestamp; revisiting an old surface
/// cannot replay stale motion. Reduced motion skips the wrapper entirely.
pub fn detail_navigation<E: IntoElement + Styled + 'static>(
    el: E,
    id: impl Into<ElementId>,
    forward: bool,
    started: Option<std::time::Instant>,
    reduced: bool,
) -> gpui::AnyElement {
    if !detail_nav_is_current(started, std::time::Instant::now(), reduced) {
        return el.into_any_element();
    }
    let from = if forward { 14. } else { -14. };
    el.with_animation(
        id,
        Animation::new(DETAIL_NAV).with_easing(ease_out_strong),
        move |el, p| el.opacity(p).relative().left(zpx(from * (1. - p))),
    )
    .into_any_element()
}

/// Fade in while rising `rise` px into place. `id` must be new to replay.
pub fn appear<E: IntoElement + Styled + 'static>(
    el: E,
    id: impl Into<ElementId>,
    duration: Duration,
    rise: f32,
    reduced: bool,
) -> gpui::AnyElement {
    if reduced {
        return el.into_any_element();
    }
    el.with_animation(
        id,
        Animation::new(duration).with_easing(ease_out),
        move |el, delta| el.opacity(delta).relative().top(zpx(rise * (1.0 - delta))),
    )
    .into_any_element()
}

/// How a floating control is drawn mid-presence: opacity, a downward
/// offset in px (positive is lower), and a scale about its centre.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Look {
    pub opacity: f32,
    pub dy: f32,
    pub scale: f32,
}

impl Look {
    pub const REST: Look = Look {
        opacity: 1.,
        dy: 0.,
        scale: 1.,
    };
    fn lerp(self, to: Look, e: f32) -> Look {
        Look {
            opacity: self.opacity + (to.opacity - self.opacity) * e,
            dy: self.dy + (to.dy - self.dy) * e,
            scale: self.scale + (to.scale - self.scale) * e,
        }
    }
}

/// The "Latest" pill arriving: 150ms, rises 4 px.
pub const PILL_IN: Duration = Duration::from_millis(150);
/// Leaving: 100ms.
pub const PILL_OUT: Duration = Duration::from_millis(100);
const PILL_ENTER_FROM: Look = Look {
    opacity: 0.,
    dy: 4.,
    scale: 1.0,
};
const PILL_EXIT_TO: Look = Look {
    opacity: 0.,
    dy: 4.,
    scale: 1.0,
};

/// `cubic-bezier(0.2, 0.8, 0.2, 1)`: the pill's entrance.
pub fn ease_pill_in(t: f32) -> f32 {
    cubic_bezier(0.2, 0.8, 0.2, 1., t)
}

/// Timestamp-driven enter/exit for a floating control. It stays mounted
/// through its exit; a flip mid-way heads back from where it is drawn (the
/// time left scales with the distance left), never restarting from an end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresenceEase {
    PillIn,
    InOut,
    OutStrong,
    Out,
}

impl PresenceEase {
    fn eval(self, t: f32) -> f32 {
        match self {
            Self::PillIn => ease_pill_in(t),
            Self::InOut => ease_in_out(t),
            Self::OutStrong => ease_out_strong(t),
            Self::Out => ease_out(t),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Presence {
    shown: bool,
    from: Look,
    at: Option<std::time::Instant>,
    duration: Duration,
    in_duration: Duration,
    out_duration: Duration,
    enter_from: Look,
    exit_to: Look,
    in_ease: PresenceEase,
    out_ease: PresenceEase,
}

impl Default for Presence {
    fn default() -> Self {
        Self::hidden()
    }
}

impl Presence {
    pub fn hidden() -> Self {
        Self {
            shown: false,
            from: PILL_EXIT_TO,
            at: None,
            duration: PILL_OUT,
            in_duration: PILL_IN,
            out_duration: PILL_OUT,
            enter_from: PILL_ENTER_FROM,
            exit_to: PILL_EXIT_TO,
            in_ease: PresenceEase::PillIn,
            out_ease: PresenceEase::InOut,
        }
    }

    pub fn with_profile(
        mut self,
        enter_from: Look,
        exit_to: Look,
        in_duration: Duration,
        out_duration: Duration,
        in_ease: PresenceEase,
        out_ease: PresenceEase,
    ) -> Self {
        self.enter_from = enter_from;
        self.exit_to = exit_to;
        self.in_duration = in_duration;
        self.out_duration = out_duration;
        self.in_ease = in_ease;
        self.out_ease = out_ease;
        if !self.shown {
            self.from = exit_to;
            self.duration = out_duration;
        }
        self
    }

    pub fn with_durations(mut self, in_duration: Duration, out_duration: Duration) -> Self {
        self.in_duration = in_duration;
        self.out_duration = out_duration;
        if !self.shown {
            self.duration = out_duration;
        }
        self
    }

    fn target(&self) -> Look {
        if self.shown { Look::REST } else { self.exit_to }
    }

    pub fn shown(&self) -> bool {
        self.shown
    }

    /// Hide immediately without animation delay.
    pub fn cut(&mut self) {
        self.shown = false;
        self.from = self.exit_to;
        self.at = None;
    }

    pub fn animating(&self, now: std::time::Instant) -> bool {
        self.at
            .is_some_and(|at| now.saturating_duration_since(at) < self.duration)
    }

    /// Drawn at all: shown, or still playing its exit.
    pub fn mounted(&self, now: std::time::Instant) -> bool {
        self.shown || self.animating(now)
    }

    /// On its way out: draw it, but take no clicks or hover.
    pub fn leaving(&self, now: std::time::Instant) -> bool {
        !self.shown && self.animating(now)
    }

    pub fn look_at(&self, now: std::time::Instant) -> Look {
        let Some(at) = self.at else {
            return self.target();
        };
        let t = (now.saturating_duration_since(at).as_secs_f32() / self.duration.as_secs_f32())
            .clamp(0., 1.);
        let e = if self.shown {
            self.in_ease.eval(t)
        } else {
            self.out_ease.eval(t)
        };
        self.from.lerp(self.target(), e)
    }

    /// Show or hide. Reduced motion cuts.
    pub fn set(&mut self, shown: bool, now: std::time::Instant, reduced: bool) {
        // Reduction may change while a caller is still asking for the same
        // target. Clear the live entry/exit before the same-target early return.
        if reduced {
            self.shown = shown;
            self.from = self.target();
            self.at = None;
            return;
        }
        if shown == self.shown {
            return;
        }
        let from = if self.mounted(now) {
            self.look_at(now)
        } else {
            self.enter_from
        };
        self.shown = shown;
        let full = if shown {
            self.in_duration
        } else {
            self.out_duration
        };
        let left = (self.target().opacity - from.opacity).abs().clamp(0., 1.);
        self.from = from;
        self.duration = full.mul_f32(left).max(Duration::from_millis(1));
        self.at = Some(now);
    }
}

/// Interruptible profile for centered studio modals (e.g., Customize teammate).
/// Asymmetric enter/exit: strong ease-out arrival (`220ms`), snappier `150ms` dismiss.
pub fn studio_modal_presence() -> Presence {
    Presence::hidden().with_profile(
        Look {
            opacity: 0.,
            dy: 14.,
            scale: 0.96,
        },
        Look {
            opacity: 0.,
            dy: 8.,
            scale: 0.97,
        },
        STUDIO_MODAL_IN,
        STUDIO_MODAL_OUT,
        PresenceEase::OutStrong,
        PresenceEase::Out,
    )
}

/// Interruptible profile for the floating DM Find bar emerging downward from
/// the teammate header and retreating upward along the same path.
pub fn find_bar_presence() -> Presence {
    Presence::hidden().with_profile(
        Look {
            opacity: 0.,
            dy: -10.,
            scale: 0.96,
        },
        Look {
            opacity: 0.,
            dy: -8.,
            scale: 0.96,
        },
        FIND_IN,
        FIND_OUT,
        PresenceEase::OutStrong,
        PresenceEase::Out,
    )
}

/// Returns `(out_opacity, out_dy, in_opacity, in_dy, moving)` for a live
/// activity label swap. Outgoing text exits upward (`150ms`, `ease_out`);
/// incoming text glides up from below (`230ms`, `ease_out_strong`).
pub fn activity_text_swap_frame(elapsed: Duration) -> (f32, f32, f32, f32, bool) {
    let e_ms = elapsed.as_secs_f32();
    let out_t = (e_ms / ACTIVITY_TEXT_OUT.as_secs_f32()).clamp(0., 1.);
    let in_t = (e_ms / ACTIVITY_TEXT_IN.as_secs_f32()).clamp(0., 1.);
    let out_e = ease_out(out_t);
    let in_e = ease_out_strong(in_t);
    (
        1. - out_e,
        -4.2 * out_e,
        in_e,
        4.2 * (1. - in_e),
        elapsed < ACTIVITY_TEXT_IN,
    )
}

/// High-contrast liquid shimmer overlay for an active teammate status pill:
/// combines a vivid accent wash sweeping across the body with bright specular
/// rim glints along the top and bottom edges. Empty under Reduce Motion.
pub fn activity_pill_shimmer(
    id: impl Into<ElementId>,
    body_peak: gpui::Hsla,
    edge_glint: gpui::Hsla,
    reduced: bool,
) -> gpui::AnyElement {
    use gpui::{ParentElement, Styled};
    if reduced {
        return gpui::Empty.into_any_element();
    }
    let body_soft = gpui::Hsla {
        a: body_peak.a * 0.45,
        ..body_peak
    };
    let body_clear = gpui::Hsla {
        a: 0.,
        ..body_peak
    };
    let edge_clear = gpui::Hsla {
        a: 0.,
        ..edge_glint
    };
    let grad = |from: gpui::Hsla, to: gpui::Hsla| {
        gpui::div().flex_1().h_full().bg(gpui::linear_gradient(
            90.,
            gpui::linear_color_stop(from, 0.),
            gpui::linear_color_stop(to, 1.),
        ))
    };
    let id: ElementId = id.into();
    let body_band = gpui::div()
        .absolute()
        .top_0()
        .bottom_0()
        .w(gpui::relative(0.68))
        .flex()
        .flex_row()
        .child(grad(body_clear, body_soft))
        .child(grad(body_soft, body_peak))
        .child(grad(body_peak, body_soft))
        .child(grad(body_soft, body_clear))
        .with_animation(
            ElementId::Name(format!("{id:?}-body").into()),
            Animation::new(ACTIVITY_SHIMMER)
                .repeat()
                .with_easing(ease_in_out),
            |el, t| el.left(gpui::relative(-0.70 + 1.76 * t)),
        );
    let edge_band = |edge_id: &'static str, top_edge: bool, alpha: f32, thickness: f32| {
        let peak = gpui::Hsla {
            a: edge_glint.a * alpha,
            ..edge_glint
        };
        let mut strip = gpui::div()
            .absolute()
            .h(gpui::px(thickness))
            .w(gpui::relative(0.56))
            .flex()
            .flex_row()
            .child(grad(edge_clear, peak))
            .child(grad(peak, edge_clear));
        strip = if top_edge {
            strip.top_0()
        } else {
            strip.bottom_0()
        };
        strip.with_animation(
            ElementId::Name(format!("{id:?}-{edge_id}").into()),
            Animation::new(ACTIVITY_SHIMMER)
                .repeat()
                .with_easing(ease_in_out),
            |el, t| el.left(gpui::relative(-0.58 + 1.66 * t)),
        )
    };
    gpui::div()
        .absolute()
        .inset_0()
        .overflow_hidden()
        .child(body_band)
        .child(edge_band("top", true, 1.0, 1.5))
        .child(edge_band("bot", false, 0.55, 1.0))
        .into_any_element()
}

/// Interruptible profile for the live activity pill tucked directly beneath
/// the DM avatar name: eases softly down on enter (`180ms`) and retracts
/// upward on exit (`130ms`).
pub fn activity_pill_presence() -> Presence {
    Presence::hidden().with_profile(
        Look {
            opacity: 0.,
            dy: -3.5,
            scale: 0.97,
        },
        Look {
            opacity: 0.,
            dy: -2.8,
            scale: 0.97,
        },
        ACTIVITY_IN,
        ACTIVITY_OUT,
        PresenceEase::OutStrong,
        PresenceEase::Out,
    )
}

/// A transcript row arriving live: fade and a 5 px rise over `ROW_ENTER`
/// on `ease_out_strong` (0.23, 1, 0.32, 1), its height opening on `glide_curve` (0.32, 0.72, 0, 1).
pub const ROW_ENTER: Duration = Duration::from_millis(220);
pub const ROW_OPEN: Duration = Duration::from_millis(200);
/// Removed or replaced: fade out over the first 60%, while the height
/// closes over all of it on `ease_in_out`, so content is gone before the space folds.
pub const ROW_EXIT: Duration = Duration::from_millis(180);
/// Activity changes paint at a fixed size; the answer never waits for it.
pub const ACTIVITY_FADE: Duration = Duration::from_millis(140);

pub fn activity_progress(elapsed: Duration, reduced: bool) -> Option<f32> {
    (!reduced && elapsed < ACTIVITY_FADE)
        .then(|| ease_out(elapsed.as_secs_f32() / ACTIVITY_FADE.as_secs_f32()))
}
/// Rows this close together are one burst, each `ROW_STAGGER` after the last.
pub const ROW_BURST: Duration = Duration::from_millis(100);
pub const ROW_STAGGER: Duration = Duration::from_millis(30);

/// A row mid entrance or exit: opacity, downward offset (px) and how much
/// of its natural height it takes (0..1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RowLook {
    pub opacity: f32,
    pub dy: f32,
    pub height: f32,
}

/// Accordion body and disclosure motion; trees and trace share this budget.
pub const FOLD_OPEN: Duration = Duration::from_millis(220);
pub const FOLD_CLOSE: Duration = Duration::from_millis(160);
pub const CHEVRON_OPEN: Duration = Duration::from_millis(160);
pub const CHEVRON_CLOSE: Duration = Duration::from_millis(120);

pub fn fold_duration(opening: bool, chevron: bool) -> Duration {
    match (opening, chevron) {
        (true, false) => FOLD_OPEN,
        (false, false) => FOLD_CLOSE,
        (true, true) => CHEVRON_OPEN,
        (false, true) => CHEVRON_CLOSE,
    }
}

pub fn fold_easing(opening: bool, progress: f32) -> f32 {
    if opening {
        ease_out_strong(progress)
    } else {
        ease_out(progress)
    }
}

/// Stateless version for folds rendered from transcript history stamps.
pub fn fold_fraction(opening: bool, elapsed_ms: f32, chevron: bool) -> f32 {
    let t = unit(elapsed_ms / fold_duration(opening, chevron).as_millis() as f32);
    let moved = fold_easing(opening, t);
    if opening { moved } else { 1. - moved }
}

/// The down-chevron's quarter turn from right (closed) to down (open).
pub fn chevron_radians(openness: f32) -> f32 {
    -std::f32::consts::FRAC_PI_2 * (1. - unit(openness))
}

/// A reversible fold for trees and other live disclosure controls.
#[derive(Clone, Copy, Debug)]
pub struct FoldMotion {
    at: Option<Instant>,
    from: f32,
    from_chevron: f32,
    to: f32,
}

impl FoldMotion {
    pub fn new(opening: bool) -> Self {
        let to = if opening { 1. } else { 0. };
        Self {
            at: None,
            from: 1. - to,
            from_chevron: 1. - to,
            to,
        }
    }

    pub fn opening(&self) -> bool {
        self.to > 0.5
    }

    /// The clock starts on the first frame that draws the motion.
    pub fn start(&mut self, now: Instant) {
        self.at.get_or_insert(now);
    }

    /// Back the other way, from wherever it is now.
    pub fn reverse(&mut self, now: Instant) {
        let (p, ch) = (self.content(now), self.chevron(now));
        *self = Self {
            at: self.at.map(|_| now),
            from: p,
            from_chevron: ch,
            to: 1. - self.to,
        };
    }

    fn run(&self, now: Instant, from: f32, full: Duration) -> f32 {
        let Some(at) = self.at else { return 0. };
        // A part-way reversal covers less ground in less time.
        let span = full.as_secs_f32() * (self.to - from).abs().max(0.35);
        (now.saturating_duration_since(at).as_secs_f32() / span).clamp(0., 1.)
    }

    fn eased(&self, k: f32, from: f32) -> f32 {
        let e = fold_easing(self.opening(), k);
        from + (self.to - from) * e
    }

    /// How far open the content is.
    pub fn content(&self, now: Instant) -> f32 {
        let k = self.run(now, self.from, fold_duration(self.opening(), false));
        self.eased(k, self.from)
    }

    /// How far open the chevron is (it settles a little sooner).
    pub fn chevron(&self, now: Instant) -> f32 {
        let k = self.run(
            now,
            self.from_chevron,
            fold_duration(self.opening(), true),
        );
        self.eased(k, self.from_chevron)
    }

    pub fn done(&self, now: Instant) -> bool {
        self.at.is_some()
            && self.run(now, self.from, fold_duration(self.opening(), false)) >= 1.
            && self.run(
                now,
                self.from_chevron,
                fold_duration(self.opening(), true),
            ) >= 1.
    }
}

/// The entrance of a row whose motion starts `at` (may be ahead, for the
/// stagger), at `now`. `None` once it rests, or under reduced motion.
pub fn row_enter(
    at: std::time::Instant,
    now: std::time::Instant,
    reduced: bool,
) -> Option<RowLook> {
    if reduced {
        return None;
    }
    let Some(elapsed) = now.checked_duration_since(at) else {
        return Some(RowLook {
            opacity: 0.,
            dy: 5.,
            height: 0.,
        });
    };
    if elapsed >= ROW_ENTER.max(ROW_OPEN) {
        return None;
    }
    let p = ease_out_strong((elapsed.as_secs_f32() / ROW_ENTER.as_secs_f32()).min(1.));
    let h = glide_curve((elapsed.as_secs_f32() / ROW_OPEN.as_secs_f32()).min(1.));
    Some(RowLook {
        opacity: p,
        dy: 5. * (1. - p),
        height: h,
    })
}

/// The exit of a row that started leaving `elapsed` ago. Reduce Motion
/// removes both its paint and space at once.
pub fn row_exit(elapsed: Duration, reduced: bool) -> Option<RowLook> {
    if reduced || elapsed >= ROW_EXIT {
        return Some(RowLook {
            opacity: 0.,
            dy: 0.,
            height: 0.,
        });
    }
    let t = elapsed.as_secs_f32() / ROW_EXIT.as_secs_f32();
    let fade = ease_out((t / 0.6).min(1.));
    Some(RowLook {
        opacity: 1. - fade,
        dy: 0.,
        height: 1. - ease_in_out(t),
    })
}

/// The "Latest" click's scroll: long enough to read as travel to the end.
pub const SCROLL_TO_END: Duration = Duration::from_millis(350);

/// Where a smooth scroll that began at `from` px (scroll top) stands
/// `elapsed` in, heading for `to` (re-read every frame, so content arriving
/// meanwhile moves the goal), and whether it has arrived. Ease-out.
pub fn scroll_glide(from: f32, to: f32, elapsed: Duration) -> (f32, bool) {
    let t = (elapsed.as_secs_f32() / SCROLL_TO_END.as_secs_f32()).clamp(0., 1.);
    (from + (to - from) * ease_out(t), t >= 1.)
}

/// A sidebar row moving to its new place in the order: long enough to read
/// as travel, short enough not to lag the click that caused it.
pub const REORDER: Duration = Duration::from_millis(300);

/// How far (px) a row that moved is still drawn from its new slot, `elapsed`
/// after the move began from `from` px away: ease-out to 0 over [`REORDER`].
/// Timestamp-driven, so the row element keeps its identity, and a second move
/// mid-flight starts from where the row is drawn, not where it was laid out.
pub fn reorder_offset(from: f32, elapsed: Duration, reduced: bool) -> f32 {
    if reduced || elapsed >= REORDER {
        return 0.;
    }
    from * (1. - ease_out(elapsed.as_secs_f32() / REORDER.as_secs_f32()))
}

/// Rise `lift` px into place over [`SPATIAL`] (negative: drop from above).
pub fn travel<E: IntoElement + Styled + 'static>(
    el: E,
    id: impl Into<ElementId>,
    lift: f32,
    reduced: bool,
) -> gpui::AnyElement {
    if reduced {
        return el.into_any_element();
    }
    el.with_animation(
        id,
        Animation::new(SPATIAL).with_easing(ease_out),
        move |el, delta| el.relative().top(zpx(lift * (1.0 - delta))),
    )
    .into_any_element()
}

/// Fade in over [`SPATIAL`], without moving.
pub fn fade_in<E: IntoElement + Styled + 'static>(
    el: E,
    id: impl Into<ElementId>,
    reduced: bool,
) -> gpui::AnyElement {
    if reduced {
        return el.into_any_element();
    }
    el.with_animation(
        id,
        Animation::new(SPATIAL).with_easing(ease_out),
        |el, delta| el.opacity(delta),
    )
    .into_any_element()
}

/// One frame of a settings drill-in. `t` is already eased (0 at the click,
/// 1 at rest). The child travels a full width, in from the right and back
/// out the same way. The parent only shifts [`DRILL_PARALLAX`] px, so it
/// reads as the page underneath. Reduced motion cuts: no travel.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DrillFrame {
    /// Parent offset in px. Negative is to the left.
    pub parent_x: f32,
    /// Child offset as a fraction of its own width. 1 is fully off to the right.
    pub child_shift: f32,
}

/// How far the page you came from slides while the new one covers it.
pub const DRILL_PARALLAX: f32 = 28.;

pub fn drill_frame(t: f32, leaving: bool, reduced: bool) -> DrillFrame {
    let t = t.clamp(0., 1.);
    if reduced {
        return DrillFrame {
            parent_x: 0.,
            child_shift: 0.,
        };
    }
    if leaving {
        DrillFrame {
            parent_x: -DRILL_PARALLAX * (1. - t),
            child_shift: t,
        }
    } else {
        DrillFrame {
            parent_x: -DRILL_PARALLAX * t,
            child_shift: 1. - t,
        }
    }
}

/// Pixel-locked `(spacer_w, right_offset)` for a right-side pane of settled
/// `width` at open fraction `k` (`0.0` hidden, `1.0` flush). Both the main
/// chat session spacer and the sliding drawer derive from the same rounded
/// visible width so the divider edge stays 1:1 with zero seam or overlap.
pub fn panel_slide_geometry(width: f32, k: f32) -> (f32, f32) {
    let visible = (width * unit(k)).round();
    (visible, visible - width)
}

/// Visibility (`0.0..=1.0`) for the main header's right-pane open button at
/// panel open fraction `k`. Tucks away in the first ~45% of opening and waits
/// until the closing drawer clears ~45% before fading back in, preventing
/// duplicate toggle buttons during the transition.
pub fn right_panel_trigger_vis(k: f32) -> f32 {
    (1.0 - unit(k) / 0.45).clamp(0.0, 1.0)
}

/// Smooth composer `max_w` across a right-pane slide (`k` in `0.0..=1.0`).
/// Interpolates between the settled closed and open widths so the composer
/// never hits the left gutter mid-slide and squeezes only its right edge at
/// the end of the motion.
pub fn composer_slide_max_w(available_closed: f32, available_open: f32, cap: f32, k: f32) -> f32 {
    let closed = available_closed.max(1.).min(cap);
    let open = available_open.max(1.).min(cap);
    closed + (open - closed) * unit(k)
}

/// Fade out over [`SPATIAL`].
pub fn vanish<E: IntoElement + Styled + 'static>(
    el: E,
    id: impl Into<ElementId>,
    reduced: bool,
) -> gpui::AnyElement {
    if reduced {
        return gpui::Empty.into_any_element();
    }
    el.with_animation(
        id,
        Animation::new(SPATIAL).with_easing(ease_out),
        |el, delta| el.opacity(1.0 - delta),
    )
    .into_any_element()
}

/// Quick exit: fade and drop a few px over [`FAST`]. For dismissals that should
/// leave faster than they arrived (selection bar, checkmarks).
pub fn dismiss<E: IntoElement + Styled + 'static>(
    el: E,
    id: impl Into<ElementId>,
    reduced: bool,
) -> gpui::AnyElement {
    if reduced {
        return gpui::Empty.into_any_element();
    }
    el.with_animation(
        id,
        Animation::new(FAST).with_easing(ease_out),
        |el, delta| el.opacity(1.0 - delta).relative().top(zpx(6. * delta)),
    )
    .into_any_element()
}

fn modal_card_frame(leaving: bool, eased: f32) -> (f32, f32) {
    if leaving {
        (1. - eased, 6. * eased)
    } else {
        (eased, 10. * (1. - eased))
    }
}

/// Top notices share a short drop from, and lift toward, their anchored edge.
pub const NOTICE_IN: Duration = Duration::from_millis(160);
pub const NOTICE_OUT: Duration = Duration::from_millis(120);

fn notice_frame(leaving: bool, eased: f32) -> (f32, f32) {
    let opacity = if leaving { 1. - eased } else { eased };
    (opacity, -6. * (1. - opacity))
}

pub fn notice<E: IntoElement + Styled + 'static>(
    content: E,
    id: impl Into<ElementId>,
    leaving: bool,
    reduced: bool,
) -> gpui::AnyElement {
    if reduced {
        return if leaving {
            gpui::Empty.into_any_element()
        } else {
            content.into_any_element()
        };
    }
    let (span, curve): (_, fn(f32) -> f32) = if leaving {
        (NOTICE_OUT, ease_out)
    } else {
        (NOTICE_IN, ease_out_strong)
    };
    content.with_animation(id, Animation::new(span).with_easing(curve), move |el, t| {
        let (opacity, dy) = notice_frame(leaving, t);
        el.opacity(opacity).relative().top(zpx(dy))
    })
    .into_any_element()
}

/// Reading time stays with the caller (e.g. a zoom notice resets its timer
/// on repeat). Only the leading and trailing visual windows are shared.
pub fn notice_at(total: Duration, progress: f32, continuing: bool) -> (f32, f32) {
    let elapsed = total.mul_f32(unit(progress));
    let remaining = total.saturating_sub(elapsed);
    if !continuing && elapsed < NOTICE_IN {
        notice_frame(false, ease_out_strong(elapsed.as_secs_f32() / NOTICE_IN.as_secs_f32()))
    } else if remaining < NOTICE_OUT {
        notice_frame(true, ease_out(1. - remaining.as_secs_f32() / NOTICE_OUT.as_secs_f32()))
    } else {
        (1., 0.)
    }
}

/// Blocking card motion, independent of the scrim. The caller owns focus and
/// lifetime, and omits the exit altogether for a keyboard dismissal.
pub fn modal_card<E: IntoElement + Styled + 'static>(
    card: E,
    id: impl Into<ElementId>,
    leaving: bool,
    reduced: bool,
) -> gpui::AnyElement {
    if reduced {
        return if leaving { gpui::Empty.into_any_element() } else { card.into_any_element() };
    }
    let (duration, ease): (_, fn(f32) -> f32) = if leaving {
        (MODAL_OUT, ease_out)
    } else {
        (MODAL_IN, ease_out_strong)
    };
    card.with_animation(id, Animation::new(duration).with_easing(ease), move |card, t| {
        let (opacity, dy) = modal_card_frame(leaving, t);
        card.opacity(opacity).relative().top(zpx(dy))
    })
    .into_any_element()
}

/// Only the backdrop wash animates. The child card does not inherit a
/// second fade. A retained modal blocks scroll until the caller unmounts it.
pub fn modal_scrim(
    el: gpui::Stateful<gpui::Div>,
    id: impl Into<ElementId>,
    leaving: bool,
    reduced: bool,
) -> gpui::AnyElement {
    let wash = move |k: f32| gpui::Hsla {
        h: 0.,
        s: 0.,
        l: 0.,
        a: MODAL_SCRIM_ALPHA * k,
    };
    let el = el.on_scroll(|_, _, cx| cx.stop_propagation());
    if reduced {
        return if leaving {
            gpui::Empty.into_any_element()
        } else {
            el.bg(wash(1.)).into_any_element()
        };
    }
    let (duration, from, to) = if leaving {
        (MODAL_OUT, 1., 0.)
    } else {
        (MODAL_IN, 0., 1.)
    };
    el.with_animation(
        id,
        Animation::new(duration).with_easing(ease_out),
        move |el, d| el.bg(wash(from + (to - from) * d)),
    )
    .into_any_element()
}

/// A skeleton block: `el` (sized and filled by the caller) with a soft
/// light band sweeping across it every 1.4 s. `phase` (0..1) offsets the
/// sweep so stacked blocks ripple instead of flashing in unison. Plain under
/// reduced motion.
pub fn shimmer(
    el: gpui::Div,
    id: impl Into<ElementId>,
    phase: f32,
    highlight: gpui::Hsla,
    reduced: bool,
) -> gpui::AnyElement {
    use gpui::{ParentElement, Styled};
    let el = el.relative().overflow_hidden();
    if reduced {
        return el.into_any_element();
    }
    let clear = gpui::Hsla { a: 0., ..highlight };
    let half = |from: gpui::Hsla, to: gpui::Hsla| {
        gpui::div().flex_1().h_full().bg(gpui::linear_gradient(
            90.,
            gpui::linear_color_stop(from, 0.),
            gpui::linear_color_stop(to, 1.),
        ))
    };
    let band = gpui::div()
        .absolute()
        .top_0()
        .bottom_0()
        .w(gpui::relative(0.6))
        .flex()
        .flex_row()
        .child(half(clear, highlight))
        .child(half(highlight, clear))
        .with_animation(
            id,
            Animation::new(SHIMMER)
                .repeat()
                .with_easing(move |t| (t + phase).fract()),
            |el, t| {
                // From fully off the left edge to fully off the right.
                el.left(gpui::relative(-0.6 + 1.8 * t))
            },
        );
    el.child(band).into_any_element()
}

/// Fade in while sliding `dx` px from the left (negative: from the right).
pub fn slide_x<E: IntoElement + Styled + 'static>(
    el: E,
    id: impl Into<ElementId>,
    dx: f32,
    duration: Duration,
    reduced: bool,
) -> gpui::AnyElement {
    if reduced {
        return el.into_any_element();
    }
    el.with_animation(
        id,
        Animation::new(duration).with_easing(ease_out),
        move |el, delta| el.opacity(delta).relative().left(zpx(dx * (1.0 - delta))),
    )
    .into_any_element()
}

/// A 4 px rise on [`ease_out_strong`]. For the one element the eye should
/// land on. gpui's scale is SVG-only, so this stays a rise. Reduced motion skips it.
pub fn settle<E: IntoElement + Styled + 'static>(
    el: E,
    id: impl Into<ElementId>,
    reduced: bool,
) -> gpui::AnyElement {
    if reduced {
        return el.into_any_element();
    }
    el.with_animation(
        id,
        Animation::new(BASE).with_easing(ease_out_strong),
        |el, delta| el.relative().top(zpx(4. * (1. - delta))),
    )
    .into_any_element()
}

/// Fade and rise in, the `index`-th of a list: each waits 35 ms more than
/// the one before (capped at 10), so a list cascades in. `id` must be new
/// for each load so it plays once per load, not on every render.
pub fn stagger_in<E: IntoElement + Styled + 'static>(
    el: E,
    id: impl Into<ElementId>,
    index: usize,
    reduced: bool,
) -> gpui::AnyElement {
    if reduced {
        return el.into_any_element();
    }
    let delay = index.min(10) as f32 * 35.;
    let length = BASE.as_millis() as f32;
    let total = Duration::from_millis((delay + length) as u64);
    el.with_animation(
        id,
        Animation::new(total).with_easing(move |t| {
            ease_out_strong(((t * (delay + length) - delay) / length).clamp(0., 1.))
        }),
        |el, delta| el.opacity(delta).relative().top(zpx(4. * (1. - delta))),
    )
    .into_any_element()
}

/// Breathing opacity for "running" indicators. Static under reduced motion.
pub fn pulse<E: IntoElement + Styled + 'static>(
    el: E,
    id: impl Into<ElementId>,
    reduced: bool,
) -> gpui::AnyElement {
    if reduced {
        return el.into_any_element();
    }
    el.with_animation(
        id,
        Animation::new(PULSE)
            .repeat()
            .with_easing(gpui::pulsating_between(0.35, 1.0)),
        |el, delta| el.opacity(delta),
    )
    .into_any_element()
}

/// A spinning icon. Static under reduced motion.
pub fn spin(
    icon: crate::icons::IconSvg,
    id: impl Into<ElementId>,
    reduced: bool,
) -> gpui::AnyElement {
    if reduced {
        return icon.into_any_element();
    }
    icon.with_animation(id, Animation::new(SPIN).repeat(), |icon, delta| {
        icon.with_transformation(Transformation::rotate(percentage(delta)))
    })
    .into_any_element()
}

/// Original diagonal opacity wave. Dot dimensions and positions stay fixed.
pub(crate) fn dot_grid_opacity(phase: f32, index: usize) -> f32 {
    let diagonal = (index / 3 + index % 3) as f32;
    let phase = (phase - diagonal / 5.).rem_euclid(1.);
    0.2 + 0.8 * ((phase * std::f32::consts::TAU).cos() * 0.5 + 0.5)
}

/// A 3×3 grid of dots with a brightness wave running corner to corner:
/// the turn's loader. 3 px dots, 2 px gaps (13 px). Static under reduced motion.
pub fn dot_grid(
    color: gpui::Hsla,
    id: impl Into<gpui::SharedString>,
    reduced: bool,
) -> gpui::AnyElement {
    dot_grid_at(color, id, 3., 2., reduced)
}

/// [`dot_grid`] with `dot` px dots and `gap` px gaps.
pub fn dot_grid_at(
    color: gpui::Hsla,
    id: impl Into<gpui::SharedString>,
    dot: f32,
    gap: f32,
    reduced: bool,
) -> gpui::AnyElement {
    let id: gpui::SharedString = id.into();
    let cell = || gpui::div().size(zpx(dot)).rounded_full().bg(color);
    let grid = |cell: &dyn Fn(usize) -> gpui::AnyElement| {
        gpui::div()
            .flex()
            .flex_col()
            .gap(zpx(gap))
            .children((0..3).map(|row| {
                gpui::div()
                    .flex()
                    .flex_row()
                    .gap(zpx(gap))
                    .children((0..3).map(|col| cell(row * 3 + col)))
            }))
    };
    if reduced {
        return grid(&|_| cell().opacity(0.6).into_any_element()).into_any_element();
    }
    grid(&|i| {
        cell()
            .with_animation(
                (id.clone(), i),
                Animation::new(DOT_GRID_PERIOD).repeat(),
                move |el, delta| el.opacity(dot_grid_opacity(delta, i)),
            )
            .into_any_element()
    })
    .into_any_element()
}

/// Panel activity uses the same four fixed strokes as modeling/shell.html.
/// Three light passes, then a solid mark without a perpetual frame request.
fn panel_stroke_opacity(elapsed_ms: f32, index: usize) -> f32 {
    let phase = ((elapsed_ms - index as f32 * 100.) / 1200.).clamp(0., 3.).fract();
    let wave = (phase * std::f32::consts::TAU).cos();
    0.7 + 0.3 * wave
}

pub fn panel_activity(
    id: impl Into<ElementId>,
    color: gpui::Hsla,
    reduced: bool,
) -> gpui::AnyElement {
    let mark = gpui::div().flex_none().flex().items_center().gap(zpx(2.));
    let draw = move |row: gpui::Div, progress: f32| {
        row.children([5., 10., 14., 8.].into_iter().enumerate().map(|(i, height)| {
            gpui::div()
                .w(zpx(2.))
                .h(zpx(height))
                .rounded_full()
                .bg(color)
                .opacity(panel_stroke_opacity(progress * 3900., i))
        }))
    };
    if reduced {
        return draw(mark, 1.).into_any_element();
    }
    mark.with_animation(id, Animation::new(Duration::from_millis(3900)), draw)
        .into_any_element()
}

/// Keep the middle bar tallest at rest and stagger the peaks while running.
pub fn activity_bars(id: &str, color: gpui::Hsla, reduced: bool) -> gpui::AnyElement {
    let bars = gpui::div().flex().items_center().gap(zpx(2.));
    let draw = move |row: gpui::Div, phase: f32| {
        row.children([-0.25, 0., 0.25].map(|offset| {
            let wave = ((phase + offset) * std::f32::consts::TAU).cos();
            gpui::div()
                .w(zpx(1.75))
                .h(zpx(6.5 + 2.5 * wave))
                .rounded_full()
                .bg(color)
        }))
    };
    if reduced {
        return draw(bars, 0.).into_any_element();
    }
    bars.with_animation(
        ElementId::Name(format!("session-activity-{id}").into()),
        Animation::new(PULSE).repeat(),
        draw,
    )
    .into_any_element()
}

/// A width that eases to a new target over [`SLOW`] (ease-out). Retargeting
/// mid-move starts from where it is now, so rapid changes never jump. The
/// frames themselves are drawn by a gpui animation keyed on [`Self::generation`]
/// running the same curve from [`Self::from`] to [`Self::to`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WidthTween {
    pub from: f32,
    pub to: f32,
    start: Option<std::time::Instant>,
    /// Bumped on every animated retarget; names the gpui animation.
    pub generation: u64,
}

impl WidthTween {
    /// Resting at `width`: the first render does not grow from 0.
    pub fn settled(width: f32) -> Self {
        Self {
            from: width,
            to: width,
            start: None,
            generation: 0,
        }
    }

    /// Where it is at `now`.
    pub fn value_at(&self, now: std::time::Instant) -> f32 {
        match self.start {
            Some(start) => {
                let t = (now.saturating_duration_since(start).as_secs_f32() / SLOW.as_secs_f32())
                    .clamp(0., 1.);
                self.from + (self.to - self.from) * ease_out(t)
            }
            None => self.to,
        }
    }

    /// Still moving at `now`.
    pub fn animating(&self, now: std::time::Instant) -> bool {
        self.start
            .is_some_and(|start| now.saturating_duration_since(start) < SLOW)
    }

    /// Head for `to`, from the current position. `animate: false` (reduced
    /// motion, or a re-measure of the same text) snaps. True when a new
    /// animation started.
    pub fn retarget(&mut self, to: f32, now: std::time::Instant, animate: bool) -> bool {
        if (to - self.to).abs() < 0.5 {
            return false;
        }
        if !animate {
            *self = Self {
                generation: self.generation,
                ..Self::settled(to)
            };
            return false;
        }
        self.from = self.value_at(now);
        self.to = to;
        self.start = Some(now);
        self.generation += 1;
        true
    }
}

/// A label that rolls (old out, new in, over [`SLOW`]) when its text
/// changes. Identical values never roll; a change while a roll is still
/// running swaps the incoming text and lets that same roll finish, rather
/// than restarting it with a half-faded label.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RollingLabel {
    pub now: String,
    pub prev: String,
    /// Rolls so far; names the roll animation (stable across re-renders).
    pub roll: u64,
    started: Option<std::time::Instant>,
}

impl RollingLabel {
    /// Show `label`. True when a new roll started. The first label, and any
    /// change with `animate` off (reduced motion), just appear.
    pub fn commit(&mut self, label: &str, at: std::time::Instant, animate: bool) -> bool {
        if label == self.now {
            return false;
        }
        let mid_roll = self
            .started
            .is_some_and(|s| at.saturating_duration_since(s) < SLOW);
        if self.now.is_empty() || !animate || mid_roll {
            self.now = label.to_string();
            return false;
        }
        self.prev = std::mem::replace(&mut self.now, label.to_string());
        self.roll += 1;
        self.started = Some(at);
        true
    }
}

/// A fraction for gpui's `relative()` / `percentage()`, which assert 0..=1:
/// clamped, and NaN or infinity (a 0/0 share, say) is 0.
pub fn unit(x: f32) -> f32 {
    if x.is_finite() { x.clamp(0., 1.) } else { 0. }
}

/// Duration of the Copy → Check spring enter and smooth return.
pub const COPY_SWAP_IN_MS: f32 = 280.;
pub const COPY_SWAP_OUT_MS: f32 = 180.;

/// Opacity and centered scale for the stacked Copy / Check icon swap.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CopySwapLook {
    pub copy_opacity: f32,
    pub copy_scale: f32,
    pub check_opacity: f32,
    pub check_scale: f32,
    pub animating: bool,
}

/// Sleek physical crossfade + subtle spring pop between Copy and Check driven by
/// `copied_at` so rapid clicks stay continuous and reduced motion cuts cleanly.
pub fn copy_swap_look(
    copied: bool,
    copied_at: Option<std::time::Instant>,
    now: std::time::Instant,
    reduced: bool,
) -> CopySwapLook {
    let rest = CopySwapLook {
        copy_opacity: 1.,
        copy_scale: 1.,
        check_opacity: 0.,
        check_scale: 0.82,
        animating: false,
    };
    if !copied {
        return rest;
    }
    let hold = crate::code_block::COPIED_HOLD_MS;
    let done = hold + COPY_SWAP_OUT_MS;
    let Some(at) = copied_at else {
        return CopySwapLook {
            copy_opacity: 0.,
            copy_scale: 0.82,
            check_opacity: 1.,
            check_scale: 1.,
            animating: false,
        };
    };
    let ms = now.saturating_duration_since(at).as_secs_f32() * 1000.;
    if reduced {
        let on = ms < done;
        return CopySwapLook {
            copy_opacity: if on { 0. } else { 1. },
            copy_scale: 1.,
            check_opacity: if on { 1. } else { 0. },
            check_scale: 1.,
            animating: false,
        };
    }
    if ms < COPY_SWAP_IN_MS {
        let s = spring((ms / COPY_SWAP_IN_MS).clamp(0., 1.));
        let fade = ease_out_strong((ms / 140.).min(1.));
        let overshoot = (s - 1.).max(0.);
        return CopySwapLook {
            copy_opacity: (1. - fade * 1.25).clamp(0., 1.),
            copy_scale: 1. - 0.18 * fade,
            check_opacity: ((fade - 0.12) / 0.88).clamp(0., 1.),
            check_scale: 0.72 + 0.28 * s + 0.50 * overshoot,
            animating: true,
        };
    }
    let (t, animating) = if ms < hold {
        (1., false)
    } else if ms < done {
        (1. - ease_out((ms - hold) / COPY_SWAP_OUT_MS), true)
    } else {
        (0., false)
    };
    CopySwapLook {
        copy_opacity: (1. - t * 1.25).clamp(0., 1.),
        copy_scale: 1. - 0.18 * t,
        check_opacity: ((t - 0.12) / 0.88).clamp(0., 1.),
        check_scale: 0.82 + 0.18 * t,
        animating,
    }
}

/// Vertical travel (logical px) for the Copy ↔ Copied label crossfade:
/// a subtle directional hint sized for compact caption-height pill triggers.
pub const COPY_LABEL_SHIFT: f32 = 5.;

/// One frame of a Copy ↔ Copied pill trigger: stacked icon spring swap,
/// directional label crossfade, and unified `progress` (`0.0` idle → `1.0`
/// copied) for width, text color, and subtle success wash interpolation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CopyPillLook {
    pub icon: CopySwapLook,
    pub progress: f32,
    pub copy_label_opacity: f32,
    pub copy_label_dy: f32,
    pub copied_label_opacity: f32,
    pub copied_label_dy: f32,
    pub animating: bool,
}

/// Timestamp-driven Copy ↔ Copied pill transition:
/// - Enter: strong ease-out (`cubic-bezier(0.23, 1, 0.32, 1)`) for the width,
///   tint, and directional label crossfade paired with [`copy_swap_look`]'s
///   spring check pop (stays under 300 ms).
/// - Hold: zero animation frames until [`crate::code_block::COPIED_HOLD_MS`].
/// - Exit: quicker `ease_out` reversal (`COPY_SWAP_OUT_MS`) matching entry
///   spatial direction.
/// - Reduced motion: instant state cut with zero movement or scale.
pub fn copy_pill_look(
    copied: bool,
    copied_at: Option<std::time::Instant>,
    now: std::time::Instant,
    reduced: bool,
) -> CopyPillLook {
    let icon = copy_swap_look(copied, copied_at, now, reduced);
    let rest = CopyPillLook {
        icon,
        progress: 0.,
        copy_label_opacity: 1.,
        copy_label_dy: 0.,
        copied_label_opacity: 0.,
        copied_label_dy: COPY_LABEL_SHIFT,
        animating: false,
    };
    if !copied {
        return rest;
    }
    let hold = crate::code_block::COPIED_HOLD_MS;
    let done = hold + COPY_SWAP_OUT_MS;
    let Some(at) = copied_at else {
        return CopyPillLook {
            icon,
            progress: 1.,
            copy_label_opacity: 0.,
            copy_label_dy: -COPY_LABEL_SHIFT,
            copied_label_opacity: 1.,
            copied_label_dy: 0.,
            animating: false,
        };
    };
    let ms = now.saturating_duration_since(at).as_secs_f32() * 1000.;
    if reduced {
        let on = ms < done;
        return CopyPillLook {
            icon,
            progress: if on { 1. } else { 0. },
            copy_label_opacity: if on { 0. } else { 1. },
            copy_label_dy: 0.,
            copied_label_opacity: if on { 1. } else { 0. },
            copied_label_dy: 0.,
            animating: false,
        };
    }
    if ms < COPY_SWAP_IN_MS {
        let progress = ease_out_strong((ms / 200.).min(1.));
        let out_p = ease_out_strong((ms / 110.).min(1.));
        let in_p = ease_out_strong(((ms - 35.).max(0.) / 165.).min(1.));
        return CopyPillLook {
            icon,
            progress,
            copy_label_opacity: (1. - out_p).clamp(0., 1.),
            copy_label_dy: -COPY_LABEL_SHIFT * out_p,
            copied_label_opacity: in_p,
            copied_label_dy: COPY_LABEL_SHIFT * (1. - in_p),
            animating: true,
        };
    }
    if ms < hold {
        return CopyPillLook {
            icon,
            progress: 1.,
            copy_label_opacity: 0.,
            copy_label_dy: -COPY_LABEL_SHIFT,
            copied_label_opacity: 1.,
            copied_label_dy: 0.,
            animating: false,
        };
    }
    if ms < done {
        let rel = ms - hold;
        let e = ease_out((rel / COPY_SWAP_OUT_MS).clamp(0., 1.));
        let out_p = ease_out((rel / (COPY_SWAP_OUT_MS * 0.6)).min(1.));
        let in_p = ease_out(
            ((rel - COPY_SWAP_OUT_MS * 0.25).max(0.) / (COPY_SWAP_OUT_MS * 0.75)).min(1.),
        );
        return CopyPillLook {
            icon,
            progress: (1. - e).clamp(0., 1.),
            copy_label_opacity: in_p,
            copy_label_dy: -COPY_LABEL_SHIFT * (1. - in_p),
            copied_label_opacity: (1. - out_p).clamp(0., 1.),
            copied_label_dy: COPY_LABEL_SHIFT * out_p,
            animating: true,
        };
    }
    rest
}

#[cfg(test)]
mod tests {
    #[test]
    fn panel_activity_staggers_then_settles() {
        for i in 0..4 {
            let delay = i as f32 * 100.;
            assert_eq!(super::panel_stroke_opacity(delay, i), 1.);
            assert!((super::panel_stroke_opacity(delay + 600., i) - 0.4).abs() < 0.001);
            assert_eq!(super::panel_stroke_opacity(3900., i), 1.);
        }
    }

    #[test]
    fn unit_is_always_a_fraction() {
        for (x, want) in [
            (0.5, 0.5),
            (-0.25, 0.),
            (1.7, 1.),
            (f32::NAN, 0.),
            (f32::INFINITY, 0.),
            (f32::NEG_INFINITY, 0.),
        ] {
            assert_eq!(super::unit(x), want, "{x}");
        }
        // The strong ease-out never leaves 0..=1, even fed out-of-range input.
        for x in [-1., 0., 0.3, 1., 2., f32::NAN] {
            let y = super::unit(super::ease_out_strong(super::unit(x)));
            assert!((0. ..=1.).contains(&y));
        }
    }
    use super::*;

    #[test]
    fn anchored_popovers_follow_their_trigger_and_cut_without_motion() {
        assert_eq!(POPOVER_IN, Duration::from_millis(150));
        assert_eq!(POPOVER_OUT, Duration::from_millis(100));
        assert_eq!(popover_phase(None, false), PopoverPhase::Enter);
        assert_eq!(popover_phase(Some(7), false), PopoverPhase::Exit(7));
        assert_eq!(popover_phase(None, true), PopoverPhase::Visible);
        assert_eq!(popover_phase(Some(7), true), PopoverPhase::Gone);
        for (up, offset) in [(true, 4.), (false, -4.)] {
            assert_eq!(popover_frame(up, false, 0.), (0., offset));
            assert_eq!(popover_frame(up, false, 1.), (1., 0.));
            assert_eq!(popover_frame(up, true, 0.), (1., 0.));
            assert_eq!(popover_frame(up, true, 1.), (0., offset));
        }
        let (entry_opacity, entry_y) = popover_frame(true, false, ease_out_strong(0.5));
        let (exit_opacity, exit_y) = popover_frame(false, true, ease_out(0.5));
        assert!(entry_opacity > 0.8 && entry_y > 0. && entry_y < 1.);
        assert!(exit_opacity < 0.2 && exit_y < -3. && exit_y > -4.);
        assert_eq!(popover_at_ms(75., true, false), (entry_opacity, entry_y));
        assert_eq!(popover_at_ms(50., false, true), (exit_opacity, exit_y));
        assert_eq!(popover_at_ms(150., true, false), (1., 0.));
        assert_eq!(popover_at_ms(100., false, true), (0., -4.));
    }

    #[test]
    fn top_notices_share_their_edge_and_keep_the_reading_hold() {
        let hold = Duration::from_millis(1300);
        assert_eq!(notice_at(hold, 0., false), (0., -6.));
        assert_eq!(notice_at(hold, 0., true), (1., 0.));
        assert_eq!(notice_at(hold, 0.55, false), (1., 0.));
        assert_eq!(notice_at(hold, 1., false), (0., -6.));
    }

    #[test]
    fn blocking_cards_share_direction_and_motion_budget() {
        assert_eq!(MODAL_IN, Duration::from_millis(180));
        assert_eq!(MODAL_OUT, Duration::from_millis(120));
        assert_eq!(modal_card_frame(false, 0.), (0., 10.));
        assert_eq!(modal_card_frame(false, 1.), (1., 0.));
        assert_eq!(modal_card_frame(true, 0.), (1., 0.));
        assert_eq!(modal_card_frame(true, 1.), (0., 6.));
        assert_eq!(MODAL_SCRIM_ALPHA, 0.36);
        assert_eq!(LIGHTBOX_SCRIM_ALPHA, 0.85);
    }

    #[test]
    fn settings_detail_uses_current_navigation_only() {
        let now = std::time::Instant::now();
        assert_eq!(DETAIL_NAV, Duration::from_millis(200));
        assert!(detail_nav_is_current(Some(now), now, false));
        assert!(!detail_nav_is_current(Some(now), now, true));
        assert!(!detail_nav_is_current(None, now, false));
        assert!(!detail_nav_is_current(
            Some(now),
            now + Duration::from_millis(220),
            false
        ));
    }

    #[test]
    fn rows_enter_with_a_glide_and_leave_collapsing() {
        let t0 = std::time::Instant::now();
        let ms = |n| Duration::from_millis(n);
        let start = row_enter(t0, t0, false).unwrap();
        assert_eq!((start.opacity, start.height), (0., 0.));
        assert!((start.dy - 5.).abs() < 1e-4);
        // A staggered row waits closed.
        assert_eq!(row_enter(t0 + ms(30), t0, false).unwrap().opacity, 0.);
        let mid = row_enter(t0, t0 + ms(110), false).unwrap();
        assert!(
            mid.opacity > 0.6 && mid.height > 0.6 && mid.dy < 2.,
            "{mid:?}"
        );
        assert_eq!(row_enter(t0, t0 + ROW_ENTER, false), None);
        assert_eq!(row_enter(t0, t0, true), None);
        // Content fades ahead of the space closing.
        let out = row_exit(ms(75), false).unwrap();
        assert!(out.opacity < 0.3 && out.height > 0.5, "{out:?}");
        assert_eq!(row_exit(ms(110), false).unwrap().opacity, 0.);
        assert_eq!(row_exit(ROW_EXIT, false).unwrap().height, 0.);
        let cut = row_exit(ms(0), true).unwrap();
        assert_eq!((cut.opacity, cut.dy, cut.height), (0., 0., 0.));
    }

    #[test]
    fn pill_presence_enters_exits_and_reverses_from_where_it_is() {
        let t0 = std::time::Instant::now();
        let ms = |n| Duration::from_millis(n);
        let near = |a: Look, b: Look| {
            (a.opacity - b.opacity).abs() < 1e-4
                && (a.dy - b.dy).abs() < 1e-3
                && (a.scale - b.scale).abs() < 1e-4
        };
        let mut p = Presence::hidden();
        assert!(!p.mounted(t0));
        p.set(true, t0, false);
        assert_eq!(p.look_at(t0), PILL_ENTER_FROM);
        let mid = p.look_at(t0 + ms(60));
        assert!(
            mid.opacity > 0.3 && mid.opacity < 1. && mid.dy > 0. && mid.scale <= 1.,
            "{mid:?}"
        );
        assert!(near(p.look_at(t0 + PILL_IN), Look::REST));
        assert!(!p.animating(t0 + PILL_IN));

        // Hide halfway in: start from the drawn look, stay mounted, not interactive.
        let flip = t0 + ms(60);
        p.set(false, flip, false);
        assert!(near(p.look_at(flip), mid));
        assert!(p.leaving(flip + ms(10)) && p.mounted(flip + ms(10)));
        // Less to undo, so less time than a full exit.
        let gone = flip + PILL_OUT.mul_f32(mid.opacity) + ms(1);
        assert!(!p.mounted(gone));
        assert!(near(p.look_at(gone), PILL_EXIT_TO));

        // Show again mid-exit: reverses from the current look.
        let mut q = Presence::hidden();
        q.set(true, t0, false);
        q.set(false, t0 + PILL_IN, false);
        let half = t0 + PILL_IN + ms(90);
        let drawn = q.look_at(half);
        q.set(true, half, false);
        assert!(near(q.look_at(half), drawn));
        assert!(q.shown() && !q.leaving(half));

        let mut r = Presence::hidden();
        r.set(true, t0, true);
        assert_eq!(r.look_at(t0), Look::REST);
        r.set(false, t0, true);
        assert!(!r.mounted(t0));
    }

    #[test]
    fn same_target_presence_settles_when_reduction_changes_mid_flight() {
        let t0 = Instant::now();
        let mid_entry = t0 + Duration::from_millis(35);
        let mut presence = Presence::hidden();
        presence.set(true, t0, false);
        assert!(presence.animating(mid_entry));
        assert_ne!(presence.look_at(mid_entry), Look::REST);

        presence.set(true, mid_entry, true);
        assert!(presence.mounted(mid_entry));
        assert!(!presence.animating(mid_entry));
        assert_eq!(presence.look_at(mid_entry), Look::REST);
        presence.set(true, mid_entry, false);
        assert!(!presence.animating(mid_entry), "entry cannot replay");

        presence.set(false, mid_entry, false);
        let mid_exit = mid_entry + Duration::from_millis(30);
        assert!(presence.leaving(mid_exit));
        presence.set(false, mid_exit, true);
        assert!(!presence.mounted(mid_exit));
        assert!(!presence.animating(mid_exit));
        presence.set(false, mid_exit, false);
        assert!(!presence.mounted(mid_exit), "exit cannot remount");
    }

    #[test]
    fn studio_modal_and_find_bar_profiles_are_asymmetric_and_interruptible() {
        let t0 = Instant::now();
        let ms = Duration::from_millis;

        // Studio modal: 220ms rise in, faster 150ms settle out.
        assert!(STUDIO_MODAL_OUT < STUDIO_MODAL_IN);
        let mut modal = studio_modal_presence();
        modal.set(true, t0, false);
        let start = modal.look_at(t0);
        assert_eq!(start.opacity, 0.);
        assert!(start.dy > 0.);
        let mid = t0 + ms(70);
        let drawn = modal.look_at(mid);
        assert!(drawn.opacity > 0. && drawn.opacity < 1.);
        assert!(drawn.dy > 0. && drawn.dy < start.dy);
        // Interrupt mid-entry -> dismiss continues from live state with zero jump.
        modal.set(false, mid, false);
        let rev = modal.look_at(mid);
        assert!((rev.opacity - drawn.opacity).abs() < 1e-4);
        assert!((rev.dy - drawn.dy).abs() < 1e-4);
        assert!(modal.leaving(mid));
        assert!(!modal.mounted(mid + STUDIO_MODAL_OUT));

        // Find bar: emerges down from header (negative dy), retreats upward, cuts on reduced motion.
        assert!(FIND_OUT < FIND_IN);
        let mut find = find_bar_presence();
        find.set(true, t0, false);
        assert!(find.look_at(t0).dy < 0.);
        assert_eq!(find.look_at(t0 + FIND_IN), Look::REST);
        find.set(false, t0 + FIND_IN, false);
        assert!(find.look_at(t0 + FIND_IN + FIND_OUT).dy < 0.);
        find.set(true, t0, true);
        assert_eq!(find.look_at(t0), Look::REST);
        find.set(false, t0, true);
        assert!(!find.mounted(t0));

        // Activity pill: shorter retreat on exit, interrupts cleanly mid-entry.
        assert!(ACTIVITY_OUT < ACTIVITY_IN);
        let mut pill = activity_pill_presence();
        pill.set(true, t0, false);
        assert!(pill.look_at(t0).dy < 0.);
        assert_eq!(pill.look_at(t0 + ACTIVITY_IN), Look::REST);
        let p_mid = t0 + ms(60);
        let p_drawn = pill.look_at(p_mid);
        pill.set(false, p_mid, false);
        assert!((pill.look_at(p_mid).opacity - p_drawn.opacity).abs() < 1e-4);
        assert!(!pill.mounted(p_mid + ACTIVITY_OUT));
        pill.set(true, t0, true);
        assert_eq!(pill.look_at(t0), Look::REST);
        pill.set(false, t0, true);
        assert!(!pill.mounted(t0));

        // Text swap: outgoing exits faster upward (-4.2px), incoming glides from below (+4.2px).
        assert!(ACTIVITY_TEXT_OUT < ACTIVITY_TEXT_IN);
        let (o0, oy0, i0, iy0, m0) = activity_text_swap_frame(Duration::ZERO);
        assert_eq!((o0, oy0, i0, iy0, m0), (1., 0., 0., 4.2, true));
        let (o_out, oy_out, i_out, iy_out, m_out) = activity_text_swap_frame(ACTIVITY_TEXT_OUT);
        assert_eq!(o_out, 0.);
        assert_eq!(oy_out, -4.2);
        assert!(i_out > 0. && i_out < 1.);
        assert!(iy_out > 0. && iy_out < 4.2);
        assert!(m_out);
        let (o_end, _, i_end, iy_end, m_end) = activity_text_swap_frame(ACTIVITY_TEXT_IN);
        assert_eq!((o_end, i_end, iy_end, m_end), (0., 1., 0., false));
    }

    #[test]
    fn scroll_glide_eases_out_and_tracks_a_moving_end() {
        let ms = |n| Duration::from_millis(n);
        assert_eq!(scroll_glide(100., 900., ms(0)), (100., false));
        let (mid, done) = scroll_glide(100., 900., ms(175));
        assert!(!done && mid > 500. && mid < 900., "{mid}");
        // The end grew meanwhile: it lands on the new end.
        assert_eq!(scroll_glide(100., 1200., SCROLL_TO_END), (1200., true));
    }

    #[test]
    fn reorder_glide_eases_out_to_rest_and_cuts_when_reduced() {
        let ms = |n| Duration::from_millis(n);
        assert_eq!(reorder_offset(-40., ms(0), false), -40.);
        let mid = reorder_offset(-40., ms(150), false);
        assert!(
            mid > -10. && mid < 0.,
            "ease-out covers most of the way early: {mid}"
        );
        assert_eq!(reorder_offset(-40., REORDER, false), 0.);
        assert_eq!(reorder_offset(-40., ms(0), true), 0.);
        assert!(REORDER >= ms(250) && REORDER <= ms(350));
    }

    #[test]
    fn glide_curve_starts_moving_and_lands() {
        assert!(glide_curve(0.0).abs() < 1e-4);
        assert!((glide_curve(1.0) - 1.0).abs() < 1e-4);
        // Moving from the first frame, but gentler than a cubic ease-out.
        let first = glide_curve(0.04);
        assert!(
            first > 0.02 && first < ease_out(0.04),
            "first frame {first}"
        );
        // Monotonic.
        assert!(
            (1..=100).all(|i| glide_curve(i as f32 / 100.) >= glide_curve((i - 1) as f32 / 100.))
        );
    }

    #[test]
    fn spring_overshoots_a_little_then_settles() {
        assert_eq!(spring(0.0), 0.0);
        assert_eq!(spring(1.0), 1.0);
        let peak = (0..=100)
            .map(|i| spring(i as f32 / 100.0))
            .fold(0.0, f32::max);
        assert!(peak > 1.03 && peak < 1.09, "overshoot {peak}");
        // Nearly home well before the end: the tail doesn't wobble visibly.
        assert!((spring(0.85) - 1.0).abs() < 0.01);
    }

    #[test]
    fn one_shots_stay_under_the_ceiling_and_ease_out_lands() {
        for d in [FAST, BASE, SLOW] {
            assert!(d <= Duration::from_millis(200));
        }
        assert_eq!(ease_out(0.0), 0.0);
        assert_eq!(ease_out(1.0), 1.0);
        // Front-loaded: more than half the travel in the first third.
        assert!(ease_out(1.0 / 3.0) > 0.6);
    }

    #[test]
    fn panel_slide_is_a_long_solid_travel() {
        assert!(PANEL_OPEN <= Duration::from_millis(300));
        assert!(PANEL_CLOSE < PANEL_OPEN);
        assert_eq!(drawer_curve(0.), 0.);
        assert_eq!(drawer_curve(1.), 1.);
        assert!(drawer_curve(0.5) > 0.8);
        assert_eq!(panel_slide_geometry(400., 0.), (0., -400.));
        assert_eq!(panel_slide_geometry(400., 0.5), (200., -200.));
        assert_eq!(panel_slide_geometry(400., 1.), (400., 0.));
        assert_eq!(panel_slide_geometry(400., 1.5), (400., 0.));
        for k in [0.0, 0.13, 0.333, 0.5, 0.77, 1.0] {
            let (spacer_w, right_offset) = panel_slide_geometry(481., k);
            assert_eq!(spacer_w, 481. + right_offset);
        }

        assert_eq!(right_panel_trigger_vis(0.), 1.);
        assert_eq!(right_panel_trigger_vis(0.45), 0.);
        assert_eq!(right_panel_trigger_vis(1.), 0.);
        let mid = right_panel_trigger_vis(0.225);
        assert!((mid - 0.5).abs() < 1e-4, "{mid}");

        // Wide window: stays at cap.
        assert_eq!(composer_slide_max_w(1500., 900., 728., 0.5), 728.);
        // Crossing cap: interpolates linearly across k so the right edge never squeezes late.
        assert_eq!(composer_slide_max_w(1248., 710., 728., 0.), 728.);
        assert_eq!(composer_slide_max_w(1248., 710., 728., 0.5), 719.);
        assert_eq!(composer_slide_max_w(1248., 710., 728., 1.), 710.);
    }

    #[test]
    fn drill_enters_from_the_right_and_leaves_the_same_way() {
        let start = drill_frame(0., false, false);
        assert_eq!(start.child_shift, 1.);
        assert_eq!(start.parent_x, 0.);
        let rest = drill_frame(1., false, false);
        assert_eq!(rest.child_shift, 0.);
        assert_eq!(rest.parent_x, -DRILL_PARALLAX);
        // Back starts where forward landed, then reverses out to the right.
        let leave = drill_frame(0., true, false);
        assert_eq!(leave, rest);
        let gone = drill_frame(1., true, false);
        assert_eq!(gone.child_shift, 1.);
        assert_eq!(gone.parent_x, 0.);
        assert_eq!(drill_frame(0.4, false, true).child_shift, 0.);
        assert_eq!(drill_frame(0.4, true, true).parent_x, 0.);
    }

    #[test]
    fn width_tween_settles_retargets_from_current_and_snaps_when_asked() {
        use std::time::{Duration, Instant};
        let t0 = Instant::now();
        let mut w = WidthTween::settled(60.);
        assert_eq!(w.value_at(t0), 60.);
        assert!(!w.animating(t0));
        assert!(!w.retarget(60.2, t0, true), "sub-pixel change is ignored");

        assert!(w.retarget(160., t0, true));
        assert_eq!(w.value_at(t0), 60.);
        let mid = t0 + Duration::from_millis(100);
        let at_mid = w.value_at(mid);
        assert!(at_mid > 60. && at_mid < 160.);
        assert!(
            at_mid > 110.,
            "ease-out is past halfway at half time: {at_mid}"
        );
        assert_eq!(w.value_at(t0 + SLOW), 160.);

        // Retarget mid-move: continues from where it is, no jump.
        assert!(w.retarget(100., mid, true));
        assert_eq!(w.from, at_mid);
        assert_eq!(w.value_at(mid), at_mid);
        assert_eq!(w.generation, 2);
        assert!(w.animating(mid));
        assert_eq!(w.value_at(mid + SLOW), 100.);

        // Reduced motion snaps.
        assert!(!w.retarget(40., mid, false));
        assert_eq!(w.value_at(mid), 40.);
        assert!(!w.animating(mid));
    }

    #[test]
    fn rolling_label_dedupes_and_retargets_mid_roll() {
        use std::time::{Duration, Instant};
        let t0 = Instant::now();
        let mut l = RollingLabel::default();
        assert!(!l.commit("a", t0, true));
        assert!(!l.commit("a", t0, true));
        assert!(l.commit("b", t0, true));
        // Mid-roll: same roll continues toward the newest text.
        assert!(!l.commit("c", t0 + Duration::from_millis(50), true));
        assert_eq!((l.prev.as_str(), l.now.as_str(), l.roll), ("a", "c", 1));
        assert!(l.commit("d", t0 + SLOW + Duration::from_millis(1), true));
        assert_eq!((l.prev.as_str(), l.roll), ("c", 2));
        assert!(
            !l.commit("e", t0 + SLOW * 3, false),
            "reduced motion just swaps"
        );
        assert_eq!(l.now, "e");
    }

    #[test]
    fn copy_swap_crossfades_with_scale_and_cuts_for_reduced_motion() {
        let t0 = std::time::Instant::now();
        let at = |ms| copy_swap_look(true, Some(t0), t0 + Duration::from_millis(ms), false);
        let rest = copy_swap_look(false, Some(t0), t0, false);
        assert_eq!(rest.copy_opacity, 1.);
        assert_eq!(rest.check_opacity, 0.);
        assert!(!rest.animating);

        let mid = at(40);
        assert!(mid.animating);
        assert!(mid.check_opacity > 0. && mid.check_opacity < 1.);
        assert!(mid.copy_scale < 1. && mid.copy_scale > 0.82);

        let peak = (0..=COPY_SWAP_IN_MS as u64)
            .step_by(10)
            .map(|ms| at(ms).check_scale)
            .fold(0.0, f32::max);
        assert!(
            peak > 1.03 && peak < 1.07,
            "subtle spring overshoot: {peak}"
        );

        let held = at(320);
        assert_eq!(held.copy_opacity, 0.);
        assert_eq!(held.check_opacity, 1.);
        assert_eq!(held.check_scale, 1.);
        assert!(!held.animating);

        let out = at(crate::code_block::COPIED_HOLD_MS as u64 + 60);
        assert!(out.animating);
        assert!(out.copy_opacity > 0. && out.check_opacity < 1.);

        let done = at(crate::code_block::COPIED_HOLD_MS as u64 + 200);
        assert!(!done.animating);
        assert_eq!(done.copy_opacity, 1.);
        assert_eq!(done.check_opacity, 0.);

        let reduced = copy_swap_look(true, Some(t0), t0 + Duration::from_millis(40), true);
        assert!(!reduced.animating);
        assert_eq!((reduced.copy_scale, reduced.check_scale), (1., 1.));
        assert_eq!((reduced.copy_opacity, reduced.check_opacity), (0., 1.));
    }

    #[test]
    fn copy_pill_crossfades_label_width_and_reverses_cleanly() {
        let t0 = std::time::Instant::now();
        let at = |ms| copy_pill_look(true, Some(t0), t0 + Duration::from_millis(ms), false);

        let rest = copy_pill_look(false, Some(t0), t0, false);
        assert_eq!(rest.progress, 0.);
        assert_eq!(rest.copy_label_opacity, 1.);
        assert_eq!(rest.copied_label_opacity, 0.);
        assert!(!rest.animating);

        let mid_in = at(70);
        assert!(mid_in.animating);
        assert!(mid_in.progress > 0. && mid_in.progress < 1.);
        assert!(mid_in.copy_label_dy < 0., "Copy lifts upward on exit");
        assert!(mid_in.copied_label_dy > 0., "Copied rises from below");
        assert!(mid_in.copied_label_opacity > 0. && mid_in.copied_label_opacity < 1.);

        let held = at(320);
        assert!(!held.animating);
        assert_eq!(held.progress, 1.);
        assert_eq!(held.copy_label_opacity, 0.);
        assert_eq!(held.copied_label_opacity, 1.);
        assert_eq!(held.copied_label_dy, 0.);

        let mid_out = at(crate::code_block::COPIED_HOLD_MS as u64 + 75);
        assert!(mid_out.animating);
        assert!(mid_out.progress > 0. && mid_out.progress < 1.);
        assert!(mid_out.copied_label_dy > 0., "Copied exits downward");
        assert!(mid_out.copy_label_dy < 0., "Copy returns from above");

        let done = at(crate::code_block::COPIED_HOLD_MS as u64 + 200);
        assert!(!done.animating);
        assert_eq!(done.progress, 0.);
        assert_eq!(done.copy_label_opacity, 1.);
        assert_eq!(done.copied_label_opacity, 0.);

        let reduced = copy_pill_look(true, Some(t0), t0 + Duration::from_millis(40), true);
        assert!(!reduced.animating);
        assert_eq!(reduced.progress, 1.);
        assert_eq!((reduced.copy_label_dy, reduced.copied_label_dy), (0., 0.));
        assert_eq!(
            (reduced.copy_label_opacity, reduced.copied_label_opacity),
            (0., 1.)
        );
    }
}
