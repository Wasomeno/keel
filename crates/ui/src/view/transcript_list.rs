//! Isolated GPUI view hosting the transcript `gpui::list`.
//!
//! Keeping the `list` inside its own small `Entity` (separate from `KeelWindow`
//! and `ChatTimelineView`) ensures:
//! - Wheel events only notify this view via `ListState::scroll`, allowing
//!   `KeelWindow` to splice cleanly instead of re-rendering sidebar/header/composer.
//! - Timeline and chrome animations on `KeelWindow` / `ChatTimelineView` never
//!   trigger `owner_animating` (`Decision::Bypass`) on `gpui-fast`'s scroll layer.
//! - Row hover uses `.on_hover` so `gpui-fast`'s `hover_freeze` holds hovers
//!   still during active scroll without per-frame `request_animation_frame` or
//!   `window.refresh()` invalidations.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, Context, ElementId, Entity, EntityId, InteractiveElement, IntoElement, ListState,
    ParentElement, Pixels, Render, ScrollEvent, StatefulInteractiveElement, Styled, Task,
    WeakEntity, Window, div, list, prelude::*, px,
};
use keel_theme::Tokens;

use super::main_pane::{InlineLoader, TAIL_ROOM, dm_find_clearance};
use crate::style::{HEADER_HEIGHT, c, zpx};
use crate::transcript::{OnRowAction, RowContext, TranscriptRowItem, TranscriptState, render_row};

/// Keep the hover fade local to the message's control instead of redrawing the list.
struct MessageActionsView {
    row_id: String,
    shown: bool,
    tokens: Tokens,
    on_action: OnRowAction,
    reduced: bool,
    fade: crate::hover_fade::Fade,
    fade_task: Option<Task<()>>,
}

impl MessageActionsView {
    fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        if self.shown != shown {
            self.shown = shown;
            cx.notify();
        }
    }

    /// Drive the hover fade with a short timer instead of
    /// `window.request_animation_frame()`, which trips `gpui-fast`'s
    /// `any_held_view` eligibility check inside `list`.
    fn schedule_fade(&mut self, cx: &mut Context<Self>) {
        if self.fade_task.is_some() {
            return;
        }
        self.fade_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(16))
                .await;
            let _ = this.update(cx, |view, cx| {
                view.fade_task = None;
                cx.notify();
            });
        }));
    }
}

impl Render for MessageActionsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        let reduced = self.reduced || cx.reduce_motion();
        self.fade.set(self.shown, now, reduced);
        let opacity = if reduced {
            if self.shown { 1. } else { 0. }
        } else {
            let (opacity, moving) = self.fade.value(now);
            if moving {
                self.schedule_fade(cx);
            }
            opacity
        };
        div().w_full().px_4().child(
            crate::transcript::message_actions_button(
                self.row_id.clone(),
                self.tokens,
                self.on_action.clone(),
            )
            .opacity(opacity),
        )
    }
}

/// Tracks the message under the pointer so its action stays visible across all its rows.
#[derive(Default)]
pub(super) struct RowHover {
    row: Cell<Option<usize>>,
    msg_id: RefCell<Option<String>>,
    action_views: RefCell<HashMap<String, WeakEntity<MessageActionsView>>>,
}

impl RowHover {
    pub(super) fn clear(&self) {
        self.row.set(None);
        *self.msg_id.borrow_mut() = None;
        self.action_views.borrow_mut().clear();
    }

    pub(super) fn is_msg_hovered(&self, message_id: &str) -> bool {
        self.msg_id.borrow().as_deref() == Some(message_id)
    }

    fn register_actions(&self, msg_id: &str, view: &Entity<MessageActionsView>) {
        let mut views = self.action_views.borrow_mut();
        views.insert(msg_id.to_string(), view.downgrade());
    }

    fn prune_action_views(&self, items: &[TranscriptRowItem]) {
        if items.is_empty() {
            self.action_views.borrow_mut().clear();
            return;
        }
        let mut views = self.action_views.borrow_mut();
        if views.len() > items.len().saturating_add(16) {
            views.retain(|_, v| v.upgrade().is_some());
        }
    }

    fn notify_message(&self, msg_id: Option<&str>, shown: bool, cx: &mut gpui::App) {
        let Some(msg_id) = msg_id else { return };
        let weak = self.action_views.borrow().get(msg_id).cloned();
        if let Some(weak) = weak {
            let _ = weak.update(cx, |view, cx| view.set_shown(shown, cx));
        }
    }

    /// Updates hovered row/message on enter; returns `true` when the hovered message changed.
    fn enter(&self, ix: usize, msg_id: Option<&str>) -> bool {
        self.row.set(Some(ix));
        let mut current = self.msg_id.borrow_mut();
        if current.as_deref() == msg_id {
            return false;
        }
        *current = msg_id.map(str::to_string);
        true
    }

    /// Clears hover when leaving `ix` if `ix` is still the active hovered row;
    /// returns `true` when the hovered message changed.
    fn leave(&self, ix: usize) -> bool {
        if self.row.get() != Some(ix) {
            return false;
        }
        self.row.set(None);
        self.msg_id.borrow_mut().take().is_some()
    }

    fn enter_and_notify(&self, ix: usize, msg_id: Option<&str>, cx: &mut gpui::App) {
        let prev = self.msg_id.borrow().clone();
        if !self.enter(ix, msg_id) {
            return;
        }
        if prev.as_deref() != msg_id {
            self.notify_message(prev.as_deref(), false, cx);
            self.notify_message(msg_id, true, cx);
        }
    }

    fn leave_and_notify(&self, ix: usize, cx: &mut gpui::App) {
        let prev = self.msg_id.borrow().clone();
        if !self.leave(ix) {
            return;
        }
        self.notify_message(prev.as_deref(), false, cx);
    }
}

pub(super) struct TranscriptListProps {
    pub(super) list_state: ListState,
    pub(super) items: Rc<Vec<TranscriptRowItem>>,
    pub(super) motion: Rc<crate::transcript::RowMotion>,
    pub(super) previous: Rc<RefCell<HashMap<usize, Option<usize>>>>,
    pub(super) rc: Rc<RowContext>,
    pub(super) column: Pixels,
    pub(super) dock_h: f32,
    pub(super) loader_row: Option<usize>,
    pub(super) loader: Option<InlineLoader>,
    pub(super) handoff_row: Option<usize>,
    pub(super) ordinary_exit: Option<crate::trace_view::ActivityExit>,
    pub(super) dm_find_open: bool,
    pub(super) dm_find_row: Option<String>,
}

pub(super) struct TranscriptListView {
    pub(super) props: Option<TranscriptListProps>,
    hovered_row: Rc<RowHover>,
    action_views: Rc<RefCell<HashMap<String, Entity<MessageActionsView>>>>,
    timeline_id: EntityId,
    timeline_scroll_until: Rc<Cell<Option<Instant>>>,
    stick_flag: Rc<Cell<bool>>,
    glide_active: Rc<Cell<bool>>,
    on_wheel_sync: Rc<dyn Fn(Pixels, &mut gpui::App)>,
    anim_task: Option<Task<()>>,
    anim_gen: u64,
    animating: bool,
}

/// Hidden traces return before using their predecessor. Only cache gaps,
/// scoped to these props so a bot/theme change cannot reuse stale visibility.
fn previous_visible<'a, T>(
    items: &'a [T],
    ix: usize,
    gaps: &RefCell<HashMap<usize, Option<usize>>>,
    hidden: impl Fn(&T) -> bool,
) -> Option<&'a T> {
    let prev = ix.checked_sub(1)?;
    if !hidden(&items[prev]) {
        return Some(&items[prev]);
    }
    if hidden(&items[ix]) {
        return None;
    }
    let index = *gaps
        .borrow_mut()
        .entry(ix)
        .or_insert_with(|| items[..prev].iter().rposition(|item| !hidden(item)));
    index.map(|i| &items[i])
}

impl TranscriptListView {
    fn is_animating(props: &TranscriptListProps, now: Instant, now_ms: i64) -> bool {
        let rc = &props.rc;
        let fold_window = if rc.reduced {
            Duration::from_millis(160)
        } else {
            Duration::from_millis(360)
        };
        if rc
            .toggles
            .values()
            .any(|stamp| now.saturating_duration_since(stamp.at) < fold_window)
        {
            return true;
        }
        if rc.copied_at.is_some_and(|at| {
            !rc.reduced && now.saturating_duration_since(at) < Duration::from_millis(1600)
        }) {
            return true;
        }
        if rc.step_from.as_ref().is_some_and(|s| s.running(now))
            || rc.tool_from.values().any(|s| s.running(now))
        {
            return true;
        }
        !rc.reduced && props.motion.active(&props.items, now, now_ms)
    }

    /// Whether `item` needs redraw ticks right now, and whether it is a fast
    /// finite transition (16 ms) rather than an ambient live indicator (33 ms).
    fn row_moving(item: &TranscriptRowItem, rc: &RowContext, now: Instant, now_ms: i64) -> (bool, bool) {
        if !rc.reduced {
            if item.look(now, false).is_some()
                || item.activity_paint.as_ref().is_some_and(|p| p.fraction(now, false).is_some())
            {
                return (true, true);
            }
        }
        if rc.copied.as_deref() == Some(item.row_id())
            && rc.copied_at.is_some_and(|at| now.saturating_duration_since(at) < Duration::from_millis(1600))
        {
            return (true, true);
        }
        if !rc.toggles.is_empty() {
            let fold_window = if rc.reduced {
                Duration::from_millis(160)
            } else {
                Duration::from_millis(360)
            };
            if rc.toggles.iter().any(|(id, stamp)| {
                id.starts_with(item.row_id())
                    && now.saturating_duration_since(stamp.at) < fold_window
            }) {
                return (true, true);
            }
        }
        if (matches!(item.block, crate::markdown::TranscriptBlock::TurnSummary { .. })
            && rc.step_from.as_ref().is_some_and(|s| s.running(now)))
            || matches!(&item.block, crate::markdown::TranscriptBlock::ToolGroup { tools, .. }
                if !rc.tool_from.is_empty()
                    && tools.iter().any(|t| rc.tool_from.get(&t.tool_id).is_some_and(|s| s.running(now))))
        {
            return (true, true);
        }
        if !rc.reduced && crate::trace_view::row_animating_at(item, now_ms) {
            return (true, false);
        }
        (false, false)
    }

    /// Inspect only visible rows outside `render()` so we never call
    /// `note_offset_read` during view rendering or keep an offscreen trace
    /// waking the list.
    fn visible_motion_interval(props: &TranscriptListProps, now: Instant, now_ms: i64) -> Option<Duration> {
        let items = &props.items;
        let list = &props.list_state;
        let top = list.logical_scroll_top().item_ix;
        if top >= items.len() {
            return None;
        }
        let mut moving = false;
        let mut fast = false;
        for (ix, item) in items.iter().enumerate().skip(top) {
            if list.item_is_below_viewport(ix) == Some(true) {
                break;
            }
            let (m, f) = Self::row_moving(item, &props.rc, now, now_ms);
            if m {
                moving = true;
                if f {
                    fast = true;
                    break;
                }
            }
        }
        moving.then(|| {
            if fast {
                Duration::from_millis(16)
            } else {
                Duration::from_millis(33)
            }
        })
    }

    /// Schedule visibility-gated ticks via a timer instead of calling
    /// `window.request_animation_frame()` inside `list` or `render()`: both
    /// invalidate `gpui-fast`'s scroll layer and trigger exponential retry
    /// backoff, while a timer notification takes the `owner_rerendered_only`
    /// composite path.
    fn ensure_anim_task(&mut self, cx: &mut Context<Self>) {
        if self.anim_task.is_some() || !self.animating {
            return;
        }
        self.anim_gen = self.anim_gen.wrapping_add(1);
        let epoch = self.anim_gen;
        let task = cx.spawn(async move |this, cx| {
            loop {
                let interval = this.update(cx, |view, cx| {
                    if view.anim_gen != epoch {
                        return None;
                    }
                    let Some(props) = view.props.as_ref() else {
                        view.animating = false;
                        return None;
                    };
                    let now = Instant::now();
                    let now_ms = crate::trace_view::now_ms();
                    if !Self::is_animating(props, now, now_ms) {
                        view.animating = false;
                        return None;
                    }
                    let next = Self::visible_motion_interval(props, now, now_ms);
                    if next.is_some() {
                        cx.notify();
                    }
                    next
                });
                let Ok(Some(wait)) = interval else {
                    break;
                };
                cx.background_executor().timer(wait).await;
            }
            let _ = this.update(cx, |view, _| {
                if view.anim_gen == epoch {
                    view.anim_task = None;
                }
            });
        });
        self.anim_task = Some(task);
    }

    /// Build the frame's `RowContext` using current timestamps even after
    /// animations finish so folds and row entrances stay settled instead of
    /// rewinding to `props.rc.now`.
    fn frame_rc(props: &TranscriptListProps, now: Instant, now_ms: i64) -> Rc<RowContext> {
        Rc::new(RowContext {
            now,
            now_ms,
            ..(*props.rc).clone()
        })
    }

    pub(super) fn new(
        hovered_row: Rc<RowHover>,
        timeline_id: EntityId,
        timeline_scroll_until: Rc<Cell<Option<Instant>>>,
        stick_flag: Rc<Cell<bool>>,
        glide_active: Rc<Cell<bool>>,
        on_wheel_sync: Rc<dyn Fn(Pixels, &mut gpui::App)>,
    ) -> Self {
        Self {
            props: None,
            hovered_row,
            action_views: Rc::new(RefCell::new(HashMap::new())),
            timeline_id,
            timeline_scroll_until,
            stick_flag,
            glide_active,
            on_wheel_sync,
            anim_task: None,
            anim_gen: 0,
            animating: false,
        }
    }
}

fn bot_reply_slot_height(natural: Pixels, look: crate::motion::RowLook) -> Pixels {
    let loader = zpx(crate::teammate_avatar::BOT_LOADER_H);
    // Let tall replies reveal downward as they fade in. Short replies take
    // over the old space while it closes, instead of shifting the thread twice.
    let weight = if natural >= loader {
        look.opacity
    } else {
        look.height
    };
    natural + (loader - natural) * weight
}

#[test]
fn bot_handoff_slot_moves_from_loader_to_natural_reply_height() {
    use crate::motion::RowLook;
    let loader = zpx(crate::teammate_avatar::BOT_LOADER_H);
    for natural in [loader / 2., loader * 2.] {
        let look = |opacity, height| RowLook {
            opacity,
            height,
            dy: 0.,
        };
        assert_eq!(bot_reply_slot_height(natural, look(1., 1.)), loader);
        let mid = bot_reply_slot_height(natural, look(0.5, 1.));
        assert!(mid >= natural.min(loader) && mid <= natural.max(loader));
        assert_eq!(bot_reply_slot_height(natural, look(0., 0.)), natural);
    }
}

impl Render for TranscriptListView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(props) = self.props.as_ref() else {
            return div().id("transcript-list-host").size_full();
        };

        #[cfg(debug_assertions)]
        super::dev::LIST_RENDERS.set(super::dev::LIST_RENDERS.get() + 1);
        let items = props.items.clone();
        let previous = props.previous.clone();
        let now = Instant::now();
        let now_ms = crate::trace_view::now_ms();
        let animating = Self::is_animating(props, now, now_ms);
        #[cfg(debug_assertions)]
        super::dev::LIST_ANIMATING.set(animating);
        self.animating = animating;
        if animating && self.anim_task.is_none() {
            self.ensure_anim_task(cx);
        }
        let props = self.props.as_ref().unwrap();
        let rc = Self::frame_rc(props, now, now_ms);
        let column = props.column;
        let dock_h = props.dock_h;
        let loader_row = props.loader_row;
        let loader = props.loader.clone();
        let handoff_row = props.handoff_row;
        let ordinary_exit = props.ordinary_exit.clone();
        let dm_find_row = props.dm_find_row.clone();
        let dm_find_pad = if props.dm_find_open {
            dm_find_clearance()
        } else {
            px(0.)
        };
        let hover_cell = self.hovered_row.clone();
        if items.is_empty() {
            self.action_views.borrow_mut().clear();
        } else if self.action_views.borrow().len() > items.len().saturating_add(16) {
            self.action_views
                .borrow_mut()
                .retain(|id, _| items.iter().any(|r| r.message_id == *id));
        }
        hover_cell.prune_action_views(&items);
        let action_views = self.action_views.clone();

        div()
            .id("transcript-list-host")
            .size_full()
            .on_scroll(cx.listener(|this, event: &ScrollEvent, window, cx| {
                let dy = event.delta.pixel_delta(window.line_height()).y;
                let Some(props) = this.props.as_ref() else {
                    return;
                };
                if props.rc.bot_theme.is_none() && dy.abs() > px(0.5) {
                    this.timeline_scroll_until
                        .set(Some(Instant::now() + Duration::from_millis(420)));
                    gpui::App::notify(&mut **cx, this.timeline_id);
                }
                let max = props.list_state.max_offset_for_scrollbar().y;
                let was_sticky = this.stick_flag.get();
                let next_sticky = if max <= zpx(0.) {
                    true
                } else if dy > zpx(0.0) {
                    false
                } else if dy < zpx(0.0) {
                    let current = -props.list_state.scroll_px_offset_for_scrollbar().y;
                    if (max - current).max(zpx(0.)) <= TranscriptState::RE_ENGAGE_THRESHOLD {
                        true
                    } else {
                        was_sticky
                    }
                } else {
                    was_sticky
                };
                if next_sticky != was_sticky || (dy != px(0.) && this.glide_active.get()) {
                    (this.on_wheel_sync)(dy, cx);
                }
                if this.animating && this.anim_task.is_none() {
                    this.ensure_anim_task(cx);
                }
            }))
            .child(
                list(props.list_state.clone(), move |ix, _window, cx| {
                    #[cfg(debug_assertions)]
                    super::dev::ROW_BUILDS.set(super::dev::ROW_BUILDS.get() + 1);
                    let (row, row_id_key, row_msg_id) = match items.get(ix) {
                        Some(item) => {
                            let loader =
                                loader.as_ref().filter(|_| loader_row == Some(ix)).cloned();
                            let has_actions = crate::transcript::is_main_agent_reply(item, &rc)
                                && crate::transcript::has_message_actions(&items, ix);
                            let actions_el: Option<AnyElement> = if has_actions {
                                let shown = hover_cell.is_msg_hovered(&item.message_id);
                                let row_id = item.row_id();
                                let existing = action_views.borrow().get(&item.message_id).cloned();
                                let entity = if let Some(entity) = existing {
                                    let view = entity.read(cx);
                                    if view.row_id != row_id
                                        || view.shown != shown
                                        || view.tokens != rc.tokens
                                        || view.reduced != rc.reduced
                                    {
                                        entity.update(cx, |view, cx| {
                                            view.row_id = row_id.to_string();
                                            view.shown = shown;
                                            view.tokens = rc.tokens;
                                            view.on_action = rc.on_action.clone();
                                            view.reduced = rc.reduced;
                                            cx.notify();
                                        });
                                    }
                                    entity
                                } else {
                                    let entity = cx.new(|_| MessageActionsView {
                                        row_id: row_id.to_string(),
                                        shown,
                                        tokens: rc.tokens,
                                        on_action: rc.on_action.clone(),
                                        reduced: rc.reduced,
                                        fade: crate::hover_fade::Fade::new_with(
                                            false,
                                            crate::transcript::MESSAGE_ACTIONS_IN,
                                            crate::transcript::MESSAGE_ACTIONS_OUT,
                                            true,
                                        ),
                                        fade_task: None,
                                    });
                                    hover_cell.register_actions(&item.message_id, &entity);
                                    action_views
                                        .borrow_mut()
                                        .insert(item.message_id.clone(), entity.clone());
                                    entity
                                };
                                Some(entity.into_any_element())
                            } else {
                                None
                            };
                            let prev = previous_visible(&items, ix, &previous, |row| {
                                crate::transcript::is_hidden_bot_trace_row(row, &rc)
                            });
                            let rendered = crate::hover_fade::in_list_scope(|| {
                                if handoff_row == Some(ix) {
                                    // Share the reply's layout slot. The outgoing layer
                                    // does not stack with the reply, and the normal row
                                    // entrance must not add a second fade or collapse.
                                    let mut item = item.clone();
                                    item.enter = None;
                                    let row = render_row(ix, &item, prev, &rc);
                                    if let Some((loader, look)) =
                                        loader.and_then(|l| l.look.map(|look| (l, look)))
                                    {
                                        let reply_opacity = 1. - look.opacity;
                                        let heights = rc.row_heights.clone();
                                        let id = item.row_id().to_string();
                                        let natural = heights.borrow().get(&id).copied().map(px);
                                        let measure = gpui::canvas(
                                            move |bounds, _, _| {
                                                heights
                                                    .borrow_mut()
                                                    .insert(id, f32::from(bounds.size.height));
                                            },
                                            |_, _, _, _| {},
                                        )
                                        .absolute()
                                        .size_full();
                                        div()
                                            .relative()
                                            .w_full()
                                            .h(natural.map_or_else(
                                                || zpx(crate::teammate_avatar::BOT_LOADER_H),
                                                |h| bot_reply_slot_height(h, look),
                                            ))
                                            .overflow_hidden()
                                            .child(
                                                div()
                                                    .relative()
                                                    .top(zpx(3. * look.opacity))
                                                    .opacity(reply_opacity)
                                                    .child(row)
                                                    .child(measure),
                                            )
                                            .when(look.opacity > 0., |el| {
                                                el.child(
                                                    div()
                                                        .absolute()
                                                        .top_0()
                                                        .left_0()
                                                        .right_0()
                                                        .child(loader.render(rc.clock_epoch)),
                                                )
                                            })
                                            .into_any()
                                    } else {
                                        div()
                                            .w_full()
                                            .relative()
                                            .child(row)
                                            .children(actions_el)
                                            .into_any()
                                    }
                                } else if loader.is_none() && actions_el.is_none() {
                                    render_row(ix, item, prev, &rc)
                                } else {
                                    div()
                                        .w_full()
                                        .flex()
                                        .flex_col()
                                        .child(render_row(ix, item, prev, &rc))
                                        .children(actions_el)
                                        .children(
                                            loader.map(|loader| loader.render(rc.clock_epoch)),
                                        )
                                        .into_any()
                                }
                            });
                            (
                                rendered,
                                Some(item.row_id().to_string()),
                                Some(item.message_id.clone()),
                            )
                        }
                        None => (div().into_any(), None, None),
                    };

                    let hover = hover_cell.clone();
                    let head_pad = (ix == 0).then(|| {
                        let header = if rc.bot_theme.is_some() {
                            super::bots::dm_transcript_header_clearance()
                        } else {
                            HEADER_HEIGHT
                        };
                        header + dm_find_pad + zpx(if rc.dm_gutter.is_some() { 12. } else { 24. })
                    });
                    let tail_pad = (ix + 1 == items.len()).then(|| {
                        // In the DM, the measured dock already includes the
                        // transparent 16pt before the composer. Preserve that
                        // reservation without adding main chat's scroll room.
                        let extra = if rc.dm_gutter.is_some() { 0. } else { TAIL_ROOM };
                        zpx(extra) + px(dock_h)
                    });
                    let found = dm_find_row
                        .as_deref()
                        .is_some_and(|selected| row_id_key.as_deref() == Some(selected));
                    let content = div()
                        .relative()
                        .w_full()
                        .max_w(column)
                        .when(found, |d| {
                            // Decoration behind the row: no reflow, hit target, or
                            // selection layer to interfere with text and card controls.
                            let ink = c(rc.tokens.accent);
                            d.child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .mx(zpx(4.))
                                    .rounded(zpx(10.))
                                    .border_1()
                                    .border_color(ink.opacity(0.48))
                                    .bg(ink.opacity(0.07)),
                            )
                        })
                        .child(row)
                        .children((ix + 1 == items.len()).then_some(ordinary_exit.as_ref()).flatten()
                            .and_then(|exit| exit.render(rc.tokens, rc.now, rc.clock_epoch, rc.reduced, 14.)));
                    match row_id_key {
                        Some(id) => div()
                            .id(ElementId::Name(format!("trow-{id}").into()))
                            .relative()
                            .w_full()
                            .flex()
                            .justify_center()
                            .when_some(head_pad, |d, pad| d.pt(pad))
                            .when_some(tail_pad, |d, pad| d.pb(pad))
                            .child(content.id("transcript-row-content").on_hover(
                                move |hovered: &bool, _window, cx| {
                                    if *hovered {
                                        hover.enter_and_notify(ix, row_msg_id.as_deref(), cx);
                                    } else {
                                        hover.leave_and_notify(ix, cx);
                                    }
                                },
                            ))
                            .into_any(),
                        None => div()
                            .relative()
                            .w_full()
                            .flex()
                            .justify_center()
                            .when_some(head_pad, |d, pad| d.pt(pad))
                            .when_some(tail_pad, |d, pad| d.pb(pad))
                            .child(content)
                            .into_any(),
                    }
                })
                .w_full()
                .h_full(),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::RowHover;

    #[test]
    fn hidden_runs_only_scan_once_for_the_visible_reply() {
        let mut items = vec![true; 1002];
        items[0] = false;
        items[1001] = false;
        let gaps = Default::default();
        let calls = std::cell::Cell::new(0);
        let hidden = |v: &bool| {
            calls.set(calls.get() + 1);
            *v
        };
        for ix in 0..items.len() {
            let prev = super::previous_visible(&items, ix, &gaps, hidden);
            if !items[ix] {
                assert_eq!(prev, ix.checked_sub(1).map(|_| &items[0]));
            }
        }
        assert!(calls.get() < 4 * items.len());
        calls.set(0);
        assert_eq!(
            super::previous_visible(&items, 1001, &gaps, hidden),
            Some(&false)
        );
        assert_eq!(calls.get(), 2);
    }

    #[test]
    fn row_hover_tracks_message_across_rows() {
        let hover = RowHover::default();
        assert!(hover.enter(0, Some("m1")));
        assert!(hover.is_msg_hovered("m1"));
        // Moving to another row of the same message keeps message hover without churn.
        assert!(!hover.enter(1, Some("m1")));
        assert!(hover.is_msg_hovered("m1"));
        // Leaving row 0 after already entering row 1 does not clear row 1's hover.
        assert!(!hover.leave(0));
        assert!(hover.is_msg_hovered("m1"));
        // Entering a different message changes the hovered message.
        assert!(hover.enter(2, Some("m2")));
        assert!(!hover.is_msg_hovered("m1"));
        assert!(hover.is_msg_hovered("m2"));
        // Leaving active row clears hover.
        assert!(hover.leave(2));
        assert!(!hover.is_msg_hovered("m2"));
    }

    #[test]
    fn fold_stays_settled_after_animation_window_ends() {
        use std::cell::RefCell;
        use std::collections::{HashMap, HashSet};

        let t0 = std::time::Instant::now();
        let mut toggles = HashMap::new();
        toggles.insert(
            "m1#reasoning0".to_string(),
            crate::trace_view::ToggleStamp::new(1, t0, true, None),
        );

        let rc = std::rc::Rc::new(crate::transcript::RowContext {
            tokens: keel_theme::Tokens::dark(),
            syntax: keel_theme::SyntaxPaintMap::dark(),
            reduced: false,
            diagram_menu: None,
            diagram_menu_exit: None,
            diagram_menu_ix: 0,
            diagram_menu_keyboard: false,
            toggles: std::rc::Rc::new(toggles),
            copied: None,
            copied_at: None,
            on_action: std::rc::Rc::new(|_, _| {}),
            order: 0,
            choice_turn: None,
            merges: std::rc::Rc::new(HashMap::new()),
            mr_fetches: std::rc::Rc::new(HashMap::new()),
            armed_runs: std::rc::Rc::new(HashSet::new()),
            run_at: None,
            step_from: None,
            tool_from: std::rc::Rc::new(HashMap::new()),
            muted: false,
            now: t0,
            now_ms: 1_000,
            clock_epoch: t0,
            viewport_h: 800.,
            open_lines: std::rc::Rc::new(HashMap::new()),
            row_heights: std::rc::Rc::new(RefCell::new(HashMap::new())),
            prose_max_w: 720.,
            column_w: 720.,
            bubble_max_w: None,
            probe: None,
            plan_running: false,
            plan_cards: std::rc::Rc::new(HashMap::new()),
            subagent_info: std::rc::Rc::new(HashMap::new()),
            bubble_menu: false,
            bot_theme: None,
            dm_gutter: None,
            bot_messages: std::rc::Rc::new(std::collections::HashMap::new()),
            mention_bots: std::rc::Rc::new(Vec::new()),
            bot_avatars: std::rc::Rc::new(HashMap::new()),
            plain_thinking: false,
        });

        let mut props = super::TranscriptListProps {
            list_state: gpui::ListState::new(0, gpui::ListAlignment::Bottom, gpui::px(400.)),
            items: std::rc::Rc::new(Vec::new()),
            motion: Default::default(),
            previous: Default::default(),
            rc,
            column: gpui::px(720.),
            dock_h: 80.,
            loader_row: None,
            loader: None,
            handoff_row: None,
            ordinary_exit: None,
            dm_find_open: false,
            dm_find_row: None,
        };

        // Mid-animation: is_animating is true and Fold progresses toward open.
        let t_mid = t0 + std::time::Duration::from_millis(120);
        assert!(super::TranscriptListView::is_animating(
            &props, t_mid, 1_120
        ));
        let mid_rc = super::TranscriptListView::frame_rc(&props, t_mid, 1_120);
        let mid_fold = crate::trace_view::Fold::at(
            true,
            mid_rc
                .toggles
                .get("m1#reasoning0")
                .map(|stamp| mid_rc.now.saturating_duration_since(stamp.at).as_secs_f32() * 1000.),
            false,
        );
        assert!(mid_fold.height > 0.1 && mid_fold.height < 1.0);

        // Once the fold window ends, is_animating stops, and frame_rc must keep `now` current
        // rather than rewinding to `props.rc.now` (which would snap the fold shut to t=0).
        let t_end = t0 + std::time::Duration::from_millis(400);
        assert!(!super::TranscriptListView::is_animating(
            &props, t_end, 1_400
        ));
        let end_rc = super::TranscriptListView::frame_rc(&props, t_end, 1_400);
        let end_fold = crate::trace_view::Fold::at(
            true,
            end_rc
                .toggles
                .get("m1#reasoning0")
                .map(|stamp| end_rc.now.saturating_duration_since(stamp.at).as_secs_f32() * 1000.),
            false,
        );
        assert!(end_fold.settled());
        assert!((end_fold.height - 1.0).abs() < 1e-4);

        // A new generated label must wake a previously settled transcript.
        let rc = std::rc::Rc::make_mut(&mut props.rc);
        std::rc::Rc::make_mut(&mut rc.tool_from).insert(
            "tool".into(),
            crate::trace_view::StepSwap::fresh("Reading".into(), t_end, None),
        );
        assert!(super::TranscriptListView::is_animating(
            &props, t_end, 1_400
        ));
        assert!(!super::TranscriptListView::is_animating(
            &props,
            t_end + std::time::Duration::from_secs(1),
            2_400
        ));
    }
}
