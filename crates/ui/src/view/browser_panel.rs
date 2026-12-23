//! Browser pane: pages beside the chat, for the app an agent is building.
//! It slides in from the right edge; the live page (a native view on macOS)
//! is moved, clipped and faded with it every frame, so it never lags behind.
//! Drag its left edge to resize; double-click the edge to reset.
//!
//! Tabs: each holds its own page. Each chat's agent works in a tab of its
//! own (see `browser_agent.rs`), so tabs the user opens are never driven;
//! the pane shows the open chat's tab, and other chats' tabs stay out of
//! the strip. File previews open in a tab each. The strip shows once there
//! are two.

#[path = "browser_agent.rs"]
mod agent;
#[path = "modeling.rs"]
mod modeling;

use crate::view::tooltip::TooltipExt;
use std::time::{Duration, Instant};

use gpui::{
    Animation, AnimationExt as _, AnyElement, ClickEvent, Context, ElementId, Entity, FocusHandle,
    Focusable as _, FontWeight, IntoElement, KeyDownEvent, KeyUpEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ScrollEvent, Window, div, prelude::*, px, relative,
};
use gpui_base::input::InputState;
use keel_theme::Tokens;

use super::{KeelWindow, icon_button};
use crate::browser::agent::ConsoleLog;
use crate::browser::{PageState, normalize_address};
use crate::hover_fade::HoverFadeExt;
use crate::icons::Icon;
use crate::motion::{
    BASE, FAST, RollingLabel, SLOW, SPIN, WidthTween, ease_out, ease_out_strong,
    glide_curve,
};
use crate::style::{HEADER_HEIGHT, KeelStyled, RADIUS_LG, SMALL, c, zpx};
use agent::{AgentTab, BrowserControlState};

/// The page card's inset from the pane edges, and its border.
const PAGE_INSET: f32 = 6.;
/// Addresses the empty pane offers: the usual dev-server ports.
const QUICK: [&str; 3] = ["localhost:3000", "localhost:5173", "localhost:8080"];

pub(super) struct BrowserPanel {
    pub(super) address: Entity<InputState>,
    pub(super) focus: FocusHandle,
    /// Never empty; `active` is the one shown (and `tabs[0]` stays dormant
    /// until the user or agent claims a Browser tab).
    pub(super) tabs: Vec<BrowserTab>,
    pub(super) active: usize,
    next_tab: u64,
    /// Ended sessions, so the start screen replays its entrance after one.
    sessions: u64,
    /// The window, so host requests run with one even when nothing renders.
    pub(super) handle: gpui::AnyWindowHandle,
    /// Agent script sequence numbers (a reply is matched to its job).
    seq: u64,
    /// The chat the pane last followed, to show its tab after a switch.
    shown_chat: Option<String>,
    /// Last host request: the header's "browsing in the background" dot.
    pub(super) agent_at: Option<Instant>,
    /// Last agent op or pane close, for [`PARK_AFTER`].
    idle_since: Option<Instant>,
    park_task: Option<gpui::Task<()>>,
    /// Isolated viewport entity so CEF frames and cursor updates don't rebuild `KeelWindow`.
    viewport: Entity<BrowserViewportView>,
    /// Isolated progress & settle-sweep entity so loading animations don't rebuild `KeelWindow`.
    load_bar: Entity<BrowserLoadBarView>,
    /// Isolated floating capsule HUD showing agent control and the Take over / Hand back trigger.
    control_hud: Entity<BrowserControlHudView>,
    /// Cached per-tab spinner entities so rotating tab icons don't rebuild `KeelWindow`.
    pub(super) spinners: std::collections::HashMap<u64, Entity<SpinIconView>>,
    /// Last state synced to `viewport` (`(page_ptr, cursor, guarded)`) to skip no-op updates.
    last_viewport: Option<(usize, gpui::CursorStyle, bool)>,
    /// Last state synced to `load_bar` to skip no-op updates.
    last_load_bar: Option<LoadBarSnapshot>,
    /// Last state synced to `control_hud` to skip no-op updates.
    last_hud: Option<ControlHudSnapshot>,
}

/// Snapshot driving [`BrowserLoadBarView`], compared before updating the entity.
#[derive(Clone, PartialEq)]
struct LoadBarSnapshot {
    tokens: Tokens,
    reduced: bool,
    tab_id: u64,
    loading: bool,
    bar: (f32, f32, u64),
    bar_done: bool,
    layout_line: Option<(u64, Option<Instant>)>,
}

/// Isolated entity rendering the thin 2px loading bar and layout-settle sweep under the toolbar.
#[derive(Default)]
pub(super) struct BrowserLoadBarView {
    state: Option<LoadBarSnapshot>,
}

impl BrowserLoadBarView {
    fn sync(&mut self, next: LoadBarSnapshot, cx: &mut Context<Self>) {
        if self.state.as_ref() != Some(&next) {
            self.state = Some(next);
            cx.notify();
        }
    }
}

impl gpui::Render for BrowserLoadBarView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let host = div().id("browser-load-bar").relative().size_full();
        let Some(state) = &self.state else {
            return host;
        };
        let t = state.tokens;
        let bar_el = if state.loading || state.bar_done {
            let (from, to, n) = state.bar;
            let done = state.bar_done;
            let line = div()
                .absolute()
                .left_0()
                .bottom_0()
                .h(px(2.))
                .rounded_r(px(1.))
                .bg(c(t.accent));
            if state.reduced {
                (!done).then(|| line.w(relative(to)).into_any_element())
            } else {
                let duration = if done { BASE * 2 } else { SLOW };
                Some(
                    line.with_animation(
                        ElementId::Name(format!("browser-bar-{}-{n}", state.tab_id).into()),
                        gpui::Animation::new(duration).with_easing(ease_out),
                        move |el, d| {
                            // Width and completion fade share the already eased progress.
                            el.w(relative(from + (to - from) * d))
                                .opacity(if done { 1. - d } else { 1. })
                        },
                    )
                    .into_any_element(),
                )
            }
        } else {
            None
        };

        let layout_el = state.layout_line.map(|(n, leaving)| {
            let segment = div()
                .absolute()
                .top_0()
                .h_full()
                .w(relative(0.28))
                .rounded_r(px(1.))
                .bg(c(t.accent));
            let segment = if state.reduced {
                segment.left_0().into_any_element()
            } else {
                segment
                    .with_animation(
                        ElementId::Name(format!("browser-settle-sweep-{n}").into()),
                        Animation::new(SPIN).repeat(),
                        |el, d| el.left(relative(0.72 * d)),
                    )
                    .into_any_element()
            };
            let track = div()
                .absolute()
                .left_0()
                .right_0()
                .bottom_0()
                .h(px(2.))
                .overflow_hidden()
                .child(segment);
            if state.reduced || leaving.is_none() {
                track.into_any_element()
            } else {
                track
                    .with_animation(
                        ElementId::Name(format!("browser-settle-out-{n}").into()),
                        Animation::new(FAST).with_easing(ease_out_strong),
                        |el, d| el.opacity(1. - d),
                    )
                    .into_any_element()
            }
        });

        host.children(bar_el).children(layout_el)
    }
}

/// Isolated spinning tab indicator so tab loading animation doesn't rebuild `KeelWindow`.
pub(super) struct SpinIconView {
    id: u64,
    reduced: bool,
}

impl SpinIconView {
    fn new(id: u64, reduced: bool) -> Self {
        Self { id, reduced }
    }
}

impl gpui::Render for SpinIconView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id(("right-tab-spin-host", self.id as usize))
            .flex_none()
            .child(crate::motion::spin(
                Icon::Spinner.el(zpx(13.)),
                ("right-tab-spin", self.id as usize),
                self.reduced,
            ))
    }
}

/// Duration of the viewport-guard nudge when clicking while the agent is in control.
const HUD_NUDGE_DUR: Duration = Duration::from_millis(320);
/// Capsule HUD enters gently and exits sooner. Reduced motion cuts both.
const HUD_ENTER: Duration = Duration::from_millis(220);
const HUD_EXIT: Duration = Duration::from_millis(140);
const HUD_ENTER_DY: f32 = 14.;
const HUD_EXIT_DY: f32 = 10.;
const HUD_MODE_SWAP: Duration = Duration::from_millis(180);
const HUD_ROLL_TRAVEL: f32 = 5.;

/// Timestamp-driven, interruptible entry/exit state for the browser capsule HUD.
/// Entry rises smoothly on [`glide_curve`]; exit drops back along the same path
/// on [`ease_out`]. Reversing mid-flight continues from the live `(opacity, dy)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct HudPresence {
    shown: bool,
    from_opacity: f32,
    from_dy: f32,
    at: Option<Instant>,
    duration: Duration,
    reduced: bool,
}

impl Default for HudPresence {
    fn default() -> Self {
        Self::hidden()
    }
}

impl HudPresence {
    pub(super) fn hidden() -> Self {
        Self {
            shown: false,
            from_opacity: 0.,
            from_dy: HUD_EXIT_DY,
            at: None,
            duration: HUD_EXIT,
            reduced: false,
        }
    }

    pub(super) fn cut(&mut self) {
        self.shown = false;
        self.from_opacity = 0.;
        self.from_dy = if self.reduced { 0. } else { HUD_EXIT_DY };
        self.at = None;
    }

    pub(super) fn animating(&self, now: Instant) -> bool {
        self.at
            .is_some_and(|at| now.saturating_duration_since(at) < self.duration)
    }

    pub(super) fn mounted(&self, now: Instant) -> bool {
        self.shown || self.animating(now)
    }

    pub(super) fn leaving(&self, now: Instant) -> bool {
        !self.shown && self.animating(now)
    }

    /// Returns `(opacity, dy_px)` at `now`. Positive `dy_px` shifts downward
    /// toward the bottom edge of the page card.
    pub(super) fn look_at(&self, now: Instant) -> (f32, f32) {
        let (target_opacity, target_dy) = if self.shown {
            (1., 0.)
        } else if self.reduced {
            (0., 0.)
        } else {
            (0., HUD_EXIT_DY)
        };
        let Some(at) = self.at else {
            return (target_opacity, target_dy);
        };
        let raw = (now.saturating_duration_since(at).as_secs_f32() / self.duration.as_secs_f32())
            .clamp(0., 1.);
        if raw >= 1. {
            return (target_opacity, target_dy);
        }
        if self.shown {
            let move_e = glide_curve(raw);
            // Opacity settles over the first ~72% so the capsule reads crisply
            // before its deceleration tail finishes.
            let fade_e = ease_out_strong((raw / 0.72).min(1.));
            (
                self.from_opacity + (1. - self.from_opacity) * fade_e,
                self.from_dy * (1. - move_e),
            )
        } else {
            let e = ease_out(raw);
            (
                self.from_opacity * (1. - e),
                self.from_dy + (HUD_EXIT_DY - self.from_dy) * e,
            )
        }
    }

    pub(super) fn set(&mut self, shown: bool, now: Instant, reduced: bool) {
        self.reduced = reduced;
        if reduced {
            self.shown = shown;
            self.from_opacity = if shown { 1. } else { 0. };
            self.from_dy = 0.;
            self.at = None;
            return;
        }
        if shown == self.shown {
            return;
        }
        let (cur_opacity, cur_dy) = if self.mounted(now) {
            self.look_at(now)
        } else {
            (0., HUD_ENTER_DY)
        };
        self.shown = shown;
        self.from_opacity = cur_opacity;
        self.from_dy = cur_dy;
        let full = if shown { HUD_ENTER } else { HUD_EXIT };
        let target_opacity = if shown { 1. } else { 0. };
        let dist = (target_opacity - cur_opacity).abs().clamp(0.05, 1.);
        self.duration = full.mul_f32(dist).max(Duration::from_millis(1));
        self.at = Some(now);
    }
}

/// Compute `(dy_px, highlight_0_to_1)` for a viewport-guard nudge at `elapsed`.
/// Under Reduce Motion the existing control stays still; neither effect is painted.
pub(super) fn hud_nudge_frame(elapsed: Duration, reduced: bool) -> (f32, f32) {
    if reduced || elapsed >= HUD_NUDGE_DUR {
        return (0., 0.);
    }
    let t = (elapsed.as_secs_f32() / HUD_NUDGE_DUR.as_secs_f32()).clamp(0., 1.);
    let highlight = (1. - ease_out(t)).clamp(0., 1.);
    let dy = -3. * (t * std::f32::consts::PI).sin() * (1. - t);
    (dy, highlight)
}

/// Settle the label and width without leaving an old roll or tween to replay
/// when normal motion is restored. Keep the generations for the next real change.
fn settle_hud_label(
    roll: &mut RollingLabel,
    width: &mut Option<WidthTween>,
    label: &str,
    target_w: f32,
    now: Instant,
) {
    if roll.now == label
        && roll.prev.is_empty()
        && width.is_some_and(|current| current.to == target_w && !current.animating(now))
    {
        return;
    }
    let roll_generation = roll.roll;
    *roll = RollingLabel::default();
    roll.roll = roll_generation;
    roll.commit(label, now, false);

    let mut settled = WidthTween::settled(target_w);
    settled.generation = width.map_or(0, |current| current.generation);
    *width = Some(settled);
}

/// Snapshot driving [`BrowserControlHudView`], compared before updating the entity.
#[derive(Clone, PartialEq)]
struct ControlHudSnapshot {
    tokens: Tokens,
    reduced: bool,
    tab_id: u64,
    mode: BrowserControlState,
    op_label: Option<&'static str>,
    show_page: bool,
}

/// Isolated floating capsule HUD inside `browser-page`: shows when the agent
/// is driving the page and gives a 1-click "Take over" / "Hand back" trigger.
pub(super) struct BrowserControlHudView {
    state: Option<ControlHudSnapshot>,
    presence: HudPresence,
    nudge_at: Option<Instant>,
    label_roll: RollingLabel,
    label_w: Option<WidthTween>,
    label_cur_w: f32,
    label_prev_w: f32,
    mode_is_agent: Option<bool>,
    mode_swap_at: Option<Instant>,
    mode_gen: u64,
    parent: gpui::WeakEntity<KeelWindow>,
}

impl BrowserControlHudView {
    fn new(parent: gpui::WeakEntity<KeelWindow>) -> Self {
        Self {
            state: None,
            presence: HudPresence::hidden(),
            nudge_at: None,
            label_roll: RollingLabel::default(),
            label_w: None,
            label_cur_w: 0.,
            label_prev_w: 0.,
            mode_is_agent: None,
            mode_swap_at: None,
            mode_gen: 0,
            parent,
        }
    }

    fn sync(&mut self, next: ControlHudSnapshot, cx: &mut Context<Self>) {
        if self.state.as_ref() != Some(&next) {
            let switched_tab = self.state.as_ref().is_some_and(|s| s.tab_id != next.tab_id);
            if switched_tab {
                self.nudge_at = None;
                self.label_roll = RollingLabel::default();
                self.label_w = None;
                self.label_cur_w = 0.;
                self.label_prev_w = 0.;
                self.mode_is_agent = None;
                self.mode_swap_at = None;
            } else if !matches!(next.mode, BrowserControlState::AgentInControl { .. }) {
                self.nudge_at = None;
            }
            self.state = Some(next);
            cx.notify();
        }
    }

    pub(super) fn trigger_nudge(&mut self, cx: &mut Context<Self>) {
        if self.state.as_ref().is_none_or(|state| state.reduced) {
            return;
        }
        self.nudge_at = Some(Instant::now());
        cx.notify();
    }
}

impl gpui::Render for BrowserControlHudView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        let Some(state) = self.state.clone() else {
            self.presence.cut();
            return div().id("browser-control-hud").into_any_element();
        };

        let want = state.show_page && state.mode != BrowserControlState::None;
        let was_mounted = self.presence.mounted(now);
        self.presence.set(want, now, state.reduced);
        if state.reduced {
            // Stop any decorative frame loop already in flight when the setting changes.
            self.nudge_at = None;
            self.mode_swap_at = None;
        }

        let (nudge_dy, nudge_hi) = match self.nudge_at {
            Some(at) => {
                let elapsed = now.saturating_duration_since(at);
                if elapsed >= HUD_NUDGE_DUR {
                    self.nudge_at = None;
                    (0., 0.)
                } else {
                    hud_nudge_frame(elapsed, state.reduced)
                }
            }
            None => (0., 0.),
        };

        if !self.presence.mounted(now) {
            self.label_roll = RollingLabel::default();
            self.label_w = None;
            self.label_cur_w = 0.;
            self.label_prev_w = 0.;
            self.mode_is_agent = None;
            self.mode_swap_at = None;
            return div().id("browser-control-hud").into_any_element();
        }

        let t = state.tokens;
        let (look_opacity, look_dy) = self.presence.look_at(now);
        let leaving = self.presence.leaving(now);
        let is_agent = matches!(state.mode, BrowserControlState::AgentInControl { .. });
        let busy = matches!(
            state.mode,
            BrowserControlState::AgentInControl { busy: true }
        );

        if want {
            match self.mode_is_agent {
                Some(prev) if prev != is_agent => {
                    self.mode_is_agent = Some(is_agent);
                    self.mode_gen += 1;
                    self.mode_swap_at = if was_mounted && !state.reduced {
                        Some(now)
                    } else {
                        None
                    };
                }
                None => {
                    self.mode_is_agent = Some(is_agent);
                    self.mode_swap_at = None;
                }
                _ => {}
            }
        }

        let swap_progress = self.mode_swap_at.and_then(|at| {
            let elapsed = now.saturating_duration_since(at);
            if elapsed >= HUD_MODE_SWAP {
                self.mode_swap_at = None;
                None
            } else {
                Some(ease_out_strong(
                    (elapsed.as_secs_f32() / HUD_MODE_SWAP.as_secs_f32()).clamp(0., 1.),
                ))
            }
        });

        let status_label: String = if is_agent {
            if busy {
                match state.op_label {
                    Some(op) => format!("Keel is {}", op.to_ascii_lowercase()),
                    None => "Keel is working".into(),
                }
            } else {
                "Keel is in control".into()
            }
        } else {
            "You're in control".into()
        };

        let target_w =
            super::composer_view::measure_label(window, &status_label, FontWeight::MEDIUM);
        if state.reduced {
            settle_hud_label(
                &mut self.label_roll,
                &mut self.label_w,
                &status_label,
                target_w,
                now,
            );
        } else {
            let label_changed =
                !self.label_roll.now.is_empty() && status_label != self.label_roll.now;
            let animate_inner = was_mounted && !leaving;
            match &mut self.label_w {
                None => self.label_w = Some(WidthTween::settled(target_w)),
                Some(tween) => {
                    tween.retarget(target_w, now, label_changed && animate_inner);
                }
            }
            if self.label_roll.commit(&status_label, now, animate_inner) {
                self.label_prev_w = self.label_cur_w;
            }
        }
        self.label_cur_w = target_w;
        let width = self.label_w.expect("set above");
        let width_moving = width.animating(now) && !state.reduced;

        if !state.reduced
            && (self.presence.animating(now)
                || self.nudge_at.is_some()
                || swap_progress.is_some()
                || width_moving)
        {
            window.request_animation_frame();
        }

        let dot_color = match swap_progress {
            Some(p) => {
                let from = c(if is_agent { t.success } else { t.info });
                let to = c(if is_agent { t.info } else { t.success });
                from.blend(to.opacity(p))
            }
            None => c(if is_agent { t.info } else { t.success }),
        };

        let mark = if busy {
            crate::motion::panel_activity(
                ("browser-hud-activity", state.tab_id as usize),
                dot_color,
                state.reduced,
            )
        } else {
            div()
                .flex_none()
                .w(zpx(14.))
                .flex()
                .justify_center()
                .child(div().size(zpx(6.)).rounded_full().bg(dot_color))
                .into_any_element()
        };

        let roll_h = SMALL.line;
        let roll_anim = || Animation::new(SLOW).with_easing(ease_out);
        let spacer = div().h(zpx(roll_h));
        let spacer = if width_moving {
            let (from, to) = (width.from, width.to);
            spacer
                .with_animation(
                    ("browser-hud-label-w", width.generation as usize),
                    roll_anim(),
                    move |el, d| el.w(px(from + (to - from) * d)),
                )
                .into_any_element()
        } else {
            spacer.w(px(target_w)).into_any_element()
        };
        let label_line = |text: String, w: f32| {
            div()
                .absolute()
                .top_0()
                .left_0()
                .h(zpx(roll_h))
                .w(px(w))
                .flex()
                .items_center()
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .t_small()
                .font_weight(FontWeight::MEDIUM)
                .text_color(c(t.text))
                .child(text)
        };
        let label_frame = div()
            .id("browser-control-status")
            .role(gpui::Role::Status)
            .aria_label(status_label.clone())
            .relative()
            .flex_shrink(1.)
            .min_w_0()
            .max_w_full()
            .h(zpx(roll_h))
            .overflow_hidden()
            .child(spacer);
        let roll_n = self.label_roll.roll as usize;
        let label_el: AnyElement = if self.label_roll.prev.is_empty() || state.reduced {
            label_frame
                .child(label_line(status_label, target_w).when(!width_moving, |d| d.max_w_full()))
                .into_any_element()
        } else {
            label_frame
                .child(
                    label_line(status_label, target_w)
                        .when(!width_moving, |d| d.max_w_full())
                        .with_animation(
                            ("browser-hud-roll", roll_n * 2 + 1),
                            roll_anim(),
                            |el, d| el.top(zpx(HUD_ROLL_TRAVEL * (1. - d))).opacity(d),
                        ),
                )
                .child(
                    label_line(self.label_roll.prev.clone(), self.label_prev_w).with_animation(
                        ("browser-hud-roll", roll_n * 2),
                        roll_anim(),
                        |el, d| {
                            el.top(zpx(-HUD_ROLL_TRAVEL * d))
                                .opacity((1. - d * 1.5).max(0.))
                        },
                    ),
                )
                .into_any_element()
        };

        let tab_id = state.tab_id;
        let swap_y = swap_progress.map_or(0., |p| 2. * (1. - p));
        let swap_op = swap_progress.unwrap_or(1.);
        let action_btn: AnyElement = if is_agent {
            let tip_label = "Stop agent and take manual control";
            div()
                .id(("browser-takeover-btn", self.mode_gen as usize))
                .flex_none()
                .relative()
                .top(px(nudge_dy + swap_y))
                .opacity(swap_op)
                .h(zpx(24.))
                .px(zpx(10.))
                .rounded(zpx(8.))
                .bg(c(t.accent))
                .border_1()
                .border_color(if nudge_hi > 0.01 {
                    c(t.info).opacity(0.9 * nudge_hi)
                } else {
                    gpui::transparent_black()
                })
                .flex()
                .flex_row()
                .items_center()
                .gap(zpx(5.))
                .t_small()
                .font_weight(FontWeight::MEDIUM)
                .text_color(c(t.text_on_accent))
                .when(!leaving, |b| {
                    b.cursor_pointer()
                        .hover_fade(c(t.accent_hover), Some(c(t.accent).opacity(0.84)))
                        .keel_tooltip(move |_, cx| {
                            cx.new(|_| super::tooltip::Tip::new(tip_label, t)).into()
                        })
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            cx.stop_propagation();
                            let _ = this.parent.update(cx, |kw, cx| {
                                if let Some(ix) = kw.browser.tab_ix(tab_id) {
                                    kw.take_over_browser_tab(ix, window, cx);
                                }
                            });
                        }))
                })
                .child(Icon::PointerClick.el(zpx(11.)))
                .child("Take over")
                .into_any_element()
        } else {
            let tip_label = "Return browser control to the agent";
            div()
                .id(("browser-handback-btn", self.mode_gen as usize))
                .flex_none()
                .relative()
                .top(px(swap_y))
                .opacity(swap_op)
                .h(zpx(24.))
                .px(zpx(10.))
                .rounded(zpx(8.))
                .bg(c(t.surface))
                .border_1()
                .border_color(c(t.border))
                .flex()
                .flex_row()
                .items_center()
                .gap(zpx(5.))
                .t_small()
                .font_weight(FontWeight::MEDIUM)
                .text_color(c(t.text))
                .when(!leaving, |b| {
                    b.cursor_pointer()
                        .hover_fade(c(t.hover), Some(c(t.selected)))
                        .keel_tooltip(move |_, cx| {
                            cx.new(|_| super::tooltip::Tip::new(tip_label, t)).into()
                        })
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            cx.stop_propagation();
                            let _ = this.parent.update(cx, |kw, cx| {
                                if let Some(ix) = kw.browser.tab_ix(tab_id) {
                                    kw.hand_back_browser_tab(ix, window, cx);
                                }
                            });
                        }))
                })
                .child(Icon::Agent.el(zpx(11.)))
                .child("Hand back")
                .into_any_element()
        };

        let capsule_border = if nudge_hi > 0.01 {
            c(t.border).blend(c(t.info).opacity(0.65 * nudge_hi))
        } else {
            c(t.border)
        };

        let capsule = div()
            .id("browser-control-hud")
            .max_w_full()
            .h(zpx(34.))
            .pl(zpx(12.))
            .pr(zpx(5.))
            .floating_surface(t)
            .rounded(zpx(12.))
            .border_color(capsule_border)
            .opacity(look_opacity)
            .flex()
            .flex_row()
            .items_center()
            .gap(zpx(10.))
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(7.))
                    .child(mark)
                    .child(label_el),
            )
            .child(action_btn);

        div()
            .id("browser-control-hud-anchor")
            .absolute()
            .left_0()
            .right_0()
            .bottom(px(12. - look_dy))
            .px_3()
            .flex()
            .flex_row()
            .justify_center()
            .child(capsule)
            .into_any_element()
    }
}

/// Isolated CEF viewport entity so 60fps browser paints and cursor changes don't rebuild `KeelWindow`.
pub(super) struct BrowserViewportView {
    page: Option<std::rc::Rc<crate::browser::NativePage>>,
    cursor: gpui::CursorStyle,
    guarded: bool,
    focus: FocusHandle,
    hud: Entity<BrowserControlHudView>,
    parent: gpui::WeakEntity<KeelWindow>,
}

impl BrowserViewportView {
    fn new(
        focus: FocusHandle,
        hud: Entity<BrowserControlHudView>,
        parent: gpui::WeakEntity<KeelWindow>,
    ) -> Self {
        Self {
            page: None,
            cursor: gpui::CursorStyle::Arrow,
            guarded: false,
            focus,
            hud,
            parent,
        }
    }

    fn set_state(
        &mut self,
        page: Option<std::rc::Rc<crate::browser::NativePage>>,
        cursor: gpui::CursorStyle,
        guarded: bool,
        cx: &mut Context<Self>,
    ) {
        self.page = page;
        self.cursor = cursor;
        self.guarded = guarded;
        cx.notify();
    }

    fn notify_frame(
        &mut self,
        page: std::rc::Rc<crate::browser::NativePage>,
        cursor: gpui::CursorStyle,
        guarded: bool,
        cx: &mut Context<Self>,
    ) {
        self.page = Some(page);
        self.cursor = cursor;
        self.guarded = guarded;
        cx.notify();
    }
}

impl gpui::Render for BrowserViewportView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(native) = self.page.clone() else {
            return div().id("browser-viewport").size_full().into_any_element();
        };
        let page_prep = std::rc::Rc::downgrade(&native);
        let page_paint = std::rc::Rc::downgrade(&native);
        let focus = self.focus.clone();
        let focus_prep = focus.clone();
        let guarded = self.guarded;
        div()
            .id("browser-viewport")
            .relative()
            .size_full()
            .cursor(if guarded {
                gpui::CursorStyle::Arrow
            } else {
                self.cursor
            })
            .track_focus(&focus)
            .key_context(crate::keys::BROWSER_VIEWPORT)
            .on_action(
                cx.listener(|this, _: &gpui_base::input::Copy, _window, cx| {
                    if !this.guarded
                        && let Some(native) = &this.page
                    {
                        native.copy();
                        cx.stop_propagation();
                    }
                }),
            )
            .on_action(cx.listener(|this, _: &gpui_base::input::Cut, _window, cx| {
                if !this.guarded
                    && let Some(native) = &this.page
                {
                    native.cut();
                    cx.stop_propagation();
                }
            }))
            .on_action(
                cx.listener(|this, _: &gpui_base::input::Paste, _window, cx| {
                    if !this.guarded
                        && let Some(native) = &this.page
                    {
                        native.paste();
                        cx.stop_propagation();
                    }
                }),
            )
            .on_action(cx.listener(
                |this, _: &crate::keys::BrowserPasteAndMatchStyle, _window, cx| {
                    if !this.guarded
                        && let Some(native) = &this.page
                    {
                        native.paste_and_match_style();
                        cx.stop_propagation();
                    }
                },
            ))
            .on_action(
                cx.listener(|this, _: &gpui_base::input::SelectAll, _window, cx| {
                    if !this.guarded
                        && let Some(native) = &this.page
                    {
                        native.select_all();
                        cx.stop_propagation();
                    }
                }),
            )
            .on_action(
                cx.listener(|this, _: &gpui_base::input::Undo, _window, cx| {
                    if !this.guarded
                        && let Some(native) = &this.page
                    {
                        native.undo();
                        cx.stop_propagation();
                    }
                }),
            )
            .on_action(
                cx.listener(|this, _: &gpui_base::input::Redo, _window, cx| {
                    if !this.guarded
                        && let Some(native) = &this.page
                    {
                        native.redo();
                        cx.stop_propagation();
                    }
                }),
            )
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, _window, cx| {
                if !this.guarded
                    && let Some(native) = &this.page
                    && native.handle_key_down(event)
                {
                    cx.stop_propagation();
                }
            }))
            .capture_key_up(cx.listener(|this, event: &KeyUpEvent, _window, cx| {
                if !this.guarded
                    && let Some(native) = &this.page
                    && native.handle_key_up(event)
                {
                    cx.stop_propagation();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    if this.guarded {
                        this.hud.update(cx, |hud, cx| hud.trigger_nudge(cx));
                        cx.stop_propagation();
                        return;
                    }
                    let was_focused = this.focus.is_focused(window);
                    window.focus(&this.focus, cx);
                    if !was_focused {
                        cx.notify();
                        let _ = this.parent.update(cx, |_, cx| cx.notify());
                    }
                    if let Some(native) = &this.page {
                        native.handle_mouse_down(
                            event.position,
                            MouseButton::Left,
                            event.modifiers,
                            event.click_count,
                        );
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    if this.guarded {
                        this.hud.update(cx, |hud, cx| hud.trigger_nudge(cx));
                        cx.stop_propagation();
                        return;
                    }
                    let was_focused = this.focus.is_focused(window);
                    window.focus(&this.focus, cx);
                    if !was_focused {
                        cx.notify();
                        let _ = this.parent.update(cx, |_, cx| cx.notify());
                    }
                    if let Some(native) = &this.page {
                        native.handle_mouse_down(
                            event.position,
                            MouseButton::Right,
                            event.modifiers,
                            event.click_count,
                        );
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    if this.guarded {
                        this.hud.update(cx, |hud, cx| hud.trigger_nudge(cx));
                        cx.stop_propagation();
                        return;
                    }
                    let was_focused = this.focus.is_focused(window);
                    window.focus(&this.focus, cx);
                    if !was_focused {
                        cx.notify();
                        let _ = this.parent.update(cx, |_, cx| cx.notify());
                    }
                    if let Some(native) = &this.page {
                        native.handle_mouse_down(
                            event.position,
                            MouseButton::Middle,
                            event.modifiers,
                            event.click_count,
                        );
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Navigate(gpui::NavigationDirection::Back),
                cx.listener(|this, _: &MouseDownEvent, window, cx| {
                    if this.guarded {
                        cx.stop_propagation();
                        return;
                    }
                    window.focus(&this.focus, cx);
                    if let Some(native) = &this.page {
                        native.history(false);
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Navigate(gpui::NavigationDirection::Forward),
                cx.listener(|this, _: &MouseDownEvent, window, cx| {
                    if this.guarded {
                        cx.stop_propagation();
                        return;
                    }
                    window.focus(&this.focus, cx);
                    if let Some(native) = &this.page {
                        native.history(true);
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event: &MouseUpEvent, _window, _cx| {
                    if !this.guarded
                        && let Some(native) = &this.page
                    {
                        native.handle_mouse_up(
                            event.position,
                            MouseButton::Left,
                            event.modifiers,
                            event.click_count,
                        );
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, event: &MouseUpEvent, _window, _cx| {
                    if !this.guarded
                        && let Some(native) = &this.page
                    {
                        native.handle_mouse_up_outside(
                            event.position,
                            MouseButton::Left,
                            event.modifiers,
                            event.click_count,
                        );
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Right,
                cx.listener(|this, event: &MouseUpEvent, _window, _cx| {
                    if !this.guarded
                        && let Some(native) = &this.page
                    {
                        native.handle_mouse_up(
                            event.position,
                            MouseButton::Right,
                            event.modifiers,
                            event.click_count,
                        );
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Middle,
                cx.listener(|this, event: &MouseUpEvent, _window, _cx| {
                    if !this.guarded
                        && let Some(native) = &this.page
                    {
                        native.handle_mouse_up(
                            event.position,
                            MouseButton::Middle,
                            event.modifiers,
                            event.click_count,
                        );
                    }
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _window, _cx| {
                if !this.guarded
                    && let Some(native) = &this.page
                {
                    native.handle_mouse_move(event.position, event.modifiers, event.pressed_button);
                }
            }))
            .on_hover(cx.listener(|this, hovered: &bool, window, _cx| {
                if !this.guarded
                    && !*hovered
                    && let Some(native) = &this.page
                {
                    native.handle_mouse_leave(window.mouse_position(), window.modifiers());
                }
            }))
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _window, _cx| {
                if this.guarded {
                    return;
                }
                if let Some(native) = &this.page {
                    native.handle_scroll_wheel(event.position, event.delta, event.modifiers);
                }
            }))
            .child(
                gpui::canvas(
                    move |bounds, window, _cx| {
                        if let Some(page) = page_prep.upgrade() {
                            let scale = window.scale_factor();
                            page.set_scale_factor(scale);
                            page.set_focus(!guarded && focus_prep.is_focused(window));
                            page.sync(bounds, bounds, 1.0, false);
                        }
                    },
                    move |bounds, _, window, _cx| {
                        if let Some(page) = page_paint.upgrade() {
                            for old in page.take_dropped_frames() {
                                let _ = window.drop_image(old);
                            }
                            // Always emit the live image. GPUI may retain this
                            // canvas's paint independently of the transition
                            // overlay, so an empty paint can otherwise survive
                            // the handoff on static pages.
                            if let Some(img) = page.render_frame() {
                                // Dragging deliberately scales the bitmap. A
                                // settled viewport must never stretch a stale paint.
                                let src = if page.is_drag_resizing() || page.frame_matches_layout()
                                {
                                    bounds
                                } else {
                                    browser_image_bounds(bounds, &img, window.scale_factor(), true)
                                };
                                let _ = window.paint_image(
                                    bounds,
                                    src,
                                    Default::default(),
                                    img,
                                    0,
                                    false,
                                );
                            }
                        }
                    },
                )
                .absolute()
                .inset_0(),
            )
            .into_any_element()
    }
}

/// One tab: its page and what the toolbar shows for it.
pub(super) struct BrowserTab {
    pub(super) id: u64,
    pub(super) page: PageState,
    /// Progress bar: from, to, generation (each step replays its glide).
    bar: (f32, f32, u64),
    /// The load finished: the bar fills and fades.
    bar_done: bool,
    pub(super) error: Option<String>,
    /// A local file shown as a self-contained HTML data URL.
    preview: Option<std::path::PathBuf>,
    /// Ignore older file reads, even if the same card was clicked twice.
    preview_seq: u64,
    teammate_preview_chat: Option<String>,
    /// Manually opened web tab for one teammate conversation. Not an agent tab.
    teammate_user_chat: Option<String>,
    /// A local modeling canvas belongs to one chat, like its agent tab.
    pub(super) modeling_chat: Option<String>,
    modeling_poster: Option<std::path::PathBuf>,
    modeling_revision: Option<std::path::PathBuf>,
    _modeling: Option<gpui::Task<()>>,
    pub(super) native: Option<std::rc::Rc<crate::browser::NativePage>>,
    _events: Option<gpui::Task<()>>,
    _pump: Option<gpui::Task<()>>,
    /// The last web page (not a file preview).
    web_url: Option<String>,
    /// The page was unloaded after [`PARK_AFTER`] idle with the pane closed;
    /// `web_url` is loaded again when the tab is needed.
    pub(super) parked: bool,
    /// Where an unloaded page was scrolled, put back when it returns.
    restore: Option<(f64, f64)>,
    /// The scroll read that precedes unloading, in flight.
    park_seq: Option<u64>,
    /// The chat whose agent drives this tab.
    agent: Option<AgentTab>,
    /// Console messages and page errors (`browser_console`).
    console: ConsoleLog,
    /// Settle line while the page bitmap catches the pane. Generation, and
    /// when the fade-out started (`None` while the paint is still due).
    layout_line: Option<(u64, Option<Instant>)>,
}

const TEAMMATE_PREVIEW_POLICY: &str = r#"<meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src data:; style-src 'unsafe-inline'; font-src data:; form-action 'none'; base-uri 'none'; script-src 'none'">"#;

impl BrowserTab {
    fn new(id: u64) -> Self {
        Self {
            id,
            page: PageState::default(),
            bar: (0., 0., 0),
            bar_done: false,
            error: None,
            preview: None,
            preview_seq: 0,
            teammate_preview_chat: None,
            teammate_user_chat: None,
            modeling_chat: None,
            modeling_poster: None,
            modeling_revision: None,
            _modeling: None,
            native: None,
            _events: None,
            _pump: None,
            web_url: None,
            parked: false,
            restore: None,
            park_seq: None,
            agent: None,
            console: ConsoleLog::default(),
            layout_line: None,
        }
    }

    /// A load started: the bar restarts.
    fn loading(&mut self, url: String) {
        self.error = None;
        self.page.url = Some(url);
        self.page.loading = true;
        self.bar = (0., 0.08, self.bar.2 + 1);
        self.bar_done = false;
    }

    fn begin_preview(&mut self, path: &std::path::Path) -> u64 {
        self.preview_seq = self.preview_seq.wrapping_add(1);
        self.preview = Some(path.to_owned());
        // A live page stays interactive while we check whether its file changed.
        if self.native.is_none() {
            self.loading(crate::files::file_url(path));
        }
        self.preview_seq
    }

    fn accepts_preview(&self, seq: u64, path: &std::path::Path) -> bool {
        self.preview_seq == seq && self.preview.as_deref() == Some(path)
    }

    /// True while this tab is still an unused empty placeholder.
    pub(super) fn is_empty_scratch(&self) -> bool {
        self.agent.is_none()
            && self.artifact_owner().is_none()
            && self.page.url.is_none()
            && self.preview.is_none()
            && self.error.is_none()
    }

    pub(super) fn artifact_owner(&self) -> Option<&str> {
        self.teammate_preview_chat
            .as_deref()
            .or(self.modeling_chat.as_deref())
            .or(self.teammate_user_chat.as_deref())
    }

    pub(super) fn is_teammate_user_browser(&self) -> bool {
        self.teammate_user_chat.is_some()
    }

    /// True when this tab belongs in teammate DM `owner`'s right panel
    /// (artifact preview, modeling canvas, manual web tab, or the DM's agent tab).
    pub(super) fn owned_by_teammate_room(&self, owner: &str) -> bool {
        self.artifact_owner() == Some(owner)
            || self.agent.as_ref().is_some_and(|a| a.chat == owner)
    }

    pub(super) fn is_agent(&self) -> bool {
        self.agent.is_some()
    }

    fn control_state(&self, now: Instant) -> BrowserControlState {
        self.agent
            .as_ref()
            .map_or(BrowserControlState::None, |a| a.control_state(now))
    }

    pub(super) fn agent_in_control(&self, now: Instant) -> bool {
        matches!(
            self.control_state(now),
            BrowserControlState::AgentInControl { .. }
        )
    }

    /// What its tab says: the page title, else the host, else "New Tab".
    pub(super) fn label(&self) -> String {
        if self.modeling_chat.is_some() {
            return "3D canvas".into();
        }
        if !self.page.title.trim().is_empty() {
            return self.page.title.trim().to_string();
        }
        if let Some(path) = &self.preview {
            return path
                .file_name()
                .map_or_else(|| "File".into(), |n| n.to_string_lossy().into_owned());
        }
        match self.page.url.as_deref() {
            Some(url) => {
                let rest = url.split_once("://").map_or(url, |(_, r)| r);
                rest.split(['/', '?', '#'])
                    .next()
                    .unwrap_or(rest)
                    .to_string()
            }
            None => "New Tab".into(),
        }
    }
}

/// One browser request from the engine (an agent's browser_* tool).
pub(super) struct HostRequest {
    request_id: String,
    op: String,
    url: String,
    params: serde_json::Value,
    client: keel_rpc::RpcClient,
    /// The chat whose agent asked (empty from an old shim).
    chat: String,
}

/// A screenshot in flight; `full` once the page size is known.
struct ShotRequest {
    request_id: String,
    client: keel_rpc::RpcClient,
    full_page: bool,
    full: Option<FullPage>,
    /// Full page: frames so far (PNG, CSS y), the y asked for, and the
    /// y the page really scrolled to.
    frames: Vec<(Vec<u8>, f64)>,
    asked_y: f64,
    at_y: f64,
}

/// A full-page capture: CSS width, captured height, document height,
/// viewport height, and the scroll position to put back.
#[derive(Clone, Copy, Debug, PartialEq)]
struct FullPage {
    w: f64,
    h: f64,
    total: f64,
    vh: f64,
    sx: f64,
    sy: f64,
}

/// Pause after each full-page scroll so lazy images can paint.
const FRAME_SETTLE: Duration = Duration::from_millis(160);

/// Tallest full-page capture, in CSS px.
const FULL_PAGE_MAX: f64 = 16_000.;
/// Pages left running with the pane closed and no agent op this long are
/// unloaded (each WebContent process is a few hundred MB); `web_url` brings
/// one back when it is needed again.
const PARK_AFTER: Duration = Duration::from_secs(10 * 60);

impl BrowserPanel {
    pub(super) fn new(window: &mut Window, cx: &mut Context<KeelWindow>) -> Self {
        let focus = cx.focus_handle();
        let parent = cx.entity().downgrade();
        let control_hud = cx.new(|_| BrowserControlHudView::new(parent.clone()));
        Self {
            address: cx
                .new(|cx| InputState::new(window, cx).placeholder("Search or enter address")),
            viewport: cx
                .new(|_| BrowserViewportView::new(focus.clone(), control_hud.clone(), parent)),
            load_bar: cx.new(|_| BrowserLoadBarView::default()),
            control_hud,
            spinners: std::collections::HashMap::new(),
            last_viewport: None,
            last_load_bar: None,
            last_hud: None,
            focus,
            tabs: vec![BrowserTab::new(0)],
            active: 0,
            next_tab: 1,
            sessions: 0,
            handle: window.window_handle(),
            seq: 0,
            shown_chat: None,
            agent_at: None,
            idle_since: None,
            park_task: None,
        }
    }

    pub(super) fn tab_spinner(
        &mut self,
        id: u64,
        reduced: bool,
        cx: &mut Context<KeelWindow>,
    ) -> Entity<SpinIconView> {
        let spinner = self
            .spinners
            .entry(id)
            .or_insert_with(|| cx.new(|_| SpinIconView::new(id, reduced)))
            .clone();
        if spinner.read(cx).reduced != reduced {
            spinner.update(cx, |s, cx| {
                s.reduced = reduced;
                cx.notify();
            });
        }
        spinner
    }

    pub(super) fn tab(&self) -> &BrowserTab {
        &self.tabs[self.active]
    }

    pub(super) fn active_native_page(&self) -> Option<std::rc::Rc<crate::browser::NativePage>> {
        self.tabs.get(self.active).and_then(|t| t.native.clone())
    }

    fn tab_mut(&mut self) -> &mut BrowserTab {
        &mut self.tabs[self.active]
    }

    pub(super) fn tab_ix(&self, id: u64) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }

    /// Tabs the strip shows: the user's, and the open chat's agent tab.
    pub(super) fn visible_in_strip(&self, tab: &BrowserTab, chat: Option<&str>) -> bool {
        if let Some(owner) = tab.artifact_owner() {
            return Some(owner) == chat;
        }
        tab.agent
            .as_ref()
            .is_none_or(|a| a.chat.is_empty() || Some(a.chat.as_str()) == chat)
    }

    /// A new empty tab after the others; its index.
    pub(super) fn push_tab(&mut self) -> usize {
        self.tabs.push(BrowserTab::new(self.next_tab));
        self.next_tab += 1;
        self.tabs.len() - 1
    }

    /// Native focus back to gpui, so keys reach Keel's own fields.
    pub(super) fn release_focus(&self) {
        if let Some(native) = &self.tab().native {
            native.focus_parent();
        }
    }
}

impl KeelWindow {
    /// The DM workbench may open a user's own web tab, never claim a global
    /// placeholder or take over a page belonging to an agent or another DM.
    pub(super) fn acquire_teammate_user_browser_tab(&mut self, owner: &str) -> Option<u64> {
        if self.teammate_artifact_owner() != Some(owner) {
            return None;
        }
        if let Some(tab) = self
            .browser
            .tabs
            .iter()
            .find(|tab| tab.teammate_user_chat.as_deref() == Some(owner))
        {
            return Some(tab.id);
        }
        let ix = self.browser.push_tab();
        self.browser.tabs[ix].teammate_user_chat = Some(owner.to_owned());
        Some(self.browser.tabs[ix].id)
    }

    fn teammate_web_tab_showing(&self, ix: usize) -> bool {
        self.browser.tabs.get(ix).is_some_and(|tab| {
            tab.is_teammate_user_browser()
                && tab.artifact_owner() == self.teammate_artifact_owner()
                && self.is_browser_tab_showing(ix)
                && !self.has_blocking_overlay()
        })
    }

    fn teammate_agent_tab_showing(&self, ix: usize) -> bool {
        self.browser.tabs.get(ix).is_some_and(|tab| {
            tab.agent
                .as_ref()
                .is_some_and(|a| Some(a.chat.as_str()) == self.teammate_artifact_owner())
                && self.is_browser_tab_showing(ix)
                && !self.has_blocking_overlay()
        })
    }

    fn browser_user_control_allowed(&self) -> bool {
        (self.right_panel_allowed() && !self.browser.tab().is_teammate_user_browser())
            || self.teammate_web_tab_showing(self.browser.active)
            || self.teammate_agent_tab_showing(self.browser.active)
    }

    /// True when the live web viewport (not the address bar or chat composer) has focus.
    pub(super) fn browser_viewport_focused(&self, window: &Window) -> bool {
        self.browser.focus.is_focused(window)
            && self.right_panel_open()
            && !self.has_blocking_overlay()
            && matches!(
                self.right_panel_active_kind(),
                Some(super::right_panel::RightTabKind::Browser(_))
            )
            && self.browser.tab().native.is_some()
            && self.browser.tab().page.url.is_some()
            && self.browser.tab().error.is_none()
    }

    /// An agent's page is alive with the right side panel closed: the
    /// header's panel button carries a dot (bright while a request is recent).
    pub(super) fn browser_in_background(&self) -> Option<bool> {
        self.browser_in_background_for(None)
    }

    pub(super) fn browser_in_background_for(&self, owner: Option<&str>) -> Option<bool> {
        let b = &self.browser;
        let alive = b.tabs.iter().any(|tab| {
            let matches_scope = match owner {
                Some(owner) => tab
                    .agent
                    .as_ref()
                    .is_some_and(|a| a.chat == owner && !a.user_takeover),
                None => tab.agent.as_ref().is_some_and(|a| {
                    !a.user_takeover
                        && (a.chat.is_empty()
                            || Some(a.chat.as_str()) == self.current_chat.as_deref())
                }),
            };
            matches_scope
                && tab.native.as_ref().is_some_and(|n| n.background())
                && tab.page.url.is_some()
        });
        (alive && !self.right_panel_open()).then(|| {
            b.agent_at
                .is_some_and(|at| at.elapsed() < Duration::from_secs(20))
        })
    }

    /// ⌘⇧B: open/focus Browser tab in the right side panel, or close the panel
    /// if Browser is already active.
    pub(super) fn toggle_browser(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.right_panel_allowed() {
            return;
        }
        if self.right_panel.open
            && matches!(
                self.right_panel_active_kind(),
                Some(super::right_panel::RightTabKind::Browser(_))
            )
        {
            self.close_right_panel(window, cx);
        } else {
            self.right_open_or_focus_browser(window, cx);
        }
    }

    /// ⌘L: the address field, opening or focusing a Browser tab if needed.
    pub(super) fn focus_browser_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.right_panel_allowed() && !self.teammate_web_tab_showing(self.browser.active) {
            return;
        }
        if !self.right_panel.open
            || !matches!(
                self.right_panel_active_kind(),
                Some(super::right_panel::RightTabKind::Browser(_))
            )
        {
            self.right_open_or_focus_browser(window, cx);
        }
        self.browser.release_focus();
        self.browser.address.update(cx, |s, cx| s.focus(window, cx));
    }

    /// Load what the address field holds.
    pub(super) fn browser_navigate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.browser.address.read(cx).value().to_string();
        let Some(url) = normalize_address(&typed) else {
            return;
        };
        self.browser_load(url, window, cx);
    }

    /// Show tab `ix`: the address follows it, and a parked page comes back.
    pub(super) fn activate_tab(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix >= self.browser.tabs.len() {
            return;
        }
        if ix != self.browser.active {
            self.browser.release_focus();
            self.browser.active = ix;
        }
        if self.is_browser_tab_showing(ix) {
            self.unpark_tab(ix, window, cx);
        }
        let b = &self.browser;
        let url = b.tab().page.url.clone().unwrap_or_default();
        b.address.update(cx, |s, cx| s.set_value(url, window, cx));
        if b.tab().page.url.is_none() {
            b.address.update(cx, |s, cx| s.focus(window, cx));
        } else {
            window.focus(&b.focus, cx);
        }
        cx.notify();
    }

    /// Release native view & agent state for browser tab index `ix`.
    pub(super) fn teardown_browser_tab(
        &mut self,
        ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if ix >= self.browser.tabs.len() {
            return;
        }
        self.drop_agent_tab(ix, "the user closed this chat's browser tab", cx);
        let b = &mut self.browser;
        b.tabs[ix].agent = None;
        b.release_focus();
        if b.tabs.len() == 1 {
            let next_id = b.next_tab;
            b.next_tab += 1;
            b.tabs[0] = BrowserTab::new(next_id);
            b.active = 0;
            b.sessions += 1;
            b.address.update(cx, |s, cx| s.set_value("", window, cx));
        } else {
            b.tabs.remove(ix);
            if ix < b.active || b.active >= b.tabs.len() {
                b.active = b.active.saturating_sub(1);
            }
        }
    }

    /// ⌘W with the pane focused.
    pub(super) fn browser_close_active_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.right_close_active_tab(window, cx);
    }

    /// Re-arms the idle timer that unloads pages (see [`PARK_AFTER`]).
    pub(super) fn schedule_browser_park(&mut self, cx: &mut Context<Self>) {
        self.browser.idle_since = Some(Instant::now());
        self.browser.park_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(PARK_AFTER + Duration::from_millis(50))
                .await;
            let _ = this.update(cx, |this, cx| this.park_browser_if_idle(cx));
        }));
    }

    /// Drops every tab's native page (and its WebContent process) when the
    /// pane has sat [`PARK_AFTER`] closed with nothing in flight. URLs,
    /// titles, and the address stay, so the header and `navigated` still
    /// read right; [`Self::unpark_tab`] reloads one.
    /// Tabs left [`PARK_AFTER`] without use and out of sight are unloaded
    /// one by one (their scroll position read first, and put back when the
    /// page returns); a tab whose chat is busy, or the one on screen, stays.
    fn park_browser_if_idle(&mut self, cx: &mut Context<Self>) {
        let idle = self
            .browser
            .idle_since
            .is_some_and(|at| at.elapsed() >= PARK_AFTER);
        let mut park = Vec::new();
        for (ix, tab) in self.browser.tabs.iter().enumerate() {
            let showing = self.is_browser_tab_showing(ix);
            if tab.native.is_none() || tab.web_url.is_none() || showing {
                continue;
            }
            let ready = match &tab.agent {
                Some(a) => !a.busy() && a.used.elapsed() >= PARK_AFTER,
                None => idle && !showing,
            };
            if ready {
                park.push(ix);
            }
        }
        for ix in park {
            self.start_park(ix);
        }
        // Agent tabs idle on their own clocks: look again later.
        if self
            .browser
            .tabs
            .iter()
            .any(|t| t.native.is_some() && t.agent.is_some())
        {
            self.schedule_browser_park(cx);
        }
        cx.notify();
    }

    /// An unloaded tab comes back: a fresh native page on its `web_url`.
    /// True when a load started.
    pub(super) fn unpark_tab(
        &mut self,
        ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(tab) = self.browser.tabs.get_mut(ix).filter(|t| t.parked) else {
            return false;
        };
        let Some(url) = tab.web_url.clone() else {
            tab.parked = false;
            return false;
        };
        if !self.ensure_native_page(ix, window, cx) {
            return false;
        }
        let sites = self.state.ui_settings.browser_allowed_sites.clone();
        let tab = &mut self.browser.tabs[ix];
        let agent = tab.agent.as_ref().is_some_and(|a| !a.user_takeover);
        tab.parked = false;
        if let Some(native) = &tab.native {
            native.set_background(agent);
            native.set_agent(agent, &sites);
            native.load(&url);
        }
        tracing::info!(target: "keel_ui::browser", url = ?tab.web_url, "idle page reloaded");
        tab.loading(url);
        self.pump_load(ix, window, cx);
        cx.notify();
        true
    }

    fn no_page_error() -> String {
        "no page is loaded in the browser pane; call browser_navigate first".into()
    }

    // GPUI drains next-frame callbacks *before* drawing. Wait across that
    // boundary once so a cold Chromium startup cannot swallow the first paint.
    fn after_panel_paint(window: &mut Window) -> tokio::sync::oneshot::Receiver<()> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        window.on_next_frame(move |window, _| {
            window.on_next_frame(move |_, _| {
                let _ = tx.send(());
            });
        });
        rx
    }

    /// Show the tab immediately. Prepare the self-contained page off-thread;
    /// only native browser creation and navigation require the UI thread.
    pub(super) fn browser_preview(
        &mut self,
        path: std::path::PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.right_panel_allowed() {
            return;
        }
        self.browser_file_preview(path, None, window, cx);
    }

    pub(super) fn teammate_browser_preview(
        &mut self,
        owner: String,
        path: std::path::PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.teammate_artifact_owner() == Some(owner.as_str()) {
            self.browser_file_preview(path, Some(owner), window, cx);
        }
    }

    fn browser_file_preview(
        &mut self,
        path: std::path::PathBuf,
        owner: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let b = &mut self.browser;
        let active_is_empty =
            owner.is_none() && b.tabs.get(b.active).is_some_and(|t| t.is_empty_scratch());
        let ix = match b
            .tabs
            .iter()
            .position(|t| t.preview.as_ref() == Some(&path) && t.teammate_preview_chat == owner)
        {
            Some(ix) => ix,
            None if active_is_empty => b.active,
            None if owner.is_some() => b.push_tab(),
            None => {
                if let Some(ix) = b.tabs.iter().position(|t| t.is_empty_scratch()) {
                    ix
                } else {
                    b.push_tab()
                }
            }
        };
        b.tabs[ix].teammate_preview_chat = owner.clone();
        let tab = &mut b.tabs[ix];
        let bid = tab.id;
        let cold = tab.native.is_none();
        let seq = tab.begin_preview(&path);
        let chat = self.current_chat.clone();
        self.open_right_tab(super::right_panel::RightTabKind::Browser(bid), window, cx);

        let painted = cold.then(|| Self::after_panel_paint(window));
        let t = self.browser_tokens(window);
        let scoped = owner.is_some();
        cx.spawn_in(window, async move |this, cx| {
            let file = path.clone();
            let url = cx
                .background_spawn(async move {
                    if !file.is_file() {
                        return None;
                    }
                    let html = crate::files::preview_html(&file, t.window, t.text)?;
                    let html = if scoped {
                        // Only static, self-contained HTML; the preview cannot
                        // run scripts, submit forms or fetch remote resources.
                        format!("<!doctype html>{TEAMMATE_PREVIEW_POLICY}{html}")
                    } else {
                        html
                    };
                    Some(crate::browser::NativePage::html_data_url(&html))
                })
                .await;
            if let Some(painted) = painted
                && painted.await.is_err()
            {
                return;
            }
            let _ = this.update_in(cx, |this, window, cx| {
                // Indices can move and a closed tab/session must never be revived.
                let Some(ix) = this.browser.tab_ix(bid) else {
                    return;
                };
                if (scoped && this.teammate_artifact_owner() != owner.as_deref())
                    || !this.browser.tabs[ix].accepts_preview(seq, &path)
                {
                    return;
                }
                let Some(url) = url else {
                    // Keep the editor fallback, but never take focus back from
                    // a tab or chat the user selected while the read was pending.
                    if cold {
                        let tab = &mut this.browser.tabs[ix];
                        tab.page.loading = false;
                        tab.error = Some("Couldn’t preview this file.".into());
                        cx.notify();
                    }
                    if !scoped && this.current_chat == chat && this.is_browser_tab_showing(ix) {
                        let tab_id = this.right_panel.tabs[this.right_panel.active].id;
                        this.show_file(path.to_string_lossy().into_owned(), window, cx);
                        if cold {
                            this.right_close_tab_id(tab_id, window, cx);
                        }
                    }
                    return;
                };
                if !this.ensure_native_page(ix, window, cx) {
                    this.browser.tabs[ix].page.loading = false;
                    cx.notify();
                    return;
                }
                let tab = &mut this.browser.tabs[ix];
                let Some(native) = &tab.native else { return };
                // Identical HTML: preserve scroll, form state, and in-page navigation.
                if !cold && native.has_url(&url) {
                    return;
                }
                if scoped {
                    native.load_local_preview(&url);
                } else {
                    native.load(&url);
                }
                if !cold {
                    tab.loading(crate::files::file_url(&path));
                }
                this.pump_load(ix, window, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Tab `ix`'s native page, created on first use. False (with the tab
    /// showing why) when it can't start.
    pub(super) fn ensure_native_page(
        &mut self,
        ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let tab = &mut self.browser.tabs[ix];
        if tab.native.is_some() {
            return true;
        }
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        match crate::browser::NativePage::new(
            window,
            tx,
            f32::from(RADIUS_LG) - 1.,
            &self.state.data_dir,
        ) {
            Ok(native) => {
                let id = tab.id;
                if tab.is_teammate_user_browser() {
                    native.restrict_to_teammate_user_web();
                }
                tab.native = Some(std::rc::Rc::new(native));
                tab._events = Some(cx.spawn_in(window, async move |this, cx| {
                    while let Some(event) = rx.recv().await {
                        if this
                            .update_in(cx, |this, window, cx| {
                                this.on_browser_event(id, event, window, cx)
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                }));
                true
            }
            Err(e) => {
                tab.error = Some(format!("The browser couldn't start: {e}"));
                cx.notify();
                false
            }
        }
    }

    fn browser_tokens(&self, window: &Window) -> Tokens {
        let system_dark = matches!(
            window.appearance(),
            gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark
        );
        self.state.effective_tokens(system_dark)
    }

    /// Push the active tab's `NativePage`, cursor, and guard flag to `viewport` only when they change.
    pub(super) fn sync_browser_viewport(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();
        let tab = self.browser.tab();
        let native = tab.native.clone();
        let guarded = tab.agent_in_control(now);
        let ptr = native
            .as_ref()
            .map_or(0usize, |p| std::rc::Rc::as_ptr(p) as usize);
        let cursor = native
            .as_ref()
            .map_or(gpui::CursorStyle::Arrow, |p| p.cursor_style());
        let key = (ptr, cursor, guarded);
        if self.browser.last_viewport == Some(key) {
            return;
        }
        self.browser.last_viewport = Some(key);
        if let Some(page) = &native {
            let _ = page.update_frame();
        }
        self.browser
            .viewport
            .update(cx, |v, cx| v.set_state(native, cursor, guarded, cx));
    }

    /// Push the active tab's agent control / takeover state to `control_hud` only when it changes.
    fn sync_browser_hud(&mut self, tokens: Tokens, cx: &mut Context<Self>) {
        let now = Instant::now();
        let reduced = self.reduced();
        let tab = self.browser.tab();
        let snapshot = ControlHudSnapshot {
            tokens,
            reduced,
            tab_id: tab.id,
            mode: tab.control_state(now),
            op_label: tab.agent.as_ref().and_then(|a| a.active_op),
            show_page: tab.error.is_none(),
        };
        if self.browser.last_hud.as_ref() == Some(&snapshot) {
            return;
        }
        self.browser.last_hud = Some(snapshot.clone());
        self.browser
            .control_hud
            .update(cx, |v, cx| v.sync(snapshot, cx));
    }

    /// Push the active tab's progress/settle state to `load_bar` only when it changes.
    fn sync_browser_load_bar(&mut self, tokens: Tokens, cx: &mut Context<Self>) {
        let reduced = self.reduced();
        let tab = self.browser.tab();
        let snapshot = LoadBarSnapshot {
            tokens,
            reduced,
            tab_id: tab.id,
            loading: tab.page.loading,
            bar: tab.bar,
            bar_done: tab.bar_done,
            layout_line: tab.layout_line,
        };
        if self.browser.last_load_bar.as_ref() == Some(&snapshot) {
            return;
        }
        self.browser.last_load_bar = Some(snapshot.clone());
        self.browser
            .load_bar
            .update(cx, |v, cx| v.sync(snapshot, cx));
    }

    /// Spin CEF until this tab stops loading. One `DoMessageLoopWork` only
    /// starts the request; without a follow-up the document never commits
    /// and the bar stays up. Agent navigations previously did not do this.
    fn pump_load(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(native) = self.browser.tabs.get(ix).and_then(|t| t.native.clone()) else {
            return;
        };
        let tab_id = self.browser.tabs[ix].id;
        self.browser.tabs[ix]._pump = Some(cx.spawn_in(window, async move |this, cx| {
            // About 20s. After that the external timer keeps the loop alive.
            for _ in 0..1200 {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(16))
                    .await;
                native.spin_soon();
                let keep_going = this
                    .read_with(cx, |this, _| {
                        this.browser
                            .tab_ix(tab_id)
                            .is_some_and(|index| this.browser.tabs[index].page.loading)
                    })
                    .unwrap_or(false);
                if !keep_going {
                    for _ in 0..30 {
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(16))
                            .await;
                        native.spin_soon();
                    }
                    break;
                }
            }
        }));
    }

    /// Load `url` in the shown tab (the user typed it or picked a chip).
    pub(super) fn browser_load(
        &mut self,
        url: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.browser_user_control_allowed() {
            return;
        }
        if self.browser.tab().is_teammate_user_browser()
            && !crate::browser::teammate_web_address(&url)
        {
            self.stage_notice("Enter an http:// or https:// address.".into());
            cx.notify();
            return;
        }
        self.browser
            .address
            .update(cx, |s, cx| s.set_value(url.clone(), window, cx));
        self.browser.tab_mut().preview = None;
        let ix = self.browser.active;
        let bid = self.browser.tabs[ix].id;
        if !self.has_right_browser_tab(bid) {
            self.right_ensure_kind(
                super::right_panel::RightTabKind::Browser(bid),
                true,
                true,
                Some(window),
                cx,
            );
        }
        if !self.ensure_native_page(ix, window, cx) {
            return;
        }
        let b = &mut self.browser;
        let tab = b.tab_mut();
        if let Some(native) = &tab.native {
            native.load(&url);
        }
        tab.parked = false;
        tab.loading(url);
        let focus = b.focus.clone();
        self.pump_load(ix, window, cx);
        // Off the field, so the page can take keys once clicked.
        window.focus(&focus, cx);
        cx.notify();
    }

    fn on_browser_event(
        &mut self,
        tab_id: u64,
        event: crate::browser::NativeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::browser::NativeEvent;
        let Some(ix) = self.browser.tab_ix(tab_id) else {
            return;
        };
        let Some(native) = self.browser.tabs[ix].native.clone() else {
            return;
        };
        let is_agent = self.browser.tabs[ix]
            .agent
            .as_ref()
            .is_some_and(|a| !a.user_takeover);
        let teammate_web = self.browser.tabs[ix].is_teammate_user_browser();
        let shown = ix == self.browser.active
            && (!teammate_web || self.teammate_web_tab_showing(ix));
        if teammate_web && let NativeEvent::Dialog { held: true, .. } = &event {
            // No agent runs this dialog queue. Don't leave a confirm/prompt hung.
            native.answer_dialog(false, None);
            return;
        }
        // Script results, dialogs, file choosers, console: the agent side.
        let mut event = Some(event);
        self.on_agent_event(ix, &mut event, window, cx);
        let Some(event) = event else {
            return;
        };
        if self.browser.tab_ix(tab_id) != Some(ix) {
            return;
        }
        match event {
            NativeEvent::FrameReady => {
                if shown && native.update_frame() {
                    let ptr = std::rc::Rc::as_ptr(&native) as usize;
                    let cursor = native.cursor_style();
                    let guarded = self.browser.tabs[ix].agent_in_control(Instant::now());
                    self.browser.last_viewport = Some((ptr, cursor, guarded));
                    self.browser
                        .viewport
                        .update(cx, |v, cx| v.notify_frame(native, cursor, guarded, cx));
                }
            }
            NativeEvent::Wake => {
                // The event handler is inside the window borrow. Pumping
                // here lets Chromium re-enter that borrow and abort.
                native.spin_soon();
            }
            NativeEvent::Changed => {
                let mut state = native.state();
                let cursor = native.cursor_style();
                let b = &mut self.browser;
                let address = b.address.clone();
                let tab = &mut b.tabs[ix];
                let prev_header = (
                    tab.page.loading,
                    tab.page.can_back,
                    tab.page.can_forward,
                    tab.page.url.is_some(),
                    tab.label(),
                    tab.preview.is_some(),
                );
                // CEF loads preview markup as a data URL. Keep the local path
                // in the address bar and reuse this tab until navigation.
                if let Some(path) = &tab.preview {
                    if state.url.as_deref().is_none_or(|u| {
                        u == "about:blank" || u.starts_with("data:text/html;charset=utf-8,")
                    }) {
                        state.url = Some(crate::files::file_url(path));
                    } else if !state.loading {
                        tab.preview = None;
                    }
                }
                if state.url.is_none() {
                    state.url = tab.page.url.clone();
                }
                let (_, to, n) = tab.bar;
                if state.loading && !tab.page.loading {
                    tab.bar = (0., state.progress.max(0.08), n + 1);
                    tab.bar_done = false;
                } else if state.loading && state.progress > to {
                    tab.bar = (to, state.progress, n + 1);
                } else if !state.loading && tab.page.loading {
                    tab.bar = (to, 1., n + 1);
                    tab.bar_done = true;
                }
                if shown
                    && !address.read(cx).focus_handle(cx).is_focused(window)
                    && let Some(url) = state.url.clone()
                    && address.read(cx).value() != url.as_str()
                {
                    address.update(cx, |s, cx| s.set_value(url, window, cx));
                }
                if tab.preview.is_none()
                    && let Some(url) = state
                        .url
                        .as_deref()
                        .filter(|u| u.starts_with("http://") || u.starts_with("https://"))
                {
                    tab.web_url = Some(url.to_string());
                }
                let loaded = !state.loading;
                tab.page = state;
                let next_header = (
                    tab.page.loading,
                    tab.page.can_back,
                    tab.page.can_forward,
                    tab.page.url.is_some(),
                    tab.label(),
                    tab.preview.is_some(),
                );
                let header_changed = prev_header != next_header;
                if loaded {
                    self.agent_page_loaded(ix, window, cx);
                }
                if shown {
                    let ptr = std::rc::Rc::as_ptr(&native) as usize;
                    let guarded = self.browser.tabs[ix].agent_in_control(Instant::now());
                    if self.browser.last_viewport != Some((ptr, cursor, guarded)) {
                        self.browser.last_viewport = Some((ptr, cursor, guarded));
                        self.browser
                            .viewport
                            .update(cx, |v, cx| v.set_state(Some(native), cursor, guarded, cx));
                    }
                    let t = self.browser_tokens(window);
                    self.sync_browser_load_bar(t, cx);
                }
                if header_changed || (loaded && is_agent) {
                    cx.notify();
                }
            }
            // A link that asks for a new window: a new tab, shown.
            NativeEvent::Open(url) => {
                if teammate_web {
                    if shown && crate::browser::teammate_web_address(&url) {
                        // A link requesting a fresh window stays in this room's tab.
                        self.browser_load(url, window, cx);
                    }
                    return;
                }
                if self.browser.tabs[ix].artifact_owner().is_some() {
                    return;
                }
                // An agent's page keeps to its own tab: the link opens there.
                if is_agent {
                    native.load(&url);
                    self.browser.tabs[ix].loading(url);
                    self.pump_load(ix, window, cx);
                    return cx.notify();
                }
                if !self.right_panel_allowed() {
                    return;
                }
                let ix = self.browser.push_tab();
                if !self.ensure_native_page(ix, window, cx) {
                    return;
                }
                let bid = self.browser.tabs[ix].id;
                let tab = &mut self.browser.tabs[ix];
                if let Some(native) = &tab.native {
                    native.load(&url);
                }
                tab.loading(url);
                self.pump_load(ix, window, cx);
                self.right_ensure_kind(
                    super::right_panel::RightTabKind::Browser(bid),
                    true,
                    false,
                    Some(window),
                    cx,
                );
            }
            NativeEvent::Key(key) => {
                if teammate_web && !shown {
                    return;
                }
                native.focus_parent();
                window.focus(&self.browser.focus, cx);
                let origin = cx.entity().downgrade();
                window.defer(cx, move |window, cx| {
                    if teammate_web && !origin
                        .read_with(cx, |this, _| {
                            this.browser.tab_ix(tab_id).is_some_and(|ix| {
                                this.browser.active == ix && this.teammate_web_tab_showing(ix)
                            })
                        })
                        .unwrap_or(false)
                    {
                        return;
                    }
                    window.dispatch_keystroke(key, cx);
                });
            }
            NativeEvent::PageSize(raw) => {
                let Some(mut shot) = self.take_shot(ix) else {
                    return;
                };
                match raw.and_then(|body| parse_page_size(&body)) {
                    Ok(full) => {
                        // Frame one at the top, headers and all.
                        shot.full = Some(full);
                        shot.asked_y = 0.;
                        native.request_frame_scroll(0.);
                        self.put_shot(ix, shot, cx);
                    }
                    Err(err) => self.shot_failed(ix, err, window, cx),
                }
            }
            NativeEvent::Scrolled(raw) => {
                let Some(mut shot) = self.take_shot(ix) else {
                    return;
                };
                let y = raw.and_then(|body| {
                    parse_json_object(&body)
                        .and_then(|v| v["y"].as_f64())
                        .ok_or_else(|| format!("the page scroll script returned {body:?}"))
                });
                match y {
                    Ok(y) => {
                        shot.at_y = y;
                        let hide = !shot.frames.is_empty();
                        self.put_shot(ix, shot, cx);
                        let page = std::rc::Rc::downgrade(&native);
                        cx.spawn(async move |_, cx| {
                            cx.background_executor().timer(FRAME_SETTLE).await;
                            let started = cx.update(|_| {
                                if let Some(page) = page.upgrade() {
                                    if hide {
                                        page.hide_fixed();
                                    }
                                    page.request_screenshot(true);
                                    true
                                } else {
                                    false
                                }
                            });
                            if started {
                                for _ in 0..1000 {
                                    let Some(page) = page.upgrade() else { break };
                                    page.spin_soon();
                                    if !page.has_pending_cdp() {
                                        break;
                                    }
                                    drop(page);
                                    cx.background_executor()
                                        .timer(Duration::from_millis(16))
                                        .await;
                                }
                            }
                        })
                        .detach();
                    }
                    Err(err) => {
                        // The job restores the page as it fails.
                        self.put_shot(ix, shot, cx);
                        self.shot_failed(ix, err, window, cx);
                    }
                }
            }
            NativeEvent::Screenshot(raw) => {
                let Some(shot) = self.take_shot(ix) else {
                    return;
                };
                if shot.full_page && shot.full.is_none() {
                    // A stray viewport frame before the full page's prep.
                    self.put_shot(ix, shot, cx);
                    return;
                }
                let mut shot = shot;
                let mut raw = Some(raw);
                if let Some(full) = shot.full {
                    match raw.take().expect("raw") {
                        Ok((png, _)) => shot.frames.push((png, shot.at_y)),
                        Err(err) => {
                            self.put_shot(ix, shot, cx);
                            return self.shot_failed(ix, err, window, cx);
                        }
                    }
                    // Next frame a viewport down, until the cap or the bottom
                    // (the page stopped short of the y asked for).
                    let next = shot.at_y + full.vh.max(1.);
                    let bottom = shot.at_y + 0.5 < shot.asked_y;
                    if next < full.h && !bottom && shot.frames.len() < 64 {
                        shot.asked_y = next;
                        native.request_frame_scroll(next);
                        self.put_shot(ix, shot, cx);
                        return;
                    }
                    native.finish_full_page(full.sx, full.sy);
                }
                let page = &self.browser.tabs[ix].page;
                let (url, title, open) = (
                    page.url.clone(),
                    page.title.clone(),
                    self.is_browser_tab_showing(ix),
                );
                let dir = self.state.data_dir.join("screenshots");
                let frames = std::mem::take(&mut shot.frames);
                let full = shot.full;
                cx.spawn(async move |_, cx| {
                    let result = match (raw, full) {
                        (_, Some(full)) => {
                            cx.background_spawn(async move {
                                stitch(&frames, full)
                                    .and_then(|img| shot_image_files(img, &dir, Some(full)))
                            })
                            .await
                        }
                        (Some(Ok((png, width))), None) => {
                            cx.background_spawn(async move { shot_files(&png, width, &dir, None) })
                                .await
                        }
                        (Some(Err(err)), None) => Err(err),
                        (None, None) => Err("no screenshot".into()),
                    };
                    let result = result.map(|files| {
                        serde_json::json!({
                            "url": url,
                            "title": title,
                            "text": files.describe(shot.full),
                            "open": open,
                            "saved_path": files.path.to_string_lossy(),
                            "image_base64": files.agent_base64,
                            "image_mime": files.agent_mime,
                        })
                    });
                    let _ = shot.client.browser_complete(&shot.request_id, result).await;
                })
                .detach();
                self.shot_handed_off(ix, window, cx);
            }
            // Handled on the agent side.
            NativeEvent::Eval(..)
            | NativeEvent::Dialog { .. }
            | NativeEvent::FilePicker(_)
            | NativeEvent::Console(_)
            | NativeEvent::Blocked(_) => {}
        }
    }

    /// ⌘⇧W and the toolbar's power button: tear every tab down (pages,
    /// processes, history, anything playing) and reset to one fresh Browser tab.
    pub(super) fn end_browser_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.right_panel_allowed() {
            if self.teammate_web_tab_showing(self.browser.active)
                || self.teammate_agent_tab_showing(self.browser.active)
            {
                self.right_close_active_tab(window, cx);
            }
            return;
        }
        self.browser.release_focus();
        for ix in 0..self.browser.tabs.len() {
            self.drop_agent_tab(ix, "the user ended the browser session", cx);
        }
        self.right_panel
            .tabs
            .retain(|t| !matches!(t.kind, super::right_panel::RightTabKind::Browser(_)));
        let b = &mut self.browser;
        // Dropping a page removes its native view; the frame callbacks hold
        // it weakly, so nothing outlives this.
        // This reset belongs to the ordinary workspace, not other DMs.
        b.tabs.retain(BrowserTab::is_teammate_user_browser);
        b.spinners.clear();
        b.active = b.push_tab();
        b.sessions += 1;
        let fresh_id = b.tabs[b.active].id;
        b.address.update(cx, |s, cx| {
            s.set_value("", window, cx);
        });
        if self.right_panel.open {
            self.right_ensure_kind(
                super::right_panel::RightTabKind::Browser(fresh_id),
                true,
                true,
                Some(window),
                cx,
            );
        } else {
            self.normalize_right_tabs();
        }
        cx.notify();
    }

    /// ⌘R and the toolbar button: reload, or stop a load in progress.
    pub(super) fn browser_reload(&mut self, cx: &mut Context<Self>) {
        if !self.browser_user_control_allowed() {
            return;
        }
        let tab = self.browser.tab_mut();
        tab.preview_seq = tab.preview_seq.wrapping_add(1);
        if let Some(native) = &tab.native {
            if tab.page.loading {
                native.stop();
            } else {
                native.reload();
            }
        } else if tab.page.loading && tab.preview.is_some() {
            tab.page.loading = false;
            tab.error = Some("Preview stopped. Open the file again to retry.".into());
        }
        cx.notify();
    }

    /// ⌘[ / ⌘] and the toolbar arrows.
    pub(super) fn browser_history(&mut self, forward: bool) {
        if !self.browser_user_control_allowed() {
            return;
        }
        let tab = self.browser.tab_mut();
        if let Some(native) = &tab.native {
            tab.preview_seq = tab.preview_seq.wrapping_add(1);
            native.history(forward);
        }
    }

    /// Browser sub-toolbar (back/forward/reload/address/external/close-session)
    /// and page viewport rendered inside the unified right side panel.
    pub(super) fn render_browser_content(
        &mut self,
        panel_width: f32,
        t: Tokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.browser.tab().artifact_owner().is_some()
            && !self.browser.tab().is_teammate_user_browser()
        {
            return self.render_browser_page(panel_width, t, window, cx).into_any_element();
        }
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(self.render_browser_toolbar(t, window, cx))
            .child(self.render_browser_page(panel_width, t, window, cx))
            .into_any_element()
    }

    fn render_browser_toolbar(
        &mut self,
        t: Tokens,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        self.note_layout_line(cx);
        self.sync_browser_load_bar(t, cx);
        let page = &self.browser.tab().page;
        let has_page = page.url.is_some();
        let nav = |id: &'static str, icon: Icon, enabled: bool| {
            icon_button(id, icon, t).when(!enabled, |b| b.opacity(0.35).cursor_default())
        };
        let address_focused = self
            .browser
            .address
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let address = div()
            .flex_1()
            .min_w_0()
            .h(zpx(28.))
            .px_2()
            .flex()
            .flex_row()
            .items_center()
            .gap(zpx(6.))
            .rounded(crate::style::r_md())
            .bg(c(t.input))
            .border_1()
            .border_color(c(if address_focused { t.focus } else { t.border }))
            .t_small()
            .child(
                self.right_tip_target(
                    div()
                        .id("browser-address-globe")
                        .flex_none()
                        .text_color(c(t.text_faint))
                        .child(Icon::Globe.el(zpx(12.))),
                    "browser-address-globe",
                    cx,
                ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .child(self.browser.address.clone()),
            );
        div()
            .relative()
            .h(HEADER_HEIGHT)
            .flex_none()
            .px(px(PAGE_INSET))
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .child(self.right_tip_target(
                nav("browser-back", Icon::Back, page.can_back).on_click(
                    cx.listener(|this, _: &ClickEvent, _, _| this.browser_history(false)),
                ),
                "browser-back",
                cx,
            ))
            .child(
                self.right_tip_target(
                    nav("browser-forward", Icon::Forward, page.can_forward).on_click(
                        cx.listener(|this, _: &ClickEvent, _, _| this.browser_history(true)),
                    ),
                    "browser-forward",
                    cx,
                ),
            )
            .child(
                self.right_tip_target(
                    nav(
                        "browser-reload",
                        if page.loading {
                            Icon::Close
                        } else {
                            Icon::Reload
                        },
                        has_page,
                    )
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.browser_reload(cx))),
                    "browser-reload",
                    cx,
                ),
            )
            .child(address)
            .child(self.right_tip_target(
                nav("browser-external", Icon::External, has_page).on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| {
                        if !this.browser_user_control_allowed() {
                            return;
                        }
                        if let Some(path) = this.browser.tab().preview.clone() {
                            cx.open_with_system(&path);
                        } else if let Some(url) = this.browser.tab().page.url.clone()
                            && (!this.browser.tab().is_teammate_user_browser()
                                || crate::browser::teammate_web_address(&url))
                        {
                            cx.open_url(&url);
                        }
                    },
                )),
                "browser-external",
                cx,
            ))
            .child(
                self.right_tip_target(
                    div()
                        .id("browser-end")
                        .size(zpx(26.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(crate::style::r_md())
                        .text_color(c(t.text_muted))
                        .when(!has_page, |b| b.opacity(0.35).cursor_default())
                        .when(has_page, |b| {
                            b.cursor_pointer()
                                .hover(|s| s.text_color(c(t.danger)))
                                .hover_fade(c(t.hover), Some(c(t.selected)))
                                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                    this.end_browser_session(window, cx)
                                }))
                        })
                        .child(Icon::Close.sized(crate::icons::IconSize::Xs)),
                    "browser-end",
                    cx,
                ),
            )
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .h(px(2.))
                    .child(self.browser.load_bar.clone()),
            )
    }

    fn page_geometry_pending(&self) -> bool {
        let tab = self.browser.tab();
        let has_page = tab.page.url.is_some() && tab.error.is_none() && tab.native.is_some();
        let loading = tab.page.loading || tab.bar_done;
        let paint_due = tab
            .native
            .as_ref()
            .is_some_and(|page| page.layout_pending());
        geometry_line(has_page, loading, paint_due)
    }

    /// Arm or retire the settle line. The fade-out is one [`FAST`] pass;
    /// a new wait during it starts a fresh line.
    fn note_layout_line(&mut self, cx: &mut Context<Self>) {
        let pending = !self.right_panel_expanding() && self.page_geometry_pending();
        let reduced = self.reduced();
        let tab_id = self.browser.tab().id;
        let line = &mut self.browser.tab_mut().layout_line;
        if pending {
            let restart = line.as_ref().is_none_or(|(_, leave)| leave.is_some());
            if restart {
                let n = line.map(|(n, _)| n.saturating_add(1)).unwrap_or(1);
                *line = Some((n, None));
            }
            return;
        }
        let Some((n, None)) = *line else {
            return;
        };
        // Reduced motion keeps the mark and drops the fade: the line goes
        // when the paint does.
        if reduced {
            *line = None;
            return;
        }
        *line = Some((n, Some(Instant::now())));
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(FAST).await;
            let _ = this.update(cx, |this, cx| {
                let Some(tab) = this.browser.tabs.iter_mut().find(|tab| tab.id == tab_id) else {
                    return;
                };
                if tab
                    .layout_line
                    .is_some_and(|(generation, leave)| generation == n && leave.is_some())
                {
                    tab.layout_line = None;
                    if this.browser.tab().id == tab_id {
                        let t = this
                            .browser
                            .last_load_bar
                            .as_ref()
                            .map(|b| b.tokens)
                            .unwrap_or_else(|| this.state.effective_tokens(true));
                        this.sync_browser_load_bar(t, cx);
                    }
                }
            });
        })
        .detach();
    }

    /// What each browser toolbar button does, as its tooltip says it (state-aware),
    /// with its shortcut where it has one.
    pub(super) fn browser_tip_label(
        &self,
        id: &str,
    ) -> Option<(String, Option<gpui::SharedString>)> {
        let key_for = |shortcut_id: &str| {
            crate::keys::display_for_tooltip(
                &self.state.ui_settings.shortcuts,
                shortcut_id,
                crate::keys::current_os(),
            )
            .map(gpui::SharedString::from)
        };
        let tab = self.browser.tab();
        let (text, key) = match id {
            "browser-back" => ("Back", key_for("browser_back")),
            "browser-forward" => ("Forward", key_for("browser_forward")),
            // The same button and Reload shortcut stop a load in progress.
            "browser-reload" if tab.page.loading => ("Stop loading", key_for("browser_reload")),
            "browser-reload" => ("Reload", key_for("browser_reload")),
            "browser-address-globe" => ("Search or enter address", key_for("browser_address")),
            // A previewed file opens in its own app; a page in the default browser.
            "browser-external" if tab.preview.is_some() => ("Open in default app", None),
            "browser-external" => ("Open in browser", None),
            // Closes every browser tab (and the agent's) for a fresh, empty one.
            "browser-end" => ("Close session", key_for("browser_end_session")),
            _ => return None,
        };
        Some((text.to_string(), key))
    }

    /// The page card: the live page, or a start screen until there's an address.
    fn render_browser_page(
        &mut self,
        panel_width: f32,
        t: Tokens,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let now = Instant::now();
        let tab = self.browser.tab();
        let is_modeling = tab.modeling_chat.is_some();
        let agent_controlled = tab.agent_in_control(now);
        self.sync_browser_hud(t, cx);
        let card = div()
            .id("browser-page")
            .relative()
            .flex_1()
            .min_h_0()
            // The 3D canvas fills the side panel, including its loading poster.
            .when(!is_modeling, |page| {
                page.mx(px(PAGE_INSET))
                    .mb(px(PAGE_INSET))
                    .rounded(RADIUS_LG)
                    .border_1()
                    .border_color(if agent_controlled {
                        c(t.info).opacity(0.45)
                    } else {
                        c(t.border)
                    })
            })
            .overflow_hidden()
            .bg(c(t.floating));
        if let Some(error) = self.browser.tab().error.clone() {
            return card
                .child(self.render_browser_empty(t, Some(error), cx))
                .child(self.browser.control_hud.clone());
        }
        // Reuse the transcript thumbnail while Chromium boots and decodes the GLB.
        // Keep the viewport mounted beneath it so it gets the correct dimensions.
        let poster = self.browser.tab().modeling_poster.clone().map(|path| {
            let reduced = self.reduced();
            let sweep = div().absolute().h_full().w(relative(0.36)).rounded_full().bg(c(t.info));
            let sweep = if reduced {
                sweep.left(relative(0.32)).into_any_element()
            } else {
                sweep.with_animation(
                    "model-loading-sweep",
                    Animation::new(Duration::from_millis(1150)).repeat(),
                    |el, d| el.left(relative(0.32 * (1. - (d * std::f32::consts::TAU).cos()))),
                ).into_any_element()
            };
            div()
                .absolute()
                .inset_0()
                .bg(c(t.floating))
                .flex()
                .items_center()
                .justify_center()
                .occlude()
                .flex_col()
                .gap(zpx(16.))
                .child(
                    gpui::img(crate::thumbs::source(path, 212., 212., false))
                        .size(zpx(212.))
                        .rounded(zpx(10.))
                        .object_fit(gpui::ObjectFit::Contain),
                )
                .child(div().relative().w(zpx(88.)).h(zpx(3.)).rounded_full()
                    .bg(c(t.info).opacity(0.14)).child(sweep))
                .with_animation("model-poster-in", Animation::new(BASE).with_easing(ease_out), move |el, d| {
                    el.opacity(0.45 + 0.55 * d).pt(zpx(if reduced { 0. } else { 14. * (1. - d) }))
                })
        });
        if self.browser.tab().page.url.is_none() {
            if self.browser.tab().modeling_chat.is_some() {
                return card.children(poster);
            }
            return card
                .child(self.render_browser_empty(t, None, cx))
                .child(self.browser.control_hud.clone());
        }
        if let Some(page) = self.browser.active_native_page() {
            self.sync_browser_viewport(cx);
            // Clip a fixed destination-size viewport with the moving card.
            // The outer width delta preserves the actual borders and insets.
            let moving = self.right_panel_expanding();
            let target = if self.right_panel_expanded() {
                f32::from(window.viewport_size().width).round()
            } else {
                self.right_panel_width(window)
            };
            let right = if moving { panel_width - target } else { 0. };
            let outgoing = page.panel_frame(moving);
            if !moving && outgoing.is_some() {
                // Give a late Chromium paint time to blend in after the panel
                // settles. Stop scheduling frames as soon as it is released.
                window.request_animation_frame();
            }
            let block_input = moving || outgoing.is_some();
            let uncovered = px(right.max(0.));
            let stage = div()
                .relative()
                .size_full()
                .overflow_hidden()
                .child(
                    // Both responsive layouts share the right edge. The
                    // moving boundary crops the page, not the other way around.
                    div()
                        .absolute()
                        .left(px(right))
                        .top_0()
                        .bottom_0()
                        .right_0()
                        .child(self.browser.viewport.clone()),
                )
                .when_some(outgoing, |stage, (image, age)| {
                    // Keep the uncovered section during a restore, then let
                    // the panel edge crop it away. Fade only the overlap;
                    // animating both textures made the text look like it slid.
                    let opacity = 1. - browser_reveal(age);
                    stage
                        .when(uncovered > px(0.), |stage| {
                            stage.child(browser_snapshot_layer(image.clone(), uncovered, false, 1.))
                        })
                        .when(opacity > 0., |stage| {
                            stage.child(browser_snapshot_layer(image, uncovered, true, opacity))
                        })
                })
                // Avoid routing clicks through the old responsive layout.
                // The toolbar stays live for reversals.
                .when(block_input, |stage| {
                    stage.child(div().absolute().inset_0().occlude())
                });
            card.child(stage)
                .children(poster)
                .child(self.browser.control_hud.clone())
        } else {
            card.child(self.browser.control_hud.clone())
        }
    }

    fn render_browser_empty(
        &mut self,
        t: Tokens,
        error: Option<String>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let chips = QUICK.iter().enumerate().map(|(i, addr)| {
            div()
                .id(("browser-quick", i))
                .h(zpx(26.))
                .px_3()
                .flex()
                .items_center()
                .rounded_full()
                .border_1()
                .border_color(c(t.border).opacity(0.65))
                .bg(c(t.surface).opacity(0.75))
                .t_small()
                .text_color(c(t.text_muted))
                .cursor_pointer()
                .hover(|s| s.text_color(c(t.text)).border_color(c(t.border)))
                .hover_fade(c(t.surface), Some(c(t.selected)))
                .child(*addr)
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    if let Some(url) = normalize_address(addr) {
                        this.browser_load(url, window, cx);
                    }
                }))
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_3()
            .child(
                div()
                    .text_color(c(if error.is_some() {
                        t.warning
                    } else {
                        t.text_faint
                    }))
                    .child(
                        if error.is_some() {
                            Icon::Alert
                        } else {
                            Icon::Globe
                        }
                        .el(zpx(26.)),
                    ),
            )
            .child(
                div()
                    .max_w(zpx(280.))
                    .text_center()
                    .t_body()
                    .text_color(c(t.text_muted))
                    .child(error.unwrap_or_else(|| {
                        "Open a page, or the app your agent is building.".into()
                    })),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .justify_center()
                    .gap_2()
                    .children(chips),
            )
    }
}

fn browser_image_bounds(
    mut bounds: gpui::Bounds<gpui::Pixels>,
    image: &gpui::RenderImage,
    scale: f32,
    anchor_right: bool,
) -> gpui::Bounds<gpui::Pixels> {
    let size = image.size(0);
    let width = px(size.width.0 as f32 / scale);
    if anchor_right {
        bounds.origin.x += bounds.size.width - width;
    }
    bounds.size.width = width;
    bounds.size.height = px(size.height.0 as f32 / scale);
    bounds
}

fn browser_snapshot_layer(
    image: std::sync::Arc<gpui::RenderImage>,
    uncovered: gpui::Pixels,
    overlap: bool,
    opacity: f32,
) -> impl IntoElement {
    div().absolute().inset_0().opacity(opacity).child(
        gpui::canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                let src = browser_image_bounds(bounds, &image, window.scale_factor(), true);
                let mut clip = bounds;
                let uncovered = uncovered.min(bounds.size.width);
                if overlap {
                    clip.origin.x += uncovered;
                    clip.size.width -= uncovered;
                } else {
                    clip.size.width = uncovered;
                }
                let _ = window.paint_image(clip, src, Default::default(), image, 0, false);
            },
        )
        .absolute()
        .inset_0(),
    )
}

fn browser_reveal(age: Duration) -> f32 {
    let t =
        (age.as_secs_f32() / crate::browser::cef::PANEL_REVEAL_TIME.as_secs_f32()).clamp(0., 1.);
    crate::motion::ease_out_strong(t)
}

pub(super) fn browser_glide(from: f32, to: f32, elapsed: Duration, duration: Duration) -> f32 {
    if elapsed >= duration {
        return to;
    }
    let t = elapsed.as_secs_f32() / duration.as_secs_f32();
    let interrupted = from > 0. && from < 1.;
    let eased = if interrupted {
        crate::motion::ease_out_strong(t)
    } else if to > from {
        crate::motion::ease_in_out(t)
    } else {
        crate::motion::drawer_curve(t)
    };
    from + (to - from) * eased
}

pub(super) fn browser_glide_duration(from: f32, to: f32) -> Duration {
    let base = if to > from {
        crate::motion::PANEL_OPEN
    } else {
        crate::motion::PANEL_CLOSE
    };
    base.mul_f32(0.4 + 0.6 * (to - from).abs())
}

/// Given the start fraction, target, and elapsed vs total duration, compute the interpolated progress along `glide_curve`.
pub(super) fn expand_progress(from: f32, target: f32, elapsed: Duration, dur: Duration) -> f32 {
    if dur.is_zero() || elapsed >= dur {
        return target;
    }
    let t = (elapsed.as_secs_f32() / dur.as_secs_f32()).min(1.);
    from + (target - from) * crate::motion::glide_curve(t)
}

/// Compute the duration for expanding/collapsing based on distance traveled.
pub(super) fn expand_duration(from: f32, target: f32) -> Duration {
    let dist = (target - from).abs();
    crate::motion::SPATIAL.mul_f32(0.4 + 0.6 * dist)
}

/// [`crate::browser::cef`]'s page-size JSON → the capture, its height
/// capped at [`FULL_PAGE_MAX`].
fn parse_page_size(body: &str) -> Result<FullPage, String> {
    let value =
        parse_json_object(body).ok_or_else(|| format!("the page size script returned {body:?}"))?;
    let num = |k: &str| value[k].as_f64().filter(|n| n.is_finite()).unwrap_or(0.);
    let (w, total) = (num("w").round(), num("h").round());
    if w < 1. || total < 1. {
        return Err(format!("the page has no size ({w}x{total})"));
    }
    let vh = num("vh").round().max(1.);
    Ok(FullPage {
        w,
        h: total.min(FULL_PAGE_MAX),
        total,
        vh,
        sx: num("sx"),
        sy: num("sy"),
    })
}

/// A script's result: a JSON object, possibly JSON-encoded as a string.
fn parse_json_object(body: &str) -> Option<serde_json::Value> {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| match v {
            serde_json::Value::String(s) => serde_json::from_str(&s).ok(),
            other => Some(other),
        })
        .filter(serde_json::Value::is_object)
}

/// Full-page frames (PNG at their CSS y) → one image `full.w` wide and
/// `full.h` tall (less when the page is shorter); later frames win overlaps.
fn stitch(frames: &[(Vec<u8>, f64)], full: FullPage) -> Result<image::DynamicImage, String> {
    let width = (full.w.round() as u32).max(1);
    let mut placed: Vec<(image::RgbaImage, u32)> = Vec::new();
    let mut bottom = 0u32;
    for (png, y) in frames {
        let mut img = image::load_from_memory_with_format(png, image::ImageFormat::Png)
            .map_err(|e| e.to_string())?;
        if img.width() != width {
            let h = ((u64::from(img.height()) * u64::from(width)) / u64::from(img.width().max(1)))
                .max(1) as u32;
            img = img.resize_exact(width, h, image::imageops::FilterType::Triangle);
        }
        let y = y.max(0.).round() as u32;
        bottom = bottom.max(y + img.height());
        placed.push((img.to_rgba8(), y));
    }
    let height = bottom.min((full.h.round() as u32).max(1));
    if placed.is_empty() || height == 0 {
        return Err("the page gave no frames".into());
    }
    let mut canvas = image::RgbaImage::new(width, height);
    for (img, y) in &placed {
        image::imageops::replace(&mut canvas, img, 0, i64::from(*y));
    }
    Ok(image::DynamicImage::ImageRgba8(canvas))
}

/// A screenshot on disk (full size, PNG) and the agent's copy.
struct ShotFiles {
    path: std::path::PathBuf,
    width: u32,
    height: u32,
    agent_base64: String,
    agent_mime: &'static str,
    agent_size: (u32, u32),
}

impl ShotFiles {
    fn describe(&self, full: Option<FullPage>) -> String {
        let copy = if self.agent_size == (self.width, self.height) {
            String::new()
        } else {
            format!(
                "; you get a {}x{} {} copy",
                self.agent_size.0,
                self.agent_size.1,
                if self.agent_mime == "image/jpeg" {
                    "JPEG"
                } else {
                    "PNG"
                }
            )
        };
        match full {
            Some(f) if f.total > f.h => format!(
                "{}x{} PNG of the full page, cut at {} of its {} CSS px height{copy}",
                self.width, self.height, f.h as u64, f.total as u64
            ),
            Some(_) => format!(
                "{}x{} PNG of the full page (1 px = 1 CSS px){copy}",
                self.width, self.height
            ),
            None => format!(
                "{}x{} PNG of the visible page (1 px = 1 CSS px when width matches the viewport){copy}",
                self.width, self.height
            ),
        }
    }
}

/// Largest agent image, base64 bytes: it rides in a 1 MiB RPC frame.
const AGENT_IMAGE_MAX: usize = 700_000;
/// Agent images stay under this many pixels on a side (model limits).
const AGENT_SIDE_MAX: u32 = 7_900;

/// Retina PNG → a 1 CSS px per pixel PNG under `dir` (cut to the capture's
/// height), plus the agent's copy: the PNG when small enough, else a
/// downscaled JPEG.
fn shot_files(
    png: &[u8],
    width: u32,
    dir: &std::path::Path,
    full: Option<FullPage>,
) -> Result<ShotFiles, String> {
    let img = image::load_from_memory_with_format(png, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    shot_image_files_sized(img, width, dir, full)
}

/// A stitched full page (already 1 px per CSS px) → [`ShotFiles`].
fn shot_image_files(
    img: image::DynamicImage,
    dir: &std::path::Path,
    full: Option<FullPage>,
) -> Result<ShotFiles, String> {
    let width = img.width();
    shot_image_files_sized(img, width, dir, full)
}

fn shot_image_files_sized(
    mut img: image::DynamicImage,
    width: u32,
    dir: &std::path::Path,
    full: Option<FullPage>,
) -> Result<ShotFiles, String> {
    use base64::Engine as _;
    let target = width.clamp(
        1,
        if full.is_some() {
            u32::MAX
        } else {
            MAX_SHOT_WIDTH
        },
    );
    if img.width() > target {
        let height =
            ((u64::from(img.height()) * u64::from(target)) / u64::from(img.width())).max(1) as u32;
        img = img.resize_exact(target, height, image::imageops::FilterType::Triangle);
    }
    if let Some(f) = full {
        let cap = (f.h.round() as u32).max(1);
        if img.height() > cap {
            img = img.crop_imm(0, 0, img.width(), cap);
        }
    }
    let mut bytes = std::io::Cursor::new(Vec::new());
    img.write_to(&mut bytes, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    let bytes = bytes.into_inner();
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let path = dir.join(format!(
        "{stamp}{}.png",
        if full.is_some() { "-full" } else { "" }
    ));
    std::fs::write(&path, &bytes).map_err(|e| e.to_string())?;
    let b64 = base64::engine::general_purpose::STANDARD;
    let (width, height) = (img.width(), img.height());
    if width.max(height) <= AGENT_SIDE_MAX && bytes.len() * 4 / 3 + 4 <= AGENT_IMAGE_MAX {
        return Ok(ShotFiles {
            path,
            width,
            height,
            agent_base64: b64.encode(&bytes),
            agent_mime: "image/png",
            agent_size: (width, height),
        });
    }
    let mut scale = (f64::from(AGENT_SIDE_MAX) / f64::from(width.max(height))).min(1.);
    loop {
        let (w, h) = (
            ((f64::from(width) * scale).round() as u32).max(1),
            ((f64::from(height) * scale).round() as u32).max(1),
        );
        let small = if (w, h) == (width, height) {
            img.to_rgb8()
        } else {
            img.resize_exact(w, h, image::imageops::FilterType::Triangle)
                .to_rgb8()
        };
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 72)
            .encode_image(&small)
            .map_err(|e| e.to_string())?;
        let data = b64.encode(&jpeg);
        if data.len() <= AGENT_IMAGE_MAX || w <= 160 {
            return Ok(ShotFiles {
                path,
                width,
                height,
                agent_base64: data,
                agent_mime: "image/jpeg",
                agent_size: (w, h),
            });
        }
        scale *= 0.75;
    }
}

/// The settle line is up while a loaded page's bitmap is still the previous
/// size. A real load already has the toolbar's progress bar.
pub(super) fn geometry_line(has_page: bool, loading: bool, paint_due: bool) -> bool {
    has_page && !loading && paint_due
}

/// Widest screenshot sent to an agent, in pixels.
const MAX_SHOT_WIDTH: u32 = 1600;

#[cfg(test)]
mod host_tests {
    use super::*;
    use crate::motion::SPATIAL;

    fn png(w: u32, h: u32, noisy: bool) -> Vec<u8> {
        let img = image::RgbImage::from_fn(w, h, |x, y| {
            if noisy {
                let v = (x.wrapping_mul(2_654_435_761) ^ y.wrapping_mul(40_503))
                    .wrapping_mul(2_246_822_519);
                image::Rgb([(v >> 8) as u8, (v >> 16) as u8, (v >> 24) as u8])
            } else {
                image::Rgb([200, 210, 220])
            }
        });
        let mut out = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    fn tmp() -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "keel-shot-files-{}-{}",
            std::process::id(),
            std::time::Instant::now().elapsed().as_nanos()
        ))
    }

    #[test]
    fn screenshots_shrink_to_the_page_width_and_save() {
        let dir = tmp();
        let files = shot_files(&png(200, 100, false), 100, &dir, None).unwrap();
        assert_eq!((files.width, files.height), (100, 50));
        assert_eq!(files.agent_mime, "image/png");
        assert!(files.path.starts_with(&dir) && files.path.is_file());
        let saved = image::open(&files.path).unwrap();
        assert_eq!((saved.width(), saved.height()), (100, 50));
        assert!(
            files
                .describe(None)
                .starts_with("100x50 PNG of the visible page")
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A tall full page: saved at full size (cut to the cap), the agent's
    /// copy a JPEG small enough for an RPC frame and a model.
    #[test]
    fn full_page_saves_png_and_sends_a_small_jpeg() {
        let dir = tmp();
        let full = parse_page_size(r#""{\"w\":400,\"h\":20000,\"vh\":800,\"sx\":0,\"sy\":1200}""#)
            .unwrap();
        assert_eq!(
            full,
            FullPage {
                w: 400.,
                h: FULL_PAGE_MAX,
                total: 20000.,
                vh: 800.,
                sx: 0.,
                sy: 1200.
            }
        );
        // Retina: twice the CSS width, a little taller than the cap.
        let files = shot_files(
            &png(800, 2 * 9000, true),
            400,
            &dir,
            Some(FullPage { h: 8000., ..full }),
        )
        .unwrap();
        assert_eq!((files.width, files.height), (400, 8000));
        assert_eq!(files.agent_mime, "image/jpeg");
        assert!(files.agent_base64.len() <= AGENT_IMAGE_MAX);
        assert!(files.agent_size.1 <= AGENT_SIDE_MAX);
        let saved = image::open(&files.path).unwrap();
        assert_eq!((saved.width(), saved.height()), (400, 8000));
        assert!(
            files
                .describe(Some(FullPage { h: 8000., ..full }))
                .contains("cut at 8000 of its 20000"),
            "{}",
            files.describe(Some(full))
        );
        assert!(parse_page_size("null").is_err());
        assert!(parse_page_size(r#"{"w":0,"h":10}"#).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Frames a viewport apart, the last clamped at the bottom, become one
    /// image: each frame's pixels land at its scroll offset.
    #[test]
    fn frames_stitch_at_their_offsets() {
        let frame = |shade: u8| {
            let img = image::RgbImage::from_pixel(100, 40, image::Rgb([shade, shade, shade]));
            let mut out = std::io::Cursor::new(Vec::new());
            image::DynamicImage::ImageRgb8(img)
                .write_to(&mut out, image::ImageFormat::Png)
                .unwrap();
            out.into_inner()
        };
        let full = FullPage {
            w: 100.,
            h: 100.,
            total: 100.,
            vh: 40.,
            sx: 0.,
            sy: 0.,
        };
        // 0, 40, then the bottom clamps the third frame to 60.
        let img = stitch(&[(frame(10), 0.), (frame(20), 40.), (frame(30), 60.)], full)
            .unwrap()
            .to_rgba8();
        assert_eq!(img.dimensions(), (100, 100));
        assert_eq!(img.get_pixel(5, 5)[0], 10);
        assert_eq!(img.get_pixel(5, 45)[0], 20);
        assert_eq!(img.get_pixel(5, 65)[0], 30);
        assert_eq!(img.get_pixel(5, 99)[0], 30);
        // Retina frames scale to the CSS width; a cap cuts the height.
        let img = stitch(
            &[(frame(10), 0.)],
            FullPage {
                w: 50.,
                h: 15.,
                ..full
            },
        )
        .unwrap();
        assert_eq!((img.width(), img.height()), (50, 15));
        assert!(stitch(&[], full).is_err());
    }

    #[test]
    fn preview_shell_is_immediate_and_rejects_stale_reads() {
        let mut tab = BrowserTab::new(1);
        let file = std::path::Path::new("/tmp/landing page.html");
        let first = tab.begin_preview(file);
        assert_eq!(tab.label(), "landing page.html");
        assert_eq!(
            tab.page.url.as_deref(),
            Some("file:///tmp/landing%20page.html")
        );
        assert!(tab.page.loading);
        assert!(!tab.is_empty_scratch());
        let second = tab.begin_preview(file);
        assert!(!tab.accepts_preview(first, file));
        assert!(tab.accepts_preview(second, file));
        tab.preview = None; // The user typed a new address.
        assert!(!tab.accepts_preview(second, file));
    }

    #[test]
    fn an_empty_teammate_web_tab_is_never_reusable_by_an_agent() {
        let mut tab = BrowserTab::new(1);
        assert!(tab.is_empty_scratch());
        tab.teammate_user_chat = Some("room-a".into());
        assert_eq!(tab.artifact_owner(), Some("room-a"));
        assert!(tab.owned_by_teammate_room("room-a"));
        assert!(!tab.owned_by_teammate_room("room-b"));
        assert!(!tab.is_empty_scratch());
        assert!(tab.is_teammate_user_browser());
        assert!(!tab.is_agent());
    }

    #[test]
    fn a_teammate_agent_tab_belongs_to_its_room_without_becoming_an_artifact() {
        let mut tab = BrowserTab::new(2);
        tab.agent = Some(AgentTab::new("room-a".into()));
        assert!(tab.is_agent());
        assert_eq!(tab.artifact_owner(), None);
        assert!(!tab.is_teammate_user_browser());
        assert!(tab.owned_by_teammate_room("room-a"));
        assert!(!tab.owned_by_teammate_room("room-b"));
    }

    #[test]
    fn tabs_are_named_by_title_then_file_then_host() {
        let mut tab = BrowserTab::new(1);
        assert_eq!(tab.label(), "New Tab");
        tab.page.url = Some("http://localhost:3000/a?b".into());
        assert_eq!(tab.label(), "localhost:3000");
        tab.preview = Some("/tmp/report.html".into());
        assert_eq!(tab.label(), "report.html");
        tab.page.title = "  Report  ".into();
        assert_eq!(tab.label(), "Report");
    }

    #[test]
    fn settle_line_waits_on_a_loaded_page_only() {
        assert!(!geometry_line(false, false, true));
        assert!(!geometry_line(true, true, true));
        assert!(!geometry_line(true, false, false));
        assert!(geometry_line(true, false, true));
    }

    #[test]
    fn browser_reveal_never_jumps_when_the_destination_first_paints() {
        let full = crate::browser::cef::PANEL_REVEAL_TIME;
        assert_eq!(browser_reveal(Duration::ZERO), 0.);
        assert!(browser_reveal(full / 2) > 0.5 && browser_reveal(full / 2) < 1.);
        assert_eq!(browser_reveal(full), 1.);
        assert_eq!(browser_reveal(full * 2), 1.);
    }

    #[test]
    fn browser_glide_uses_less_than_half_its_travel_in_the_first_100_ms() {
        let total = browser_glide_duration(0., 1.);
        let at = Duration::from_millis(100);
        let position = browser_glide(0., 1., at, total);
        assert!(position > 0. && position < 0.5);
        assert_eq!(total, crate::motion::PANEL_OPEN);
        assert_eq!(browser_glide_duration(1., 0.), crate::motion::PANEL_CLOSE);
        let reverse = browser_glide_duration(position, 0.);
        assert_eq!(
            browser_glide(position, 0., Duration::ZERO, reverse),
            position
        );
        assert_eq!(browser_glide(position, 0., reverse, reverse), 0.);
    }

    #[test]
    fn expand_duration_scales_with_travel_distance() {
        assert_eq!(expand_duration(0., 1.), SPATIAL);
        assert_eq!(expand_duration(1., 0.), SPATIAL);
        let partial = expand_duration(0.5, 0.);
        assert!(partial < SPATIAL);
        assert!((partial.as_secs_f32() - SPATIAL.mul_f32(0.7).as_secs_f32()).abs() < 1e-4);
        assert!(
            (expand_duration(0.5, 0.5).as_secs_f32() - SPATIAL.mul_f32(0.4).as_secs_f32()).abs()
                < 1e-4
        );
    }

    #[test]
    fn expand_progress_starts_smoothly_without_jumps() {
        let dur = SPATIAL;
        // Expanding from 0 to 1:
        assert_eq!(expand_progress(0., 1., Duration::ZERO, dur), 0.);
        assert_eq!(expand_progress(0., 1., dur, dur), 1.);
        assert_eq!(
            expand_progress(0., 1., dur + Duration::from_millis(50), dur),
            1.
        );

        // Mid-flight reversal from 0.4 back to 0.0 starts EXACTLY at 0.4 (no sudden jump):
        assert_eq!(expand_progress(0.4, 0., Duration::ZERO, dur), 0.4);
        assert_eq!(expand_progress(0.4, 0., dur, dur), 0.);

        // Monotonic motion during reversal:
        let p1 = expand_progress(0.4, 0., Duration::from_millis(100), dur);
        let p2 = expand_progress(0.4, 0., Duration::from_millis(200), dur);
        assert!(p1 < 0.4 && p1 > p2 && p2 > 0.);
    }

    #[test]
    fn hud_nudge_lifts_smoothly_and_respects_reduced_motion() {
        assert_eq!(hud_nudge_frame(HUD_NUDGE_DUR, false), (0., 0.));

        let (dy, hi) = hud_nudge_frame(Duration::from_millis(80), false);
        assert!(dy < 0., "expected upward lift, got {dy}");
        assert!(hi > 0. && hi < 1., "expected decaying highlight, got {hi}");

        for elapsed in [Duration::ZERO, Duration::from_millis(80), HUD_NUDGE_DUR] {
            assert_eq!(hud_nudge_frame(elapsed, true), (0., 0.));
        }
    }

    #[test]
    fn hud_presence_enters_exits_reverses_and_respects_reduced_motion() {
        let t0 = Instant::now();
        let mut p = HudPresence::hidden();
        assert!(!p.mounted(t0));

        // Entry starts from HUD_ENTER_DY with front-loaded glide and settles to (1, 0).
        p.set(true, t0, false);
        assert!(p.mounted(t0));
        assert_eq!(p.look_at(t0), (0., HUD_ENTER_DY));
        let mid_in = t0 + Duration::from_millis(90);
        let (op_mid, dy_mid) = p.look_at(mid_in);
        assert!(
            op_mid > 0.6 && op_mid < 1.,
            "expected front-loaded fade, got {op_mid}"
        );
        assert!(
            dy_mid > 0. && dy_mid < HUD_ENTER_DY * 0.5,
            "expected fast settle, got {dy_mid}"
        );
        assert_eq!(p.look_at(t0 + HUD_ENTER), (1., 0.));
        assert!(!p.animating(t0 + HUD_ENTER));

        // Interrupting entry mid-flight reverses smoothly from current live (opacity, dy).
        let mut rev = HudPresence::hidden();
        rev.set(true, t0, false);
        let at_rev = t0 + Duration::from_millis(80);
        let live = rev.look_at(at_rev);
        rev.set(false, at_rev, false);
        assert!(rev.leaving(at_rev));
        assert_eq!(rev.look_at(at_rev), live);
        assert_eq!(rev.look_at(at_rev + HUD_EXIT), (0., HUD_EXIT_DY));

        let mut r = HudPresence::hidden();
        r.set(true, t0, true);
        assert_eq!(r.look_at(t0), (1., 0.));
        assert!(r.mounted(t0));
        assert!(!r.animating(t0));
        r.set(false, t0, true);
        assert_eq!(r.look_at(t0), (0., 0.));
        assert!(!r.mounted(t0));
        assert!(!r.leaving(t0));
    }

    #[test]
    fn hud_label_cut_does_not_resume_stale_motion() {
        let t0 = Instant::now();
        let mut label = RollingLabel::default();
        let mut width = Some(WidthTween::settled(120.));
        assert!(!label.commit("Agent in control", t0, true));
        assert!(label.commit("Agent · Read", t0, true));
        assert!(width.as_mut().unwrap().retarget(92., t0, true));
        let half = t0 + Duration::from_millis(80);
        let roll_id = label.roll;
        let width_id = width.unwrap().generation;

        // Toggle reduced while text and width are both moving.
        settle_hud_label(&mut label, &mut width, "Agent · Read", 92., half);
        assert!(label.prev.is_empty());
        assert_eq!(label.roll, roll_id);
        assert!(!width.unwrap().animating(half));
        assert_eq!(width.unwrap().value_at(half), 92.);

        // Restore normal motion immediately. The old animation is gone, while
        // a later real status change uses a fresh id and the settled width.
        assert!(!label.commit("Agent · Read", half, true));
        assert!(label.prev.is_empty());
        assert!(label.commit("Agent · Navigate", half, true));
        assert_eq!(label.roll, roll_id + 1);
        assert!(width.as_mut().unwrap().retarget(112., half, true));
        assert_eq!(width.unwrap().generation, width_id + 1);
        assert_eq!(width.unwrap().from, 92.);
    }

    #[test]
    fn hud_presence_cuts_in_flight_when_reduced_motion_changes() {
        let t0 = Instant::now();
        let mid = t0 + Duration::from_millis(50);
        let mut p = HudPresence::hidden();
        p.set(true, t0, false);
        assert!(p.animating(mid));
        p.set(true, mid, true);
        assert_eq!(p.look_at(mid), (1., 0.));
        assert!(!p.animating(mid));
        p.set(true, mid, false);
        assert!(!p.animating(mid), "restoring motion must not replay entry");

        p.set(false, mid, false);
        let mid_exit = mid + Duration::from_millis(30);
        assert!(p.leaving(mid_exit));
        p.set(false, mid_exit, true);
        assert_eq!(p.look_at(mid_exit), (0., 0.));
        assert!(!p.mounted(mid_exit));
        assert!(!p.animating(mid_exit));
    }
}
