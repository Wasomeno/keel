//! Right-edge chat timeline rail: one hairline dash per user turn. A scrollspy
//! lights the turn under the reading line; hovering a dash shows its text.

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    Animation, AnimationExt, AnyElement, Bounds, ClickEvent, Context, Element, ElementId,
    GlobalElementId, Hitbox, HitboxBehavior, InspectorElementId, IntoElement, LayoutId,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Render, Window, div, point,
    prelude::*, px, size,
};
use keel_proto::ChatStatus;
use keel_theme::Tokens;

use super::KeelWindow;
use crate::hover_fade::Fade;
use crate::style::{HEADER_HEIGHT, KeelStyled, c, zpx};

const RAIL_WIDTH: f32 = 34.0;
const RAIL_RIGHT_INSET: f32 = 12.0;
const PDF_RAIL_RIGHT_INSET: f32 = 4.0;
const RAIL_SLIDE_PX: f32 = 8.0;
const RAIL_PAD_Y: f32 = 6.0;
const PREVIEW_MAX_WIDTH: f32 = 280.0;
const PREVIEW_H: f32 = 32.0;
const PREVIEW_GAP: f32 = 10.0;
/// The hover card slides this far (px) out from the rail as it fades in.
const PREVIEW_SLIDE: f32 = 4.0;
const TICK_MIN_PITCH: f32 = 7.0;
const TICK_MAX_PITCH: f32 = 11.0;
/// Mid-scroll resting place of the reading line, as a fraction of the
/// transcript viewport height.
const READING_MID: f32 = 1.0 / 3.0;

#[derive(Clone)]
struct TimelinePoint {
    row_ix: usize,
    preview: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct TimelineSyncKey {
    active_chat: bool,
    points_ptr: usize,
    transcript_empty: bool,
    running_since: Option<Instant>,
    t: Tokens,
    reduced: bool,
}

/// Independent overlay view for the right-edge chat timeline rail so its
/// scroll-wake and hover animations never trigger `owner_animating` on the
/// transcript's `gpui::list` layer or rebuild `KeelWindow`.
pub(super) struct ChatTimelineView {
    active_chat: bool,
    points: Rc<Vec<(usize, String)>>,
    timeline_points: Rc<Vec<TimelinePoint>>,
    transcript_empty: bool,
    running_since: Option<Instant>,
    t: Tokens,
    reduced: bool,
    presence: crate::motion::Presence,
    list_state: gpui::ListState,
    stick_flag: Rc<Cell<bool>>,
    dock_h: Rc<Cell<f32>>,
    scroll_until: Rc<Cell<Option<Instant>>>,
    on_jump_row: Rc<dyn Fn(usize, &mut Window, &mut gpui::App)>,
    on_jump_latest: Rc<dyn Fn(&mut Window, &mut gpui::App)>,
}

impl ChatTimelineView {
    pub(super) fn new(
        t: Tokens,
        reduced: bool,
        list_state: gpui::ListState,
        stick_flag: Rc<Cell<bool>>,
        dock_h: Rc<Cell<f32>>,
        scroll_until: Rc<Cell<Option<Instant>>>,
        on_jump_row: Rc<dyn Fn(usize, &mut Window, &mut gpui::App)>,
        on_jump_latest: Rc<dyn Fn(&mut Window, &mut gpui::App)>,
    ) -> Self {
        Self {
            active_chat: false,
            points: Rc::default(),
            timeline_points: Rc::default(),
            transcript_empty: true,
            running_since: None,
            t,
            reduced,
            presence: crate::motion::Presence::hidden()
                .with_durations(Duration::from_millis(180), Duration::from_millis(140)),
            list_state,
            stick_flag,
            dock_h,
            scroll_until,
            on_jump_row,
            on_jump_latest,
        }
    }

    pub(super) fn cut(&mut self) {
        self.presence.cut();
    }

    pub(super) fn shown(&self) -> bool {
        self.presence.shown()
    }

    fn sync(
        &mut self,
        active_chat: bool,
        points: Rc<Vec<(usize, String)>>,
        transcript_empty: bool,
        running_since: Option<Instant>,
        t: Tokens,
        reduced: bool,
    ) {
        if !Rc::ptr_eq(&self.points, &points) {
            self.timeline_points = Rc::new(
                points
                    .iter()
                    .map(|(row_ix, preview)| TimelinePoint {
                        row_ix: *row_ix,
                        preview: preview.clone(),
                    })
                    .collect(),
            );
            self.points = points;
        }
        self.active_chat = active_chat;
        self.transcript_empty = transcript_empty;
        self.running_since = running_since;
        self.t = t;
        self.reduced = reduced;
    }

    fn is_at_bottom(&self) -> bool {
        if self.transcript_empty || self.points.is_empty() {
            return true;
        }
        let max = self.list_state.max_offset_for_scrollbar().y;
        if max <= zpx(0.) {
            return true;
        }
        let current = -self.list_state.scroll_px_offset_for_scrollbar().y;
        self.stick_flag.get()
            || (max - current) <= crate::transcript::TranscriptState::RE_ENGAGE_THRESHOLD
    }

    fn is_at_top(&self) -> bool {
        if self.transcript_empty || self.points.is_empty() {
            return true;
        }
        let current = -self.list_state.scroll_px_offset_for_scrollbar().y;
        current <= crate::transcript::TranscriptState::RE_ENGAGE_THRESHOLD
    }

    /// 0 at the top of the chat, 1 at the bottom.
    fn scroll_progress(&self, at_top: bool, at_bottom: bool) -> f32 {
        if at_bottom {
            return 1.0;
        }
        if at_top {
            return 0.0;
        }
        let max = f32::from(self.list_state.max_offset_for_scrollbar().y);
        let current = f32::from(-self.list_state.scroll_px_offset_for_scrollbar().y);
        if max <= 0.0 {
            return 1.0;
        }
        (current / max).clamp(0.0, 1.0)
    }
}

impl Render for ChatTimelineView {
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let host = div().absolute().top_0().right_0().bottom_0().w(px(0.));
        let now = Instant::now();
        if !self.active_chat || self.points.is_empty() {
            self.presence.cut();
            return host;
        }

        // Hide sparse 1-2 turn timelines so lonely hairlines don't clutter the margin.
        let want_rail = self.points.len() >= 3;
        self.presence.set(want_rail, now, self.reduced);
        if self.presence.animating(now) {
            window.request_animation_frame();
        }
        if !self.presence.mounted(now) {
            return host;
        }
        let look = self.presence.look_at(now);
        let leaving = self.presence.leaving(now);

        let at_bottom = self.is_at_bottom();
        let at_top = self.is_at_top();
        let top_ix = self.list_state.logical_scroll_top().item_ix;
        let max_scroll = f32::from(self.list_state.max_offset_for_scrollbar().y);
        let viewport_h = f32::from(self.list_state.viewport_bounds().size.height);
        let frac = reading_line_frac(
            self.scroll_progress(at_top, at_bottom),
            reading_end_span(viewport_h, max_scroll),
        );
        let reading_ix = reading_row(&self.list_state, top_ix, frac);
        let active = active_turn(&self.timeline_points, reading_ix, at_top, at_bottom);

        let viewport_h = f32::from(window.viewport_size().height);
        let safe_top = f32::from(HEADER_HEIGHT) + 16.0;
        let safe_bottom = self.dock_h.get().max(88.0) + 16.0;
        let avail_h = (viewport_h - safe_top - safe_bottom).max(60.0);
        let rail_pad_y = f32::from(zpx(RAIL_PAD_Y)).round();
        let total_items = self.timeline_points.len();
        let ticks_avail = (avail_h - 2.0 * rail_pad_y).max(20.0);
        let pitch = (compute_pitch(ticks_avail, total_items) * crate::style::zoom())
            .min(ticks_avail / (total_items as f32))
            .max(4.0)
            .floor();
        let rail_h = 2.0 * rail_pad_y + pitch * total_items as f32;
        let rail_top = (safe_top + ((avail_h - rail_h) * 0.5).max(0.0)).round();

        host.child(TimelineRail {
            id: "chat-timeline-rail",
            right_inset: RAIL_RIGHT_INSET,
            keyboard: false,
            t: self.t,
            points: self.timeline_points.clone(),
            active,
            rail_top,
            rail_h,
            rail_pad_y,
            pitch,
            presence_opacity: look.opacity,
            leaving,
            scroll_until: self.scroll_until.get(),
            running: self.running_since.is_some(),
            reduced: self.reduced,
            on_jump_row: self.on_jump_row.clone(),
            on_jump_latest: Some(self.on_jump_latest.clone()),
        })
    }
}

pub(super) fn pdf_rail_width() -> Pixels {
    zpx(RAIL_WIDTH + PDF_RAIL_RIGHT_INSET)
}

pub(super) fn pdf_rail_capacity(height: f32) -> usize {
    let available = (height - f32::from(zpx(2. * RAIL_PAD_Y + 16.))).max(0.);
    ((available / f32::from(zpx(TICK_MIN_PITCH))) as usize).max(1)
}

pub(super) fn pdf_timeline(
    pages: Range<usize>,
    count: usize,
    active: usize,
    height: f32,
    t: Tokens,
    reduced: bool,
    on_jump: impl Fn(usize, &mut Window, &mut gpui::App) + 'static,
) -> impl IntoElement {
    let rail_pad_y = f32::from(zpx(RAIL_PAD_Y));
    let ticks_avail = (height - 2. * rail_pad_y - f32::from(zpx(16.))).max(0.);
    let pitch = f32::from(zpx(TICK_MAX_PITCH))
        .min(ticks_avail / pages.len().max(1) as f32)
        .max(1.);
    let rail_h = 2. * rail_pad_y + pitch * pages.len() as f32;
    let active = pages.contains(&active).then(|| active - pages.start);
    TimelineRail {
        id: "pdf-timeline-rail",
        right_inset: PDF_RAIL_RIGHT_INSET,
        keyboard: true,
        t,
        points: Rc::new(
            pages
                .map(|page| TimelinePoint {
                    row_ix: page,
                    preview: format!("Page {} of {count}", page + 1),
                })
                .collect(),
        ),
        active,
        rail_top: ((height - rail_h) * 0.5).max(0.),
        rail_h,
        rail_pad_y,
        pitch,
        presence_opacity: 1.,
        leaving: false,
        scroll_until: None,
        running: false,
        reduced,
        on_jump_row: Rc::new(on_jump),
        on_jump_latest: None,
    }
}

impl KeelWindow {
    /// Syncs non-scroll timeline inputs into [`ChatTimelineView`] only when they change.
    pub(super) fn sync_chat_timeline(&mut self, t: Tokens, cx: &mut Context<Self>) {
        let active_chat = self.current_chat.is_some()
            && self.active_bot().is_none()
            && !(self.right_panel_expanded() && self.right_panel_open())
            && self.chat_reveal.is_none();
        let points = self.transcript.user_points_rc();
        let transcript_empty = self.transcript.items.is_empty();
        let running_since =
            (self.active_status() == Some(ChatStatus::Running)).then_some(self.loader_seed.0);
        let reduced = self.reduced();
        let key = TimelineSyncKey {
            active_chat,
            points_ptr: Rc::as_ptr(&points) as usize,
            transcript_empty,
            running_since,
            t,
            reduced,
        };
        if self.timeline_sync_key == Some(key) {
            return;
        }
        self.timeline_sync_key = Some(key);
        self.timeline_view.update(cx, |view, _| {
            view.sync(
                active_chat,
                points,
                transcript_empty,
                running_since,
                t,
                reduced,
            );
        });
    }
}

fn compute_pitch(avail_h: f32, count: usize) -> f32 {
    if count == 0 {
        return TICK_MAX_PITCH;
    }
    let raw = avail_h / count as f32;
    if raw >= TICK_MAX_PITCH {
        TICK_MAX_PITCH
    } else if raw >= TICK_MIN_PITCH {
        raw
    } else {
        raw.max(4.0)
    }
}

/// How much of the scroll range is used to ramp the reading line in from
/// the top (and out to the bottom). One viewport when the chat is long
/// enough; at most half the range so the two ramps never overlap.
fn reading_end_span(viewport_h: f32, max_scroll: f32) -> f32 {
    if max_scroll <= 0.0 {
        return 0.5;
    }
    (viewport_h / max_scroll).clamp(0.05, 0.5)
}

/// Where the reading line sits in the viewport (0 = top, 1 = bottom).
/// At the top of the chat it is at the top, so a short first turn stays
/// active; at the bottom it is at the bottom, so a short last turn is
/// reachable; through the middle it rests near [`READING_MID`].
fn reading_line_frac(progress: f32, end_span: f32) -> f32 {
    let p = progress.clamp(0.0, 1.0);
    let span = end_span.clamp(0.05, 0.5);
    if p <= span {
        return READING_MID * (p / span);
    }
    if p >= 1.0 - span {
        return READING_MID + (1.0 - READING_MID) * ((p - (1.0 - span)) / span);
    }
    READING_MID
}

/// The turn the reading line is in: the last turn whose first row is at or
/// above `reading_row`. Pinned to the first turn at the top of the chat
/// (even if a later turn's start already sits below the resting line) and
/// to the last turn at the bottom, so short turns at both ends are
/// reachable. If the chat fits in the viewport, the last turn wins.
fn active_turn(
    points: &[TimelinePoint],
    reading_row: usize,
    at_top: bool,
    at_bottom: bool,
) -> Option<usize> {
    if points.is_empty() {
        return None;
    }
    if at_bottom {
        return Some(points.len() - 1);
    }
    if at_top {
        return Some(0);
    }
    // User points are emitted in transcript row order.
    Some(
        points
            .partition_point(|p| p.row_ix <= reading_row)
            .saturating_sub(1),
    )
}

/// The last list row whose top edge is at or above the reading line.
fn reading_row(list: &gpui::ListState, top_ix: usize, frac: f32) -> usize {
    let viewport = list.viewport_bounds();
    let line = viewport.top() + viewport.size.height * frac;
    let mut last = top_ix;
    for ix in top_ix..list.item_count() {
        match list.bounds_for_item(ix) {
            Some(b) if b.top() <= line => last = ix,
            _ => break,
        }
    }
    last
}

/// The active turn for a scroll position, used to test that a continuous
/// sweep visits every turn. `starts` are document Y positions of each
/// turn's first row.
#[cfg(test)]
fn active_from_scroll(
    starts: &[f32],
    scroll: f32,
    max_scroll: f32,
    viewport_h: f32,
    threshold: f32,
) -> Option<usize> {
    if starts.is_empty() {
        return None;
    }
    let at_top = scroll <= threshold;
    let at_bottom = max_scroll - scroll <= threshold;
    if at_bottom {
        return Some(starts.len() - 1);
    }
    if at_top {
        return Some(0);
    }
    let progress = if max_scroll <= 0.0 {
        1.0
    } else {
        (scroll / max_scroll).clamp(0.0, 1.0)
    };
    let line = scroll + viewport_h * reading_line_frac(progress, reading_end_span(viewport_h, max_scroll));
    Some(starts.iter().rposition(|&y| y <= line).unwrap_or(0))
}

/// A dash's look: (width, height, color). `viewing` and `hover` are 0..1
/// fades; `wake` and `rail` lift the whole rail a little while scrolling and
/// while the pointer is on it.
fn dash_style(
    t: Tokens,
    viewing: f32,
    hover: f32,
    wake: f32,
    rail: f32,
    pressed: bool,
) -> (f32, f32, gpui::Hsla) {
    let width = 8.0 + 8.0 * viewing + 2.0 * hover - if pressed { 1.5 } else { 0.0 };
    let height = if viewing > 0.5 || hover > 0.5 { 2.0 } else { 1.5 };
    let idle = 0.34 + 0.14 * wake + 0.10 * rail;
    let lit = 0.80 + 0.14 * wake;
    let alpha = (idle + (lit - idle) * viewing + 0.22 * hover).min(1.0);
    let color = if pressed {
        c(t.accent)
    } else {
        c(t.text_faint)
            .blend(c(t.text).opacity(viewing.max(hover)))
            .opacity(alpha)
    };
    (width, height, color)
}

/// Mix the running breath (`pulse`, 0.45..1) with the dash's resting alpha.
/// `run` is 1 while a reply is in flight and eases to 0 when it ends, so the
/// pulse settles instead of snapping off.
fn running_dash_opacity(pulse: f32, run: f32, rest: f32) -> f32 {
    rest * (1.0 - run) + pulse * run
}

/// The last dash, when a reply is in flight: a soft opacity breath on a
/// solid text-colored mark. Under reduced motion it stays at the peak,
/// with no loop. When the run ends, `run` eases to 0 and the mark
/// returns to `color`.
fn running_dash(
    t: Tokens,
    width: f32,
    height: f32,
    color: gpui::Hsla,
    pulse: bool,
    run: f32,
    reduced: bool,
) -> AnyElement {
    let mark = || div().w(zpx(width)).h(zpx(height)).rounded_full();
    if !pulse || run <= 0.005 {
        return mark().bg(color).into_any_element();
    }
    if reduced {
        return mark().bg(c(t.text)).into_any_element();
    }
    let rest = color.a;
    mark()
        .bg(c(t.text))
        .with_animation(
            "timeline-run-pulse",
            Animation::new(crate::motion::PULSE)
                .repeat()
                .with_easing(gpui::pulsating_between(0.45, 1.0)),
            move |el, delta| el.opacity(running_dash_opacity(delta, run, rest)),
        )
        .into_any_element()
}


struct TimelineState {
    rail_fade: Fade,
    scroll_fade: Fade,
    active_ix: Option<usize>,
    changing: Vec<usize>,
    tick_fades: Vec<Fade>,
    active_fades: Vec<Fade>,
    scratch_tick_ts: Vec<f32>,
    scratch_active_ts: Vec<f32>,
    hovered_ix: Option<usize>,
    shown_ix: Option<usize>,
    pressed_ix: Option<usize>,
    /// Frozen snapshot while `leaving` is true so dashes never snap/resize mid-exit.
    exit_snapshot: Option<Option<usize>>,
    /// 1 while a reply is running, eases out over [`crate::motion::FAST`] when it ends.
    run_fade: Fade,
}

impl Default for TimelineState {
    fn default() -> Self {
        Self {
            // The hover card: in over BASE, out over 100 ms, on ease_out_strong.
            rail_fade: Fade::new_with(
                false,
                crate::motion::BASE,
                Duration::from_millis(100),
                true,
            ),
            scroll_fade: Fade::new_with(
                false,
                Duration::from_millis(110),
                Duration::from_millis(420),
                false,
            ),
            active_ix: None,
            changing: Vec::new(),
            tick_fades: Vec::new(),
            active_fades: Vec::new(),
            scratch_tick_ts: Vec::new(),
            scratch_active_ts: Vec::new(),
            hovered_ix: None,
            shown_ix: None,
            pressed_ix: None,
            exit_snapshot: None,
            run_fade: Fade::new_with(false, Duration::from_millis(1), crate::motion::FAST, true),
        }
    }
}

impl TimelineState {
    fn ensure_ticks(&mut self, count: usize, active: Option<usize>) {
        if self.tick_fades.len() != count {
            self.tick_fades.resize(
                count,
                Fade::new_with(false, crate::motion::FAST, Duration::from_millis(100), true),
            );
        }
        if self.active_fades.len() != count {
            self.active_ix = active.filter(|&ix| ix < count);
            self.changing.retain(|ix| *ix < count);
            self.scratch_tick_ts.resize(count, 0.);
            self.scratch_active_ts = (0..count)
                .map(|ix| if Some(ix) == active { 1. } else { 0. })
                .collect();
            self.active_fades = (0..count)
                .map(|ix| {
                    Fade::new_with(
                        active == Some(ix),
                        Duration::from_millis(140),
                        crate::motion::FAST,
                        true,
                    )
                })
                .collect();
        }
    }
}

struct TimelineRail {
    id: &'static str,
    right_inset: f32,
    keyboard: bool,
    t: Tokens,
    points: Rc<Vec<TimelinePoint>>,
    active: Option<usize>,
    rail_top: f32,
    rail_h: f32,
    rail_pad_y: f32,
    pitch: f32,
    presence_opacity: f32,
    leaving: bool,
    scroll_until: Option<Instant>,
    running: bool,
    reduced: bool,
    on_jump_row: Rc<dyn Fn(usize, &mut Window, &mut gpui::App)>,
    on_jump_latest: Option<Rc<dyn Fn(&mut Window, &mut gpui::App)>>,
}

impl TimelineRail {
    fn slot_center_y(&self, ix: usize) -> f32 {
        self.rail_pad_y + (ix as f32 + 0.5) * self.pitch
    }
}

fn timeline_slot_at(
    hb: &Hitbox,
    strip: Bounds<Pixels>,
    pitch: f32,
    total_items: usize,
    pos: gpui::Point<Pixels>,
    window: &Window,
) -> Option<usize> {
    if total_items == 0 || pitch <= 0.0 || !hb.is_hovered(window) {
        return None;
    }
    slot_at_y(pos.y - strip.origin.y, pitch, total_items)
}

fn slot_at_y(offset: Pixels, pitch: f32, total_items: usize) -> Option<usize> {
    let y = f32::from(offset);
    if y < 0.0 || pitch <= 0.0 {
        return None;
    }
    let ix = (y / pitch).floor() as usize;
    (ix < total_items).then_some(ix)
}

impl IntoElement for TimelineRail {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl Element for TimelineRail {
    type RequestLayoutState = (AnyElement, Rc<RefCell<TimelineState>>);
    type PrepaintState = (Hitbox, Bounds<Pixels>);

    fn id(&self) -> Option<ElementId> {
        Some(self.id.into())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut gpui::App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let total_items = self.points.len();
        let state =
            window.with_element_state(id.unwrap(), |s: Option<Rc<RefCell<TimelineState>>>, _| {
                let s = s.unwrap_or_default();
                (s.clone(), s)
            });
        let now = Instant::now();
        let leaving = self.leaving;
        let scroll_active =
            !leaving && !self.reduced && self.scroll_until.is_some_and(|until| now < until);
        let (
            wake,
            rail_t,
            run_t,
            shown_ix,
            pressed_ix,
            tick_ts,
            active_ts,
            moving,
        ) = {
            let mut st = state.borrow_mut();
            st.ensure_ticks(total_items, self.active);
            let eff_active = if leaving {
                *st.exit_snapshot.get_or_insert(self.active)
            } else {
                st.exit_snapshot = Some(self.active);
                self.active
            };
            let mut wake_moving = if leaving {
                false
            } else {
                st.scroll_fade.set(scroll_active, now, self.reduced)
            };
            let (wake, wm) = st.scroll_fade.value(now);
            wake_moving |= wm;
            let eff_active = eff_active.filter(|&ix| ix < total_items);
            if !leaving && eff_active != st.active_ix {
                for ix in [st.active_ix, eff_active].into_iter().flatten() {
                    st.active_fades[ix].set(Some(ix) == eff_active, now, self.reduced);
                    if !st.changing.contains(&ix) {
                        st.changing.push(ix);
                    }
                }
                st.active_ix = eff_active;
            }
            let (rail_t, rail_moving) = st.rail_fade.value(now);
            // Fully settled markers need no per-frame interpolation.
            let mut changing = std::mem::take(&mut st.changing);
            changing.retain(|&ix| {
                let (tick, tm) = st.tick_fades[ix].value(now);
                let (active, am) = st.active_fades[ix].value(now);
                st.scratch_tick_ts[ix] = tick;
                st.scratch_active_ts[ix] = active;
                tm || am
            });
            let tick_moving = !changing.is_empty();
            st.changing = changing;
            let tick_ts = std::mem::take(&mut st.scratch_tick_ts);
            let active_ts = std::mem::take(&mut st.scratch_active_ts);
            let run_moving = st.run_fade.set(self.running && !leaving, now, self.reduced);
            let (run_t, rm) = st.run_fade.value(now);
            (
                wake,
                rail_t,
                run_t,
                st.shown_ix,
                st.pressed_ix,
                tick_ts,
                active_ts,
                scroll_active || wake_moving || rail_moving || tick_moving || run_moving || rm,
            )
        };
        if moving {
            window.request_animation_frame();
        }

        let t = self.t;
        let pitch = self.pitch;
        let last_ix = self.points.len().saturating_sub(1);
        // Chat history shares a single hit target and paint pass. Keep the
        // latest dash's pulse and every keyboard-focusable PDF tick as elements.
        let batched = if self.keyboard { 0 } else { last_ix };
        let mut tick_rows = Vec::with_capacity(total_items - batched + 1);
        if batched > 0 {
            let points = self.points.clone();
            let on_jump = self.on_jump_row.clone();
            let top = Rc::new(Cell::new(px(0.)));
            let measured_top = top.clone();
            let fades = state.clone();
            let right_pad = zpx(6.);
            let marks = gpui::canvas(
                move |bounds, _, _| measured_top.set(bounds.top()),
                move |bounds, _, window, _| {
                    let st = fades.borrow();
                    let visible =
                        (f32::from(window.viewport_size().height - bounds.top()) / pitch).ceil();
                    for ix in 0..batched.min(visible as usize) {
                        let (w, h, color) = dash_style(
                            t,
                            st.scratch_active_ts[ix],
                            st.scratch_tick_ts[ix],
                            wake,
                            rail_t,
                            !leaving && pressed_ix == Some(ix),
                        );
                        let height = zpx(h);
                        let width = zpx(w);
                        let x = bounds.right() - right_pad - width;
                        let y = bounds.top() + px((ix as f32 + 0.5) * pitch) - height * 0.5;
                        let rect = Bounds::new(point(x, y), size(width, height));
                        window.paint_quad(gpui::fill(rect, color).corner_radii(height * 0.5));
                    }
                },
            )
            .size_full();
            tick_rows.push(
                div()
                    .id("timeline-history")
                    .w_full()
                    .h(px(pitch * batched as f32))
                    .cursor_pointer()
                    .on_click(move |event: &ClickEvent, window, cx| {
                        let slot = |y| slot_at_y(y - top.get(), pitch, batched);
                        let Some(ix) = slot(event.position().y) else {
                            return;
                        };
                        // Dragging between marks is not a click on either one.
                        if let ClickEvent::Mouse(mouse) = event
                            && slot(mouse.down.position.y) != Some(ix)
                        {
                            return;
                        }
                        on_jump(points[ix].row_ix, window, cx);
                    })
                    .child(marks)
                    .into_any_element(),
            );
        }

        for (ix, point) in self.points.iter().enumerate().skip(batched) {
            let hover_t = tick_ts.get(ix).copied().unwrap_or(0.0);
            let viewing_t = active_ts.get(ix).copied().unwrap_or(0.0);
            let is_pressed = !leaving && pressed_ix == Some(ix);
            let (line_w, line_h, color) =
                dash_style(t, viewing_t, hover_t, wake, rail_t, is_pressed);
            let mark = running_dash(
                t,
                line_w,
                line_h,
                color,
                ix == last_ix && !leaving,
                run_t,
                self.reduced,
            );

            let row_ix = point.row_ix;
            let on_jump = self.on_jump_row.clone();
            let on_latest = self.on_jump_latest.clone();
            tick_rows.push(
                div()
                    .id(("timeline-tick", ix))
                    .w_full()
                    .h(px(pitch))
                    .px(zpx(6.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_end()
                    .cursor_pointer()
                    .when(self.keyboard, |d| {
                        d.aria_label(point.preview.clone())
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(|s| s.bg(c(t.selected)))
                    })
                    // The last dash is the newest turn: it goes to the bottom.
                    .on_click(move |_: &ClickEvent, window, cx| {
                        if ix == last_ix && let Some(on_latest) = &on_latest {
                            on_latest(window, cx)
                        } else {
                            on_jump(row_ix, window, cx)
                        }
                    })
                    .child(mark)
                    .into_any_element(),
            );
        }
        {
            let mut st = state.borrow_mut();
            st.scratch_tick_ts = tick_ts;
            st.scratch_active_ts = active_ts;
        }

        let preview_card = if !leaving && rail_t > 0.005 {
            shown_ix
                .filter(|&ix| ix < self.points.len())
                .map(|ix| self.render_preview_card(ix, rail_t, t))
        } else {
            None
        };

        let right_inset = self.right_inset - RAIL_SLIDE_PX * (1.0 - self.presence_opacity);

        let mut rail_el = div()
            .id("chat-timeline-box")
            .absolute()
            .top(px(self.rail_top))
            .right(zpx(right_inset))
            .w(zpx(RAIL_WIDTH))
            .h(px(self.rail_h))
            .py(px(self.rail_pad_y))
            .opacity(self.presence_opacity)
            .flex()
            .flex_col()
            .children(tick_rows)
            .children(preview_card)
            .into_any_element();

        (rail_el.request_layout(window, cx), (rail_el, state))
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (el, _): &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut gpui::App,
    ) -> Self::PrepaintState {
        el.prepaint(window, cx);
        let total_items = self.points.len();
        let strip = Bounds {
            origin: point(bounds.origin.x, bounds.origin.y + px(self.rail_pad_y)),
            size: size(
                bounds.size.width,
                px((total_items as f32 * self.pitch).max(0.0)),
            ),
        };
        (window.insert_hitbox(strip, HitboxBehavior::Normal), strip)
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        (el, state): &mut Self::RequestLayoutState,
        (hitbox, strip): &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut gpui::App,
    ) {
        let total_items = self.points.len();
        let pitch = self.pitch;
        let strip = *strip;
        let new_hovered = if self.leaving || cx.has_active_drag() {
            None
        } else {
            timeline_slot_at(
                hitbox,
                strip,
                pitch,
                total_items,
                window.mouse_position(),
                window,
            )
        };
        let now = Instant::now();
        let (needs_frame, pressed_active) = {
            let mut st = state.borrow_mut();
            st.ensure_ticks(total_items, self.active);
            let is_hovered = new_hovered.is_some();
            let mut changed = st.rail_fade.set(is_hovered, now, self.reduced);
            if new_hovered != st.hovered_ix {
                for ix in [st.hovered_ix, new_hovered].into_iter().flatten() {
                    if ix < total_items {
                        changed |=
                            st.tick_fades[ix].set(new_hovered == Some(ix), now, self.reduced);
                        if !st.changing.contains(&ix) {
                            st.changing.push(ix);
                        }
                    }
                }
                // Moving between dashes swaps the card at once; only
                // entering and leaving the rail fades it.
                if let Some(new_i) = new_hovered {
                    st.shown_ix = Some(new_i);
                    changed = true;
                }
                st.hovered_ix = new_hovered;
            }
            if new_hovered.is_none() {
                st.pressed_ix = None;
            }
            (changed, st.pressed_ix.is_some())
        };
        if needs_frame {
            window.request_animation_frame();
        }
        el.paint(window, cx);

        if self.leaving {
            return;
        }
        let view = window.current_view();
        let hb = hitbox.clone();
        window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
            if phase == gpui::DispatchPhase::Bubble {
                let now_hovered =
                    timeline_slot_at(&hb, strip, pitch, total_items, e.position, window);
                if now_hovered != new_hovered {
                    cx.notify(view);
                }
            }
        });
        let hb = hitbox.clone();
        let st = state.clone();
        window.on_mouse_event(move |e: &MouseDownEvent, phase, window, cx| {
            if phase == gpui::DispatchPhase::Bubble
                && e.button == MouseButton::Left
                && let Some(ix) =
                    timeline_slot_at(&hb, strip, pitch, total_items, e.position, window)
            {
                st.borrow_mut().pressed_ix = Some(ix);
                cx.notify(view);
            }
        });
        if pressed_active {
            let st = state.clone();
            window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                if phase == gpui::DispatchPhase::Capture {
                    st.borrow_mut().pressed_ix = None;
                    cx.notify(view);
                }
            });
        }
    }
}

impl TimelineRail {
    /// The hover card: the turn's first line, nothing else. Same surface as
    /// the link tooltip. It fades in over BASE while sliding out
    /// [`PREVIEW_SLIDE`] px from the rail, and fades out over 100 ms.
    fn render_preview_card(&self, ix: usize, rail_t: f32, t: Tokens) -> AnyElement {
        let right_offset = RAIL_WIDTH + PREVIEW_GAP - PREVIEW_SLIDE * (1.0 - rail_t);
        let top_offset = self.slot_center_y(ix) - PREVIEW_H / 2.0;
        let text = self.points[ix]
            .preview
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("")
            .to_string();

        div()
            .absolute()
            .top(px(top_offset))
            .right(zpx(right_offset))
            .max_w(zpx(PREVIEW_MAX_WIDTH))
            .h(zpx(PREVIEW_H))
            .px(zpx(12.0))
            .flex()
            .items_center()
            .floating_surface(t)
            .opacity(rail_t)
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .t_small()
                    .text_color(c(t.text))
                    .child(text),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turns(rows: &[usize]) -> Vec<TimelinePoint> {
        rows.iter()
            .map(|&row_ix| TimelinePoint {
                row_ix,
                preview: String::new(),
            })
            .collect()
    }

    #[test]
    fn history_slots_match_hover_and_exclude_the_latest_dash() {
        for pitch in [4., 7., 11.] {
            assert_eq!(slot_at_y(px(-0.1), pitch, 500), None);
            for ix in 0..500 {
                assert_eq!(slot_at_y(px(ix as f32 * pitch), pitch, 500), Some(ix));
                assert_eq!(
                    slot_at_y(px((ix as f32 + 0.99) * pitch), pitch, 500),
                    Some(ix)
                );
            }
            assert_eq!(slot_at_y(px(500. * pitch), pitch, 500), None);
        }
    }

    #[test]
    fn scroll_zero_selects_the_first_turn_even_when_it_is_short() {
        // Turn 2 already starts "on screen" at a mid-viewport reading line,
        // which is the case at scroll 0 with a short first turn.
        let pts = turns(&[0, 2, 10]);
        assert_eq!(active_turn(&pts, 2, true, false), Some(0));
        assert_eq!(active_turn(&[], 0, true, false), None);
    }

    #[test]
    fn bottom_selects_the_last_turn_even_when_it_is_short() {
        let pts = turns(&[0, 5, 12]);
        assert_eq!(active_turn(&pts, 8, false, true), Some(2));
        // The chat fits: both ends are true, and the last turn wins.
        assert_eq!(active_turn(&pts, 0, true, true), Some(2));
    }

    #[test]
    fn active_turn_is_the_section_under_the_reading_line() {
        let pts = turns(&[0, 5, 12]);
        // The reading line is inside turn 2 (rows 5..12).
        assert_eq!(active_turn(&pts, 5, false, false), Some(1));
        assert_eq!(active_turn(&pts, 8, false, false), Some(1));
        assert_eq!(active_turn(&pts, 11, false, false), Some(1));
        // Reached the last turn's start, but not yet the bottom.
        assert_eq!(active_turn(&pts, 12, false, false), Some(2));
        // Rows before the first message still belong to the first turn.
        let late = turns(&[2, 6]);
        assert_eq!(active_turn(&late, 0, false, false), Some(0));
    }

    #[test]
    fn a_single_tall_turn_stays_active() {
        let pts = turns(&[0]);
        assert_eq!(active_turn(&pts, 0, true, false), Some(0));
        assert_eq!(active_turn(&pts, 40, false, false), Some(0));
        assert_eq!(active_turn(&pts, 40, false, true), Some(0));
    }

    #[test]
    fn reading_line_starts_at_the_top_and_rests_near_a_third() {
        let span = 0.25;
        assert_eq!(reading_line_frac(0.0, span), 0.0);
        assert_eq!(reading_line_frac(1.0, span), 1.0);
        let mid = reading_line_frac(0.5, span);
        assert!((mid - READING_MID).abs() < 0.001);
        // Through the first viewport it ramps; it must not jump to mid at once.
        let early = reading_line_frac(span * 0.5, span);
        assert!(early > 0.0 && early < READING_MID);
    }

    #[test]
    fn scrolling_visits_every_turn_in_order() {
        // Short, tall, short, tall, short last — the first and last would
        // be skipped by a fixed 1/3 reading line.
        let starts = [0.0, 80.0, 480.0, 560.0, 1060.0];
        let viewport_h = 600.0;
        let max_scroll = 1160.0 - viewport_h;
        let threshold = 2.0;
        assert_eq!(
            active_from_scroll(&starts, 0.0, max_scroll, viewport_h, threshold),
            Some(0)
        );
        assert_eq!(
            active_from_scroll(&starts, max_scroll, max_scroll, viewport_h, threshold),
            Some(4)
        );

        let mut seen = Vec::new();
        let mut last = None;
        for i in 0..=500 {
            let scroll = max_scroll * (i as f32 / 500.0);
            let active = active_from_scroll(&starts, scroll, max_scroll, viewport_h, threshold);
            assert!(active.is_some(), "no turn at scroll {scroll}");
            if active != last {
                if let (Some(prev), Some(next)) = (last, active) {
                    assert_eq!(
                        next,
                        prev + 1,
                        "jumped from {prev} to {next} at scroll {scroll}"
                    );
                }
                seen.push(active.unwrap());
                last = active;
            }
        }
        assert_eq!(seen, vec![0, 1, 2, 3, 4]);
    }

    #[test]
    fn viewing_dashes_are_longer_and_brighter_and_hover_brightens() {
        for dark in [false, true] {
            let t = keel_theme::resolve_theme(None, dark);
            let (idle_w, _, idle) = dash_style(t, 0.0, 0.0, 0.0, 0.0, false);
            let (lit_w, _, lit) = dash_style(t, 1.0, 0.0, 0.0, 0.0, false);
            let (hover_w, _, hover) = dash_style(t, 0.0, 1.0, 0.0, 0.0, false);
            assert!(lit_w > idle_w && lit.a > idle.a);
            assert!(hover.a > idle.a && hover_w > idle_w);
            // Halfway through a fade it sits between the two ends.
            let (mid_w, _, mid) = dash_style(t, 0.5, 0.0, 0.0, 0.0, false);
            assert!(mid_w > idle_w && mid_w < lit_w && mid.a > idle.a && mid.a < lit.a);
        }
    }

    #[test]
    fn running_breath_settles_to_the_resting_dash() {
        let breath = gpui::pulsating_between(0.45, 1.0);
        let samples: Vec<f32> = (0..16).map(|i| breath(i as f32 / 16.0)).collect();
        assert!(samples.iter().all(|&v| (0.45..=1.0).contains(&v)));
        assert!(samples.iter().any(|&v| v <= 0.46));
        assert!(samples.iter().any(|&v| v >= 0.99));
        // Ends of the mix: full pulse, or the resting dash.
        assert_eq!(running_dash_opacity(0.7, 1.0, 0.34), 0.7);
        assert_eq!(running_dash_opacity(0.7, 0.0, 0.34), 0.34);
        let mid = running_dash_opacity(1.0, 0.5, 0.4);
        assert!((mid - 0.7).abs() < 0.001);
    }

    #[test]
    fn pitch_clamps_smoothly_for_short_and_long_chats() {
        assert_eq!(compute_pitch(400.0, 5), TICK_MAX_PITCH);
        let dense = compute_pitch(180.0, 20);
        assert!(dense >= TICK_MIN_PITCH && dense < TICK_MAX_PITCH);
    }
}
