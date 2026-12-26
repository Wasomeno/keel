//! Virtualized transcript list.
//!
//! Bottom-aligned virtualized list for chat messages and streaming live turns.
//! Block rows with stable `{message_id}#{block_id}` identifiers; a message's rows
//! are contiguous and upserted by row id, so live rows and the persisted message
//! with the same id merge instead of duplicating.
//! Height memoization by `(row_id, content_len, width, prose measure)`: an estimate
//! is reused only when that key matches. The list remeasures when its own width
//! changes. The prose measure is part of the key because text wraps inside the
//! column, and zoom clears the memo the same way (the list width does not move).
//! Stick-to-bottom with user-scroll interrupt:
//! - Wheel-up breaks stickiness.
//! - Re-engages when within 70 px of the bottom, or immediately on user's own send.
//! - Reduced motion: no spring, jump directly to offset (we only ever jump).
//! - Code block height is `lines * line_height`, independent of syntax highlight.
//! - Paint-only syntax colors.

mod decision_brief;
mod inline_turn_error;
mod rich;
use crate::view::tooltip::TooltipExt;
use crate::hover_fade::HoverFadeExt;
use crate::motion::reveal_on_hover_curved;
use crate::style::zpx;
use std::collections::HashMap;
use std::ops::Range;
#[cfg(test)]
use std::time::Duration;
use std::time::Instant;

use gpui::{
    AnyElement, Context, ElementId, FollowMode, Hsla, IntoElement,
    ListAlignment, ListState, Pixels, Render, SharedString, Styled, TextAlign, TextRun, Window,
    div, prelude::*, px, relative,
};
use keel_proto::bots::Bot;
use keel_theme::{SyntaxPaintMap, Tokens};

use crate::files::{FileKind, FileRef};
use crate::frame_tag::FrameTag;
use crate::icons::Icon;
use crate::markdown::TranscriptBlock;
use crate::markdown::{ColumnAlign, ImageRef, Inline, InlineSpan, ToolEntry};
use crate::style::{KeelStyled, MONO, READING, c};

/// Height memo key: row, content length, container width, and the prose measure.
/// The measure is design pixels (`prose_max_w()`). A narrower reading column wraps
/// to a different height at the same container width, so the old entry misses.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HeightMemoKey {
    pub row_id: String,
    pub content_len: usize,
    pub width: u32,
    pub measure: u32,
}

/// Memoized row heights to avoid re-measuring unchanged rows.
#[derive(Default, Debug)]
pub struct HeightMemo {
    cache: HashMap<HeightMemoKey, Pixels>,
}

impl HeightMemo {
    pub fn new() -> Self {
        Self::default()
    }

    fn key(row_id: &str, content_len: usize, width: Pixels) -> HeightMemoKey {
        HeightMemoKey {
            row_id: row_id.to_string(),
            content_len,
            width: f32::from(width).round() as u32,
            measure: prose_max_w().round() as u32,
        }
    }

    pub fn get(&self, row_id: &str, content_len: usize, width: Pixels) -> Option<Pixels> {
        self.cache
            .get(&Self::key(row_id, content_len, width))
            .copied()
    }

    pub fn insert(&mut self, row_id: &str, content_len: usize, width: Pixels, height: Pixels) {
        self.cache
            .insert(Self::key(row_id, content_len, width), height);
    }

    pub fn clear(&mut self) {
        self.cache.clear();
    }
}

mod stream;

/// A paint-only transition on the owning turn; never serialized.
#[derive(Debug, Clone)]
pub(crate) enum ActivityPaint {
    Disclosure(crate::trace_view::ToggleStamp),
    Entered(std::time::Instant),
    Settling {
        label: String,
        at: std::time::Instant,
    },
    Reply(std::time::Instant),
    Ink(stream::Ink),
    Card(std::time::Instant),
    Code(stream::CodePaint),
    Table(stream::TablePaint),
}

impl ActivityPaint {
    fn at(&self) -> std::time::Instant {
        match self {
            Self::Disclosure(stamp) => stamp.at,
            Self::Ink(ink) => ink.at,
            Self::Card(at) => *at,
            Self::Code(code) => code.card_at,
            Self::Table(table) => table.card_at,
            Self::Entered(at) | Self::Reply(at) | Self::Settling { at, .. } => *at,
        }
    }

    pub(crate) fn fraction(&self, rc_now: std::time::Instant, reduced: bool) -> Option<f32> {
        let elapsed = rc_now.saturating_duration_since(self.at());
        match self {
            Self::Ink(ink) => (!reduced && ink.active(rc_now)).then_some(0.),
            Self::Card(_) => (!reduced && elapsed < stream::CARD_ENTER).then(|| {
                let t = (elapsed.as_secs_f32() / stream::CARD_ENTER.as_secs_f32()).clamp(0., 1.);
                crate::motion::ease_out_strong(t)
            }),
            Self::Code(code) => (!reduced && code.active(rc_now))
                .then(|| code.card_progress(rc_now).unwrap_or(1.)),
            Self::Table(table) => (!reduced && table.active(rc_now))
                .then(|| table.card_progress(rc_now).unwrap_or(1.)),
            Self::Settling { .. } => (!reduced && elapsed < crate::trace_view::STEP_TOTAL)
                .then(|| elapsed.as_secs_f32() / crate::trace_view::STEP_TOTAL.as_secs_f32()),
            _ => crate::motion::activity_progress(elapsed, reduced),
        }
    }
}

/// One row item in the virtualized transcript list.
#[derive(Debug, Clone)]
pub struct TranscriptRowItem(std::rc::Rc<TranscriptRowData>);

// The list holds the previous snapshot during publication. Copying its vector
// must only copy handles, even for large code fences and tool outputs.
#[derive(Debug, Clone)]
pub struct TranscriptRowData {
    pub message_id: String,
    pub role: String,
    pub block: TranscriptBlock,
    table_part: Option<TablePart>,
    pub(crate) tools: std::cell::OnceCell<std::rc::Rc<[crate::trace_view::PreparedTool]>>,
    sections: std::cell::OnceCell<std::rc::Rc<[std::sync::Arc<serde_json::Value>]>>,
    code: std::cell::OnceCell<std::rc::Rc<crate::code_block::PreparedCode>>,
    /// When the row first appeared.
    pub born: std::time::Instant,
    /// When its entrance plays (stagger included). Only rows that arrive
    /// live get one: history, a reopened chat and rows scrolled back into
    /// view are `None` and draw at rest. An update keeps it, so nothing
    /// replays.
    pub enter: Option<std::time::Instant>,
    /// Removed or replaced while live: drawn fading and collapsing for
    /// [`crate::motion::ROW_EXIT`], then reaped. Upserts skip it.
    pub leaving: Option<std::time::Instant>,
    pub(crate) activity_paint: Option<ActivityPaint>,
}

impl std::ops::Deref for TranscriptRowItem {
    type Target = TranscriptRowData;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for TranscriptRowItem {
    fn deref_mut(&mut self) -> &mut Self::Target {
        let data = std::rc::Rc::make_mut(&mut self.0);
        data.code.take();
        data.tools.take();
        data.sections.take();
        data
    }
}

impl TranscriptRowItem {
    fn with_block(&self, block: TranscriptBlock) -> Self {
        Self(std::rc::Rc::new(TranscriptRowData {
            message_id: self.message_id.clone(),
            role: self.role.clone(),
            block,
            table_part: None,
            code: Default::default(),
            tools: Default::default(),
            sections: Default::default(),
            born: self.born,
            enter: self.enter,
            leaving: self.leaving,
            activity_paint: self.activity_paint.clone(),
        }))
    }

    pub(crate) fn new(message_id: &str, role: &str, block: TranscriptBlock) -> Self {
        Self(std::rc::Rc::new(TranscriptRowData {
            message_id: message_id.to_string(),
            role: role.to_string(),
            block,
            table_part: None,
            code: Default::default(),
            tools: Default::default(),
            sections: Default::default(),
            born: std::time::Instant::now(),
            enter: None,
            leaving: None,
            activity_paint: None,
        }))
    }

    /// Its entrance or exit at `now`: `None` at rest. Tool groups with live
    /// running tools enter line by line (`trace_view`); finished tool groups
    /// (such as when expanding "Show works") glide open here.
    pub fn look(&self, now: std::time::Instant, reduced: bool) -> Option<crate::motion::RowLook> {
        if matches!(self.block, TranscriptBlock::ToolOutcomeSummary { .. }) {
            return None;
        }
        if let Some(ActivityPaint::Disclosure(stamp)) = self.activity_paint {
            let fold = stamp.sample(now);
            if stamp.open && (reduced || fold.settled()) {
                return None;
            }
            return Some(crate::motion::RowLook {
                height: if reduced { 0. } else { fold.height },
                opacity: if reduced { 0. } else { fold.opacity },
                dy: 0.,
            });
        }
        if let Some(at) = self.leaving {
            return crate::motion::row_exit(now.saturating_duration_since(at), reduced);
        }
        if let TranscriptBlock::ToolGroup { tools, .. } = &self.block {
            if tools.iter().any(|t| t.state == "running") {
                return None;
            }
        }
        let at = self.enter?;
        crate::motion::row_enter(at, now, reduced)
    }
}

/// Prose that folds into a turn's trace (see `fold_turn_rows`).
fn is_folded_prose(block: &TranscriptBlock) -> bool {
    matches!(
        block,
        TranscriptBlock::Paragraph { .. }
            | TranscriptBlock::Heading { .. }
            | TranscriptBlock::List { .. }
            | TranscriptBlock::Quote { .. }
            | TranscriptBlock::Code { .. }
            | TranscriptBlock::Table { .. }
            | TranscriptBlock::Rule { .. }
            | TranscriptBlock::Interim(_)
    )
}

/// Keep the activity header and newly published answer out of the generic
/// stagger, which starts with an invisible zero-height row.
fn uses_row_entrance(block: &TranscriptBlock, immediate_reply: bool) -> bool {
    !matches!(block, TranscriptBlock::TurnSummary { live: true, .. })
        && !(immediate_reply && crate::view::is_reply_content(block))
}

impl TranscriptRowItem {
    pub fn row_id(&self) -> &str {
        self.block.id()
    }

    pub fn content_len(&self) -> usize {
        self.block.content_len()
    }

    fn reply_opacity(&self, now: std::time::Instant, reduced: bool) -> f32 {
        match &self.activity_paint {
            Some(ActivityPaint::Card(_) | ActivityPaint::Code(_) | ActivityPaint::Table(_)) => {
                // Rules draw left-to-right inside the row body rather than fading uniformly.
                if matches!(self.block, TranscriptBlock::Rule { .. }) {
                    1.
                } else {
                    self.card_progress(now, reduced).unwrap_or(1.)
                }
            }
            Some(motion @ ActivityPaint::Reply(_)) => motion
                .fraction(now, reduced)
                .map_or(1., |p| 0.90 + 0.10 * p),
            _ => 1.,
        }
    }

    fn reply_dy(&self, now: std::time::Instant, reduced: bool) -> f32 {
        if reduced {
            return 0.;
        }
        match &self.activity_paint {
            Some(ActivityPaint::Card(_) | ActivityPaint::Code(_) | ActivityPaint::Table(_)) => {
                // Rich dashboards stagger their own sections internally; rules draw horizontally.
                if matches!(
                    self.block,
                    TranscriptBlock::Rule { .. } | TranscriptBlock::Rich { .. }
                ) {
                    0.
                } else {
                    self.card_progress(now, reduced)
                        .map_or(0., |p| 5. * (1. - p))
                }
            }
            Some(ActivityPaint::Ink(ink)) => {
                let settle = ink.row_settle(now);
                if settle >= 1. {
                    return 0.;
                }
                match self.block {
                    TranscriptBlock::Heading { .. } => 4. * (1. - settle),
                    TranscriptBlock::Paragraph { .. } | TranscriptBlock::Quote { .. } => {
                        2.5 * (1. - settle)
                    }
                    // Lists glide per item so earlier bullets never bounce.
                    _ => 0.,
                }
            }
            _ => 0.,
        }
    }
}

/// For an immutable row snapshot, motion can only settle. Search newest first
/// and skip the settled suffix on subsequent frames. The ticker only needs
/// traces, while the list also draws staggered entrances and departing rows.
#[derive(Default)]
pub(crate) struct RowMotion {
    traces: std::cell::Cell<usize>,
    transitions: std::cell::Cell<usize>,
    last_ms: std::cell::Cell<i64>,
}

impl RowMotion {
    fn reset(&self, len: usize) {
        self.traces.set(len);
        self.transitions.set(len);
    }

    fn any(
        end: &std::cell::Cell<usize>,
        items: &[TranscriptRowItem],
        moving: impl Fn(&TranscriptRowItem) -> bool,
    ) -> bool {
        let last = items[..end.get()].iter().rposition(moving);
        end.set(last.map_or(0, |ix| ix + 1));
        last.is_some()
    }

    pub(crate) fn traces_active(&self, items: &[TranscriptRowItem], now_ms: i64) -> bool {
        // Tool timestamps use wall time, which may move backwards.
        if self.last_ms.replace(now_ms) > now_ms {
            self.traces.set(items.len());
        }
        Self::any(&self.traces, items, |r| {
            crate::trace_view::row_animating_at(r, now_ms)
        })
    }

    // A scroll will render the list again. Do not keep an offscreen trace
    // ticking the list owner in the meantime (it disables GPUI row reuse).
    pub(crate) fn visible(
        &self,
        list: &ListState,
        items: &[TranscriptRowItem],
        now_ms: i64,
    ) -> bool {
        let top = list.logical_scroll_top().item_ix;
        let viewport = list.viewport_bounds();
        if viewport.size.height <= px(0.) || top >= items.len() {
            return true;
        }
        for (ix, item) in items.iter().enumerate().skip(top) {
            // A pending remeasure has no bounds yet. Keep it alive until
            // layout can establish whether it is visible.
            if list.item_is_below_viewport(ix) == Some(true) {
                break;
            }
            if crate::trace_view::row_animating_at(item, now_ms) {
                return true;
            }
        }
        false
    }

    pub(crate) fn active(
        &self,
        items: &[TranscriptRowItem],
        now: std::time::Instant,
        now_ms: i64,
    ) -> bool {
        self.traces_active(items, now_ms)
            || Self::any(&self.transitions, items, |r| {
                ((r.enter.is_some() || r.leaving.is_some()) && r.look(now, false).is_some())
                    || r.activity_paint.as_ref().is_some_and(|motion| motion.fraction(now, false).is_some())
            })
    }
}

#[derive(Clone, Copy)]
pub(crate) enum RowTransition {
    Automatic,
    Instant,
    Disclosure(crate::trace_view::ToggleStamp),
}

/// Transcript component state and virtualized view logic.
pub struct TranscriptState {
    /// Shared with the list's render closure: render clones the `Rc`, not
    /// the rows (it runs every frame while anything animates). Mutations go
    /// through `Rc::make_mut`, which only copies if a frame still holds it.
    pub items: std::rc::Rc<Vec<TranscriptRowItem>>,
    pub list_state: ListState,
    pub height_memo: HeightMemo,
    pub stick_to_bottom: bool,
    pub reduced_motion: bool,
    /// The "Latest" click's smooth scroll: where it began (px from the top)
    /// and when. Following resumes once it lands; any wheel cancels it.
    pub glide: Option<(f32, std::time::Instant)>,
    pub last_measured_row: Option<String>,
    pub measure_count: usize,
    /// Rows arriving now animate in, and rows removed now fade out: the view
    /// sets it while the open chat's run is live. Off, everything cuts.
    pub animate_new: bool,
    /// When this transcript was (re)filled: rows publishing in the first
    /// moments are the chat loading, not live output.
    pub opened_at: std::time::Instant,
    /// The current arrival burst: when it began, and rows in it so far.
    burst: Option<(std::time::Instant, usize)>,
    /// Natural heights of rows mid entrance or exit, measured as they draw,
    /// so their height can glide.
    pub row_heights: std::rc::Rc<std::cell::RefCell<HashMap<String, f32>>>,
    /// Monotonic counter bumped whenever `items` changes, used to invalidate derived caches.
    items_gen: u64,
    // True only for an in-place change to an unmeasured, offscreen tail.
    // Its next layout will already measure the new contents.
    pub(crate) quiet_tail_delta: bool,
    pub(crate) row_motion: std::rc::Rc<RowMotion>,
    /// Cached `user_points()` result keyed by `items_gen`.
    user_points_cache: std::cell::RefCell<Option<(u64, std::rc::Rc<Vec<(usize, String)>>)>>,
    /// Cached check for a live `TurnSummary` row keyed by `items_gen`.
    live_turn_summary_cache: std::cell::Cell<Option<(u64, bool)>>,
    /// Shared mirror of `stick_to_bottom` for off-entity scroll handlers and timeline.
    stick_flag: std::rc::Rc<std::cell::Cell<bool>>,
    /// Shared flag telling scroll handlers whether `glide` is currently active.
    glide_active: std::rc::Rc<std::cell::Cell<bool>>,
    /// True once a row entrance/exit stamp is set; cleared when `reap` sees no moving rows.
    has_motion: bool,
}

pub(crate) struct DisclosureAnchor {
    row_id: String,
    offset: Pixels,
}

pub fn tool_group_height(
    group_id: &str,
    tools: &[crate::markdown::ToolEntry],
    overrides: &[(String, bool)],
) -> f32 {
    let base = crate::trace_view::LINE_H * tools.len().max(1) as f32 + 4.0;
    let mut extra = 0.0;
    for tool in tools {
        let is_error = tool.state == "error";
        let open = overrides
            .iter()
            .find(|(id, _)| {
                id == &crate::turn::line_id(group_id, &tool.tool_id) || id.ends_with(&tool.tool_id)
            })
            .map(|(_, o)| *o)
            .unwrap_or(is_error);
        if open {
            let body_lines = if let Some(diff) = &tool.diff {
                diff.new_text.lines().count()
                    + diff.old_text.as_deref().map_or(0, |o| o.lines().count())
            } else if !tool.output_tail.is_empty() {
                tool.output_tail.lines().count()
            } else {
                0
            };
            if body_lines > 0 {
                let pad = 8.0 + 2.0;
                let body_h = (body_lines.max(1) as f32 * 16.0 + 34.0)
                    .min(crate::code_block::COMPACT_CAP + 2.0)
                    + pad;
                extra += body_h;
            }
        }
    }
    base + extra
}

impl TranscriptState {
    /// Scrolling down to within this distance of the bottom resumes following.
    /// Only at the bottom itself: resuming switches the list to Tail, which
    /// snaps to the end at once, so a wider band pulled a user who was merely
    /// near the bottom the rest of the way down.
    pub const RE_ENGAGE_THRESHOLD: Pixels = px(2.0);
    /// Rows within this distance above/below the viewport get measured. The list
    /// counts unmeasured rows as 0 px tall, so a small overdraw let a fast flick
    /// clamp the scroll to 0 (a jump to the very top) and made rows appended
    /// below look like "near the bottom" (a yank back down).
    pub const OVERDRAW: Pixels = px(768.0);
    /// Code (and folded trace text) line height, at the current zoom.
    pub fn line_height() -> Pixels {
        crate::style::zpx(20.0)
    }

    /// Reading line height for prose: about 1.6 of the 14 px body.
    pub fn prose_line_height() -> Pixels {
        crate::style::zpx(PROSE_LINE)
    }

    pub fn new(reduced_motion: bool) -> Self {
        Self {
            items: std::rc::Rc::default(),
            // Top: a short transcript anchors to the top. Following the tail is
            // done by the list's own Tail mode inside layout (see `set_stick`).
            list_state: {
                let state = ListState::new(0, ListAlignment::Top, Self::OVERDRAW);
                state.set_follow_mode(FollowMode::Tail);
                state
            },
            height_memo: HeightMemo::new(),
            stick_to_bottom: true,
            reduced_motion,
            glide: None,
            last_measured_row: None,
            measure_count: 0,
            animate_new: false,
            opened_at: std::time::Instant::now(),
            burst: None,
            row_heights: std::rc::Rc::default(),
            items_gen: 0,
            quiet_tail_delta: false,
            row_motion: Default::default(),
            user_points_cache: std::cell::RefCell::new(None),
            live_turn_summary_cache: std::cell::Cell::new(None),
            stick_flag: std::rc::Rc::new(std::cell::Cell::new(true)),
            glide_active: std::rc::Rc::new(std::cell::Cell::new(false)),
            has_motion: false,
        }
    }

    pub fn items_gen(&self) -> u64 {
        self.items_gen
    }

    pub fn bump_items(&mut self) {
        self.quiet_tail_delta = false;
        self.items_gen = self.items_gen.wrapping_add(1);
        // A retained list may still be drawing the previous snapshot.
        if std::rc::Rc::get_mut(&mut self.row_motion).is_none() {
            self.row_motion = Default::default();
        }
        self.row_motion.reset(self.items.len());
    }

    pub fn stick_flag(&self) -> std::rc::Rc<std::cell::Cell<bool>> {
        self.stick_flag.clone()
    }

    pub fn glide_active(&self) -> std::rc::Rc<std::cell::Cell<bool>> {
        self.glide_active.clone()
    }

    /// Drop every row (switching chats). Stickiness resets.
    pub fn clear(&mut self) {
        self.items = std::rc::Rc::default();
        self.bump_items();
        self.height_memo.clear();
        self.list_state.reset(0);
        self.glide = None;
        self.glide_active.set(false);
        self.opened_at = std::time::Instant::now();
        self.burst = None;
        self.has_motion = false;
        self.row_heights.borrow_mut().clear();
        self.set_stick(true);
    }

    /// User's own send (or the "Latest" pill) re-engages following and jumps
    /// to the end.
    pub fn on_own_send(&mut self) {
        self.glide = None;
        self.glide_active.set(false);
        self.set_stick(true);
    }

    /// The "Latest" pill: glide to the end, then follow. Reduced motion (or
    /// nothing to scroll) jumps at once, like a send.
    pub fn glide_to_latest(&mut self, now: std::time::Instant) {
        let max = self.list_state.max_offset_for_scrollbar().y;
        if self.reduced_motion || max <= px(0.) {
            return self.on_own_send();
        }
        let from = -self.list_state.scroll_px_offset_for_scrollbar().y;
        self.glide = Some((f32::from(from), now));
        self.glide_active.set(true);
    }

    /// One frame of the glide, before layout. True while still moving (ask
    /// for another frame). The goal is re-read each frame, so streamed rows
    /// push it; on landing, Tail takes over and pins the true bottom.
    pub fn advance_glide(&mut self, now: std::time::Instant) -> bool {
        let Some((from, at)) = self.glide else {
            self.glide_active.set(false);
            return false;
        };
        let to = f32::from(self.list_state.max_offset_for_scrollbar().y);
        let (pos, done) = crate::motion::scroll_glide(from, to, now.saturating_duration_since(at));
        if done {
            self.glide = None;
            self.glide_active.set(false);
            self.set_stick(true);
            return false;
        }
        let current = f32::from(-self.list_state.scroll_px_offset_for_scrollbar().y);
        self.list_state.scroll_by(px(pos - current));
        true
    }

    /// Single source of truth for following. `stick_to_bottom` drives the
    /// "Latest" pill; the list's Tail mode does the actual snapping, once per
    /// layout, so nothing scrolls from `render` and nothing re-engages behind
    /// the user's back (Normal mode never self-re-engages).
    pub(crate) fn set_stick(&mut self, on: bool) {
        self.stick_to_bottom = on;
        self.stick_flag.set(on);
        if on {
            // Tail also anchors the scroll at the end right away.
            self.list_state.set_follow_mode(FollowMode::Tail);
        } else {
            self.list_state.set_follow_mode(FollowMode::Normal);
        }
    }

    /// An explicit inline disclosure is an inspection gesture, not a request
    /// to follow the end. Keep the visible row and offset through remeasure.
    pub(crate) fn hold_inline_disclosure(&mut self) -> Option<DisclosureAnchor> {
        let top = self.list_state.logical_scroll_top();
        let scroll = self.list_state.scroll_px_offset_for_scrollbar();
        self.glide = None;
        self.glide_active.set(false);
        if self.stick_to_bottom || self.list_state.is_following_tail() {
            self.set_stick(false);
        }
        let top = if top.item_ix >= self.items.len() && !self.items.is_empty() {
            // A pending end sentinel has no row ID. Resolve against the old
            // measured scrollbar before growth, not the new tail.
            let old_max = self.list_state.max_offset_for_scrollbar().y;
            self.list_state.set_offset_from_scrollbar(gpui::point(
                px(0.), scroll.y.max(-old_max).min(px(0.)),
            ));
            self.list_state.logical_scroll_top()
        } else {
            top
        };
        self.items.get(top.item_ix).map(|row| DisclosureAnchor {
            row_id: row.row_id().to_owned(),
            offset: top.offset_in_item,
        })
    }

    /// Restore only a row still present in the reloaded thread. A cleared or
    /// compacted conversation should retain its normal follow behavior.
    pub(crate) fn restore_reading_position(&mut self, anchor: DisclosureAnchor) -> bool {
        if !self
            .items
            .iter()
            .any(|row| row.leaving.is_none() && row.row_id() == anchor.row_id)
        {
            return false;
        }
        self.set_stick(false);
        self.restore_inline_disclosure(anchor);
        true
    }

    pub(crate) fn restore_inline_disclosure(&self, anchor: DisclosureAnchor) {
        let Some(ix) = self.items.iter().position(|row| {
            row.leaving.is_none() && row.row_id() == anchor.row_id
        }) else {
            return;
        };
        let top = self.list_state.logical_scroll_top();
        if top.item_ix != ix || top.offset_in_item != anchor.offset {
            self.list_state.scroll_to(gpui::ListOffset {
                item_ix: ix,
                offset_in_item: anchor.offset,
            });
        }
    }

    /// User scroll decision, given the position after the scroll applied.
    /// Wheel-up (positive `delta_y`) interrupts following. Only a deliberate
    /// wheel-down that reaches the bottom (within `RE_ENGAGE_THRESHOLD`)
    /// resumes it, so being near the bottom never pulls you there; zero-delta events (trackpad phase/momentum ends) change nothing, so a
    /// small scroll-up is never yanked back down.
    pub fn handle_scroll(&mut self, distance_from_bottom: Pixels, delta_y: Pixels) {
        if delta_y > zpx(0.0) {
            self.stick_to_bottom = false;
            self.stick_flag.set(false);
        } else if delta_y < zpx(0.0) && distance_from_bottom <= Self::RE_ENGAGE_THRESHOLD {
            self.stick_to_bottom = true;
            self.stick_flag.set(true);
        }
    }

    /// Wheel event on the transcript. The list's own wheel handler runs first
    /// (bubble order is innermost first), so this reads the post-scroll position.
    pub fn on_wheel(&mut self, delta_y: Pixels) {
        // The user's own scroll always wins over the pill's glide.
        if delta_y != px(0.) {
            self.glide = None;
            self.glide_active.set(false);
        }
        let was_sticky = self.stick_to_bottom;
        let max = self.list_state.max_offset_for_scrollbar().y;
        if max <= zpx(0.) {
            // Everything fits: there is no "away from the bottom" to be.
            self.stick_to_bottom = true;
            self.stick_flag.set(true);
        } else {
            let current = -self.list_state.scroll_px_offset_for_scrollbar().y;
            self.handle_scroll((max - current).max(zpx(0.)), delta_y);
        }
        if self.stick_to_bottom != was_sticky {
            self.set_stick(self.stick_to_bottom);
        }
    }

    /// Jump to the bottom of the list without changing follow state.
    pub fn scroll_to_bottom(&self) {
        self.list_state.scroll_to_end();
    }

    /// Whether the transcript is currently scrolled to the bottom (or fits within view).
    pub fn is_at_bottom(&self) -> bool {
        if self.items.is_empty() {
            return true;
        }
        let max = self.list_state.max_offset_for_scrollbar().y;
        if max <= zpx(0.) {
            return true;
        }
        let current = -self.list_state.scroll_px_offset_for_scrollbar().y;
        self.stick_to_bottom || (max - current) <= Self::RE_ENGAGE_THRESHOLD
    }

    /// Put the row at `index` at the top and stop following, so the jump
    /// is not yanked back down on the next frame.
    pub fn scroll_to_row(&mut self, index: usize) {
        if index >= self.items.len() {
            return;
        }
        self.glide = None;
        self.glide_active.set(false);
        self.set_stick(false);
        self.list_state.scroll_to(gpui::ListOffset {
            item_ix: index,
            offset_in_item: px(0.),
        });
    }

    /// Cached first row of each user message, with a one-line preview.
    pub fn user_points_rc(&self) -> std::rc::Rc<Vec<(usize, String)>> {
        if let Some((cached_gen, ref cached)) = *self.user_points_cache.borrow()
            && cached_gen == self.items_gen
        {
            return cached.clone();
        }
        let mut out = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for (index, row) in self.items.iter().enumerate() {
            if row.role != "user" || !seen.insert(row.message_id.clone()) {
                continue;
            }
            let text = match &row.block {
                TranscriptBlock::UserMessage { text, .. } => {
                    if text.trim().is_empty() {
                        "Image"
                    } else {
                        text.as_str()
                    }
                }
                TranscriptBlock::Paragraph { content, .. }
                | TranscriptBlock::Heading { content, .. }
                | TranscriptBlock::Quote { content, .. } => content.as_str(),
                TranscriptBlock::Images { .. } => "Image",
                _ => continue,
            };
            let trimmed = text.split_whitespace().collect::<Vec<_>>().join(" ");
            if trimmed.is_empty() {
                continue;
            }
            let preview = match trimmed.char_indices().nth(72) {
                Some((cut, _)) => format!("{}…", &trimmed[..cut]),
                None => trimmed,
            };
            out.push((index, preview));
        }
        let rc = std::rc::Rc::new(out);
        *self.user_points_cache.borrow_mut() = Some((self.items_gen, rc.clone()));
        rc
    }

    /// First row of each user message, with a one-line preview. These are
    /// the points a session is made of.
    pub fn user_points(&self) -> Vec<(usize, String)> {
        (*self.user_points_rc()).clone()
    }

    /// Whether the transcript currently contains any live `TurnSummary` row (O(1) cached).
    pub fn has_live_turn_summary(&self) -> bool {
        if let Some((cached_gen, has)) = self.live_turn_summary_cache.get()
            && cached_gen == self.items_gen
        {
            return has;
        }
        let has = self.items.iter().any(|item| {
            matches!(
                item.block,
                crate::markdown::TranscriptBlock::TurnSummary { live: true, .. }
            )
        });
        self.live_turn_summary_cache
            .set(Some((self.items_gen, has)));
        has
    }

    /// Set or replace rows in the transcript (e.g. from persisted session).
    pub fn set_rows(&mut self, rows: Vec<TranscriptRowItem>) {
        self.items = std::rc::Rc::new(rows);
        self.bump_items();
        self.list_state.reset(self.items.len());
    }

    /// Update a single row at index (e.g. when streaming delta modifies the tail block).
    pub fn remeasure_row(&mut self, index: usize) {
        if index < self.items.len() {
            self.last_measured_row = Some(self.items[index].row_id().to_string());
            self.measure_count += 1;
            self.list_state.remeasure_items(index..index + 1);
        }
    }

    /// Append a new row to the end of the transcript.
    pub fn append_row(&mut self, row: TranscriptRowItem) {
        let index = self.items.len();
        if row.enter.is_some() || row.leaving.is_some() {
            self.has_motion = true;
        }
        std::rc::Rc::make_mut(&mut self.items).push(row);
        self.bump_items();
        self.list_state.splice(index..index, 1);
        self.last_measured_row = Some(self.items[index].row_id().to_string());
        self.measure_count += 1;
    }

    /// Upsert all rows of one message. Rows are matched by row id; an unchanged
    /// row is not remeasured, a changed row is remeasured in place, new rows are
    /// spliced in after the message's existing rows, and surplus rows removed.
    pub fn upsert_message(&mut self, message_id: &str, role: &str, blocks: Vec<TranscriptBlock>) {
        self.upsert_message_before(message_id, role, blocks, &[]);
    }

    /// [`Self::upsert_message`], and a new message goes ahead of the rows of
    /// `later` (the messages after it in chat order): rows publish when they
    /// are ready, so a reopened chat's tool-only turn can beat the user
    /// message (waiting on its parse) that came before it.
    pub fn upsert_message_before(
        &mut self,
        message_id: &str,
        role: &str,
        blocks: Vec<TranscriptBlock>,
        later: &[String],
    ) {
        self.upsert_message_before_with_reply_motion(message_id, role, blocks, later, false);
    }

    pub fn upsert_message_before_with_reply_motion(
        &mut self,
        message_id: &str,
        role: &str,
        blocks: Vec<TranscriptBlock>,
        later: &[String],
        immediate_reply: bool,
    ) {
        self.publish_message(
            message_id,
            role,
            blocks,
            later,
            immediate_reply,
            RowTransition::Automatic,
        );
    }

    pub(crate) fn publish_message(
        &mut self,
        message_id: &str,
        role: &str,
        blocks: Vec<TranscriptBlock>,
        later: &[String],
        immediate_reply: bool,
        transition: RowTransition,
    ) {
        let now = std::time::Instant::now();
        let disclosure = match transition {
            RowTransition::Disclosure(stamp) if !self.reduced_motion => Some(stamp),
            _ => None,
        };
        let live = disclosure.is_some()
            || (matches!(transition, RowTransition::Automatic) && self.live_motion(now));
        let start = if self
            .items
            .last()
            .is_some_and(|row| row.message_id == message_id)
        {
            Some(
                self.items
                    .iter()
                    .rposition(|row| row.message_id != message_id)
                    .map_or(0, |i| i + 1),
            )
        } else {
            self.items.iter().position(|r| r.message_id == message_id)
        };
        let blocks = partition_tables(
            blocks,
            &self.items[start.unwrap_or(self.items.len())..],
            message_id,
        );
        let stream_reply = immediate_reply && live && disclosure.is_none();
        let paint_on_insert = |block: &TranscriptBlock| {
            if let Some(stamp) = disclosure {
                Some(ActivityPaint::Disclosure(stamp))
            } else if matches!(block, TranscriptBlock::TurnSummary { live: true, .. }) {
                Some(ActivityPaint::Entered(now))
            } else if stream_reply && crate::view::is_reply_content(block) {
                stream::paint(block, None, now)
            } else {
                None
            }
        };
        let Some(start) = start else {
            if blocks.is_empty() {
                return;
            }
            let index = self
                .items
                .iter()
                .position(|r| later.iter().any(|m| *m == r.message_id))
                .unwrap_or(self.items.len());
            let count = blocks.len();
            let rows: Vec<_> = blocks
                .into_iter()
                .map(|(block, part)| {
                    let animate = live && uses_row_entrance(&block, immediate_reply);
                    let mut row = TranscriptRowItem::new(message_id, role, block);
                    row.table_part = part;
                    row.activity_paint = paint_on_insert(&row.block);
                    row.enter = self.stamp_enter(animate, now, disclosure);
                    row
                })
                .collect();
            std::rc::Rc::make_mut(&mut self.items).splice(index..index, rows);
            self.bump_items();
            self.list_state.splice(index..index, count);
            self.last_measured_row = Some(self.items[index + count - 1].row_id().to_string());
            self.measure_count += count;
            return;
        };
        // The message's rows, ghosts included. Rows match by row id, so a row
        // keeps its identity (and its entrance state) wherever it lands; the
        // list sees only the inserts and removals, so measured heights stay.
        let mut end = start
            + self.items[start..]
                .iter()
                .take_while(|r| r.message_id == message_id)
                .count();
        let wanted: std::collections::HashSet<String> =
            blocks.iter().map(|(b, _)| b.id().to_string()).collect();
        // Narration that just folded behind the turn's step line leaves at
        // once: no fade or collapse outside the fold.
        let folding = blocks
            .iter()
            .any(|(b, _)| matches!(b, TranscriptBlock::TurnSummary { .. }));
        let snaps = |row: &TranscriptRowItem| {
            disclosure.is_none() && folding && is_folded_prose(&row.block)
        };
        let mut ix = start;
        for (block, part) in blocks {
            loop {
                // Reclaim a closing row before inserting a new copy of its ID.
                if ix < end
                    && self.items[ix].leaving.is_some()
                    && self.items[ix].row_id() == block.id()
                {
                    self.has_motion |= disclosure.is_some();
                    let row = &mut std::rc::Rc::make_mut(&mut self.items)[ix];
                    row.leaving = None;
                    row.enter = disclosure.map(|stamp| stamp.at);
                    row.activity_paint = paint_on_insert(&block);
                    self.bump_items();
                    self.list_state.remeasure_items(ix..ix + 1);
                }
                if ix < end && self.items[ix].leaving.is_some() {
                    if snaps(&self.items[ix]) && !wanted.contains(self.items[ix].row_id()) {
                        self.retire(ix, false, now, None);
                        end -= 1;
                    } else {
                        ix += 1;
                    }
                    continue;
                }
                if ix < end && self.items[ix].row_id() == block.id() {
                    let old = &self.items[ix];
                    let clear_entrance =
                        old.enter.is_some() && !uses_row_entrance(&block, immediate_reply);
                    if old.table_part != part
                        || old.block != block
                        || old.role != role
                        || clear_entrance
                    {
                        let mut activity = old.activity_paint.clone();
                        if let (
                            TranscriptBlock::TurnSummary {
                                live: true, label, ..
                            },
                            TranscriptBlock::TurnSummary { live: false, .. },
                        ) = (&old.block, &block)
                        {
                            activity = Some(ActivityPaint::Settling {
                                label: label.clone(),
                                at: now,
                            });
                        } else if matches!(
                            old.block,
                            TranscriptBlock::TurnSummary { live: false, .. }
                        ) && matches!(
                            block,
                            TranscriptBlock::TurnSummary { live: true, .. }
                        ) {
                            activity = Some(ActivityPaint::Entered(now));
                        }
                        if stream_reply && crate::view::is_reply_content(&block) {
                            activity = stream::paint(&block, Some(old), now);
                        } else if matches!(activity, Some(ActivityPaint::Ink(_))) {
                            // A non-streaming replacement can change UTF-8 boundaries.
                            activity = None;
                        }
                        let mut row = old.with_block(block);
                        row.activity_paint = activity;
                        row.table_part = part;
                        row.role = role.to_string();
                        if clear_entrance {
                            row.enter = None;
                        }
                        // An in-place assistant delta cannot move a user turn.
                        let preserve_points = old.role != "user" && role != "user";
                        std::rc::Rc::make_mut(&mut self.items)[ix] = row;
                        let generation = self.items_gen;
                        self.bump_items();
                        if preserve_points
                            && let Some((cached, _)) = self.user_points_cache.get_mut()
                            && *cached == generation
                        {
                            *cached = self.items_gen;
                        }
                        self.last_measured_row = Some(self.items[ix].row_id().to_string());
                        self.measure_count += 1;
                        self.quiet_tail_delta = stream_reply
                            && ix + 1 == self.items.len()
                            && !self.stick_to_bottom
                            && self.glide.is_none()
                            && self.list_state.logical_scroll_top().item_ix < ix
                            && self.list_state.bounds_for_item(ix).is_none();
                        if !self.quiet_tail_delta {
                            self.list_state.remeasure_items(ix..ix + 1);
                        }
                    }
                    ix += 1;
                    break;
                }
                if ix < end && !wanted.contains(self.items[ix].row_id()) {
                    let animate = live && !snaps(&self.items[ix]);
                    if self.retire(ix, animate, now, disclosure) {
                        ix += 1;
                    } else {
                        end -= 1;
                    }
                    continue;
                }
                let animate = live && uses_row_entrance(&block, immediate_reply);
                let mut row = TranscriptRowItem::new(message_id, role, block);
                row.table_part = part;
                row.activity_paint = paint_on_insert(&row.block);
                row.enter = self.stamp_enter(animate, now, disclosure);
                std::rc::Rc::make_mut(&mut self.items).insert(ix, row);
                self.bump_items();
                self.list_state.splice(ix..ix, 1);
                self.last_measured_row = Some(self.items[ix].row_id().to_string());
                self.measure_count += 1;
                ix += 1;
                end += 1;
                break;
            }
        }
        // What's left was dropped (or moved, and already drawn anew above).
        while ix < end {
            if self.items[ix].leaving.is_some() {
                if snaps(&self.items[ix]) && !wanted.contains(self.items[ix].row_id()) {
                    self.retire(ix, false, now, None);
                    end -= 1;
                } else {
                    ix += 1;
                }
                continue;
            }
            let moved = wanted.contains(self.items[ix].row_id());
            let animate = live && !moved && !snaps(&self.items[ix]);
            if self.retire(ix, animate, now, disclosure) {
                ix += 1;
            } else {
                end -= 1;
            }
        }
    }

    /// Row `ix` is gone from its message: a ghost that fades out (true), or
    /// removed at once (false).
    fn retire(
        &mut self,
        ix: usize,
        animate: bool,
        now: std::time::Instant,
        disclosure: Option<crate::trace_view::ToggleStamp>,
    ) -> bool {
        if animate {
            self.has_motion = true;
            let row = &mut std::rc::Rc::make_mut(&mut self.items)[ix];
            row.leaving = Some(now);
            row.activity_paint = disclosure.map(ActivityPaint::Disclosure);
            self.bump_items();
            return true;
        }
        std::rc::Rc::make_mut(&mut self.items).remove(ix);
        self.bump_items();
        self.list_state.splice(ix..ix + 1, 0);
        false
    }

    /// Rows publishing now are live output, not the chat loading.
    fn live_motion(&self, now: std::time::Instant) -> bool {
        self.animate_new
            && !self.reduced_motion
            && now.saturating_duration_since(self.opened_at)
                >= std::time::Duration::from_millis(800)
    }

    /// The entrance start for a row arriving now: rows within ~100 ms of the
    /// burst's first step 30 ms apart, three at most.
    fn stamp_enter(
        &mut self,
        live: bool,
        now: std::time::Instant,
        disclosure: Option<crate::trace_view::ToggleStamp>,
    ) -> Option<std::time::Instant> {
        if let Some(stamp) = disclosure {
            self.has_motion = true;
            return Some(stamp.at);
        }
        if !live {
            return None;
        }
        self.has_motion = true;
        let k = match self.burst {
            Some((at, k)) if now.saturating_duration_since(at) < crate::motion::ROW_BURST => k + 1,
            _ => {
                self.burst = Some((now, 0));
                0
            }
        };
        if let Some((_, n)) = self.burst.as_mut() {
            *n = k;
        }
        Some(now + crate::motion::ROW_STAGGER * k.min(3) as u32)
    }

    /// Whether any row currently has an active entrance or exit animation.
    pub fn has_motion(&self) -> bool {
        self.has_motion
    }

    /// Drop ghosts whose exit has played. True while any row still enters
    /// or leaves (the view keeps asking for frames).
    pub fn reap(&mut self, now: std::time::Instant) -> bool {
        if !self.has_motion {
            return false;
        }
        let done = |r: &TranscriptRowItem| {
            r.leaving.is_some_and(|at| {
                let duration = if matches!(r.activity_paint, Some(ActivityPaint::Disclosure(_))) {
                    crate::trace_view::TRACE_CLOSE
                } else {
                    crate::motion::ROW_EXIT
                };
                now.saturating_duration_since(at) >= duration
            })
        };
        let mut removed = false;
        while let Some(ix) = self.items.iter().position(done) {
            let id = self.items[ix].row_id().to_string();
            std::rc::Rc::make_mut(&mut self.items).remove(ix);
            self.list_state.splice(ix..ix + 1, 0);
            if !id.contains('#') {
                self.row_heights.borrow_mut().remove(&id);
            }
            removed = true;
        }
        if removed {
            self.bump_items();
        }
        let moving = self
            .items
            .iter()
            .any(|r| r.look(now, self.reduced_motion).is_some());
        self.has_motion = moving;
        // Fold bodies (`fold:`) and step rows keep theirs: a close starts from it.
        // ponytail: fold heights live until the chat switches; prune if chats get huge.
        if !moving && !self.row_heights.borrow().is_empty() {
            self.row_heights
                .borrow_mut()
                .retain(|k, _| k.starts_with("fold:") || k.contains('#'));
        }
        moving
    }

    /// Height for a code block is `lines * line_height` (+ padding), independent
    /// of highlighting. Other rows are measured by the list; this estimate is
    /// only memoized for callers that need a number up front.
    pub fn compute_block_height(&mut self, block: &TranscriptBlock, width: Pixels) -> Pixels {
        let row_id = block.id();
        // A composition has no top-level rows/metrics/sections. Even a
        // same-length update may switch row ⇄ stack or wrap a new heading.
        if let TranscriptBlock::DecisionBrief { brief, .. } = block {
            return decision_brief::height(brief, width);
        }
        let content_len = match block {
            TranscriptBlock::Rich { spec, .. } if spec["component"] == "composition" => {
                use std::hash::{DefaultHasher, Hash, Hasher};
                let mut key = DefaultHasher::new();
                spec.hash(&mut key);
                key.finish() as usize
            }
            _ => block.content_len(),
        };
        if let Some(cached) = self.height_memo.get(row_id, content_len, width) {
            return cached;
        }
        let height = match block {
            TranscriptBlock::UserMessage { blocks, .. } => {
                let children: f32 = blocks
                    .iter()
                    .map(|block| f32::from(self.compute_block_height(block, width)))
                    .sum();
                px(children) + zpx(16. + 8. * blocks.len().saturating_sub(1) as f32)
            }
            // Muted narration keeps the prose type, so it is as tall.
            TranscriptBlock::Interim(inner) => return self.compute_block_height(inner, width),
            TranscriptBlock::Code {
                line_count,
                language,
                content,
                closed,
                ..
            } => diagram_height(language, content, *closed, width).unwrap_or_else(|| {
                let _ = line_count;
                let mut props = crate::code_block::CodeBlockProps::new(
                    "",
                    content.as_str(),
                    crate::code_block::CodeSize::Full,
                );
                props.expanded = false;
                px(crate::code_block::outer_height(&props, 900., std::time::Instant::now()) + 8.0)
            }),
            TranscriptBlock::Paragraph { content, .. } => {
                let lines = content.lines().count().max(1);
                px((lines as f32) * f32::from(Self::prose_line_height()) + PROSE_HEIGHT_FUDGE)
            }
            TranscriptBlock::List { items, .. } => px((items.len().max(1) as f32)
                * (f32::from(Self::prose_line_height()) + 4.0)
                + PROSE_HEIGHT_FUDGE),
            TranscriptBlock::Heading { level, .. } => px(match level {
                1 => 52.0,
                2 => 44.0,
                _ => 38.0,
            }),
            TranscriptBlock::Quote { content, .. } => {
                px((content.lines().count().max(1) as f32) * f32::from(Self::line_height()) + 8.0)
            }
            TranscriptBlock::Rule { .. } => px(17.0),
            TranscriptBlock::Table { header, rows, .. } => {
                let shown = rows.len() + usize::from(header.iter().any(|c| !c.text.is_empty()));
                px(shown as f32 * 30.0 + 10.0)
            }
            TranscriptBlock::ToolGroup {
                tools, expanded, ..
            } if tools.len() == 1 && tools[0].is_receipt() => px(32.0
                + if *expanded {
                    receipt_body_height(&tools[0])
                } else {
                    0.0
                }),
            TranscriptBlock::ToolGroup {
                id,
                tools,
                overrides,
                ..
            } => px(tool_group_height(id, tools, overrides)),
            TranscriptBlock::Plan {
                entries,
                live,
                expanded,
                ..
            } => {
                let open = expanded.unwrap_or(*live);
                px(
                    crate::trace_view::LINE_H * (1 + if open { entries.len() } else { 0 }) as f32
                        + 4.0,
                )
            }
            TranscriptBlock::TraceNotes { .. } | TranscriptBlock::TurnSummary { .. } => {
                px(crate::trace_view::LINE_H)
            }
            TranscriptBlock::ToolOutcomeSummary { .. } => zpx(20.),
            TranscriptBlock::Images { .. } => px(THUMB_H + 8.0),
            TranscriptBlock::Shots { .. } => px(SHOT_SQ + 10.0),
            TranscriptBlock::Files { .. } => px(FILE_CHIP_H + 12.0),
            TranscriptBlock::Reasoning {
                content, expanded, ..
            } => px(crate::trace_view::LINE_H
                + if *expanded {
                    content.lines().count() as f32 * f32::from(Self::line_height())
                } else {
                    0.0
                }),
            TranscriptBlock::Subagent { .. } | TranscriptBlock::SubagentGroup { .. } => {
                px(crate::trace_view::LINE_H)
            }
            TranscriptBlock::Rich { spec, .. } => rich::height(spec, width),
            TranscriptBlock::DecisionBrief { .. } => unreachable!("estimated before the memo"),
            TranscriptBlock::Chart { chart, .. } => {
                let head = 40.0;
                let headline = if chart.headline.is_some() { 32.0 } else { 0.0 };
                let legend = if chart.series.len() > 1 { 30.0 } else { 0.0 };
                let gap = if chart.headline.is_none() && chart.series.len() <= 1 {
                    6.0
                } else {
                    0.0
                };
                px(crate::chart::HEIGHT + head + headline + legend + gap + 10.0)
            }
            TranscriptBlock::Choices { choices, .. } => {
                px(CHOICE_HEADER_H + CHOICE_ROW_H * choices.options.len() as f32 + 12.0)
            }
            TranscriptBlock::Document { .. } => px(DOCUMENT_H + 10.),
            TranscriptBlock::DesignFrames { tags, .. } => {
                zpx(crate::frame_tag::estimated_strip_height(
                    tags,
                    f32::from(width) / crate::style::zoom(),
                ))
            }
            TranscriptBlock::FileChanges { card, expanded, .. } => {
                let body_h = if card.files.len() == 1 && card.more == 0 {
                    0.0
                } else if *expanded {
                    FILE_ROW_H * card.files.len() as f32
                        + if card.more > 0 { FILE_ROW_H } else { 0.0 }
                } else {
                    0.0
                };
                px(FILES_HEAD_H + body_h + 12.0)
            }
            TranscriptBlock::MrCard { card, .. } => {
                px(MR_HEAD_H + if mr_can_merge(card) { MR_FOOT_H } else { 0.0 } + 10.0)
            }
            TranscriptBlock::Tests { run, .. } => {
                let failures = if run.failures.is_empty() {
                    0.0
                } else {
                    let shown = run.failures.len().min(6);
                    let toggle_h = if run.failures.len() > 6 { 28.0 } else { 0.0 };
                    12.0 + 22.0 * shown as f32 + toggle_h
                };
                zpx(TESTS_SUMMARY_H + failures + 22.0)
            }
            TranscriptBlock::Steps { steps, .. } => {
                zpx(CHOICE_HEADER_H + CHOICE_ROW_H * steps.items.len() as f32 + 12.0)
            }
            TranscriptBlock::Callout { callout, .. } => {
                let chars_per_line = ((f32::from(width) / crate::style::zoom()) / 7.5).max(16.);
                let lines = (callout.text.chars().count() as f32 / chars_per_line).ceil().max(1.);
                zpx(46.0 + lines * 18.0 + 10.0)
            }
            TranscriptBlock::Compare { columns, .. } => {
                let points = columns.iter().map(|c| c.points.len()).max().unwrap_or(1);
                let has_summary = columns.iter().any(|c| c.summary.is_some());
                let col_head = if has_summary { 60.0 } else { 42.0 };
                let col_h = col_head + 26.0 * points as f32 + 24.0;
                if f32::from(width) / crate::style::zoom() < 460.0 {
                    zpx(COMPARE_HEAD_H + col_h * columns.len() as f32 + 12.0)
                } else {
                    zpx(COMPARE_HEAD_H + col_h + 4.0)
                }
            }
            TranscriptBlock::PlanCard { plan, .. } => {
                zpx(36. + 20. + plan.steps.len() as f32 * 40. + 48.)
            }
        };
        self.height_memo.insert(row_id, content_len, width, height);
        height
    }
}

/// Render one transcript row. Shared by the real list's render callback.
///
/// Assistant text is unboxed prose; the user's turns are right-aligned bubbles;
/// errors carry a danger edge; code and tools sit on recessed surfaces.
/// What a row asks of the window: open a tool group, copy a code block.
#[derive(Clone, Debug)]
pub enum RowAction {
    OpenModel {
        poster: std::path::PathBuf,
    },
    /// Warn in-app when a video card points to a file that no longer exists.
    MissingVideo {
        title: String,
    },
    /// Open or close a folded row (tool group, thinking), by row id.
    Toggle {
        row_id: String,
    },
    ToggleInstant {
        row_id: String,
    },
    OpenImage {
        path: String,
    },
    /// Open an inline image gallery modal at `index` with the full list of images.
    OpenImageGallery {
        paths: Vec<String>,
        index: usize,
    },
    /// A file chip: preview in the browser pane, or open with the system app.
    OpenFile {
        path: String,
    },
    /// Open a workspace file in the right Files pane, scrolling to `line` (1-based) if given.
    OpenFileAt {
        path: String,
        line: Option<u32>,
    },
    /// A frame tag: select its artboard in this window's Design Frames panel.
    OpenDesignFrame {
        frame: keel_proto::design_frames::FrameRef,
    },
    /// Hovering a frame tag spotlights the matching node on the canvas.
    HoverDesignFrame {
        frame: Option<keel_proto::design_frames::FrameRef>,
    },
    /// A changed file in FileChanges: open its diff in the right-side diffs panel.
    OpenFileDiff {
        path: String,
    },
    /// A subagent indicator row: open that subagent's session.
    OpenSubagent {
        subagent_id: String,
    },
    /// A running subagent's stop control: stop that one, not the turn.
    StopSubagent {
        subagent_id: String,
    },
    /// Edit a teammate’s appearance, including from a "Teammate added" card.
    CustomizeBot {
        bot_id: String,
    },
    /// Jump straight to a teammate’s 1:1 DM thread.
    OpenBot {
        bot_id: String,
    },
    Copy {
        row_id: String,
        content: String,
    },
    BubbleMenu {
        position: gpui::Point<gpui::Pixels>,
        row_id: String,
        keyboard: bool,
    },
    /// A diagram's expand button: show it full window, to pan and zoom.
    OpenDiagram {
        row_id: String,
        source: String,
    },
    /// A diagram as a PNG on the clipboard, drawn in these colors.
    CopyImage {
        row_id: String,
        source: String,
        tokens: Tokens,
    },
    /// A choice button: send `text` as the user's next message.
    Choose {
        teammate_message: Option<String>,
        text: String,
    },
    OpenUrl {
        url: String,
    },
    /// An MR card's Merge button (`row_id` keys its [`MergeUi`]); the first
    /// click arms it, a second one merges.
    Merge {
        row_id: String,
        message_id: String,
        part_id: String,
    },
    /// Manually refresh an MR card's snapshot from GitLab and persist it.
    RefreshMr {
        row_id: String,
        message_id: String,
        part_id: String,
    },
    /// A code block's Run: type `command` into a new terminal tab. A risky
    /// one only runs on a second click (`row_id` keys the arming).
    Run {
        row_id: String,
        command: String,
        risky: bool,
    },
    /// A shell fence's "Insert in terminal": type `text` at this chat's
    /// prompt (a new shell if it has none) without pressing Return.
    InsertInTerminal {
        text: String,
    },
    /// A diagram node: start a question about it in the composer.
    AskAbout {
        label: String,
    },
    /// Open the full content in a modal viewer overlay.
    OpenFullOutput {
        title: Option<String>,
        content: String,
        error: bool,
    },
    /// Open or close a diagram's copy dropdown menu.
    ToggleDiagramMenu {
        row_id: String,
    },
    /// Close any open diagram copy dropdown menu.
    CloseDiagramMenu,
    /// Copy a chart as an image (2x, padded, card background) to clipboard.
    CopyChartImage {
        row_id: String,
        chart: Box<crate::chart::Chart>,
        tokens: Tokens,
    },
    /// Approve the plan and leave plan mode. `manual` reviews each edit.
    PlanApprove {
        row_id: String,
        manual: bool,
    },
    PlanEdit {
        row_id: String,
    },
    PlanAsk {
        row_id: String,
    },
    PlanDone {
        row_id: String,
    },
    PlanAdd {
        row_id: String,
    },
    PlanDelete {
        row_id: String,
        index: usize,
    },
    PlanDrag {
        row_id: String,
        index: usize,
    },
    PlanDrop {
        row_id: String,
        index: usize,
    },
    /// Expand or fold an approved or rejected plan.
    PlanToggle {
        row_id: String,
    },
    /// Toggle target list expansion for a specific step.
    PlanToggleTargets {
        row_id: String,
        step_ix: usize,
    },
    /// Toggle the edit mode split dropdown menu.
    PlanToggleModeMenu {
        row_id: String,
    },
    /// Set the chosen edit mode for approval (manual vs auto-accept).
    PlanSetManual {
        row_id: String,
        manual: bool,
    },
    /// Set the chosen approval mode (AutoEdit, Ask, Bypass).
    PlanSetMode {
        row_id: String,
        mode: crate::plan::ApprovalMode,
    },
    /// Open the full Plan Spec drawer in the right panel.
    PlanOpenDrawer {
        row_id: String,
        mode: crate::plan::DrawerMode,
    },
    /// Fold or expand extra steps on a concise inline card.
    PlanToggleSteps {
        row_id: String,
    },
    /// Toggle the card's overflow actions menu.
    PlanToggleOverflowMenu {
        row_id: String,
    },
    /// Toggle running the approved plan in a fresh native session context.
    PlanToggleFreshContext {
        row_id: String,
    },
    /// Move a step from `from` to `to` (keyboard or button reorder).
    PlanMove {
        row_id: String,
        from: usize,
        to: usize,
    },
    /// Cancel quick inline editing and revert to the pre-edit snapshot.
    PlanCancelEdit {
        row_id: String,
    },
    /// Cycle a step's kind (`read` -> `edit` -> `run` -> `verify` -> `other`).
    PlanCycleKind {
        row_id: String,
        index: usize,
    },
    /// Explicitly save the virtual plan spec into `.keel/plans/<slug>.md`.
    PlanSaveWorkspace {
        row_id: String,
    },
    /// Copy the full plan Markdown to the clipboard.
    PlanCopyMarkdown {
        row_id: String,
    },
    /// Explicitly discard an open plan.
    PlanDiscard {
        row_id: String,
    },
    /// Dismiss any open plan card dropdown/overflow menu.
    PlanCloseMenus {
        row_id: String,
    },
    /// Retry prompt send after resume failure.
    ResumeRetry,
    /// Clear native session and send prompt fresh.
    ResumeStartFresh,
}

/// Where an MR card's Merge button is, by row id. No entry: idle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MergeUi {
    /// Clicked once; a second click within a few seconds merges.
    Armed,
    Merging,
    Failed(String),
}

/// Live fetch state of an individual MR card in the transcript, by row id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CardFetchUi {
    Refreshing,
    Failed(String),
}

/// Delivers a [`RowAction`] to the window that owns the list.
pub type OnRowAction = std::rc::Rc<dyn Fn(RowAction, &mut gpui::App)>;

/// Per-frame inputs a row needs beyond its own content.
#[derive(Clone)]
pub struct RowContext {
    pub tokens: Tokens,
    pub syntax: SyntaxPaintMap,
    pub reduced: bool,
    /// Currently open diagram copy dropdown (row_id).
    pub diagram_menu: Option<String>,
    pub diagram_menu_exit: Option<(String, u64)>,
    pub diagram_menu_ix: usize,
    pub diagram_menu_keyboard: bool,
    /// Folded rows the user just opened or closed: row id → (toggle number,
    /// when). Recent ones animate; the number names the animation.
    pub toggles: std::rc::Rc<HashMap<String, crate::trace_view::ToggleStamp>>,
    /// The code row whose copy button shows "Copied".
    pub copied: Option<String>,
    /// When it was copied: code blocks time their "Copied" feedback from it.
    pub copied_at: Option<std::time::Instant>,
    pub on_action: OnRowAction,
    /// This row's place in the transcript, for text selection order.
    pub order: u64,
    /// The latest assistant turn and whether it can accept a choice.
    pub choice_turn: Option<crate::choices::ChoiceTurn>,
    /// MR cards' Merge buttons that are not idle, by row id.
    pub merges: std::rc::Rc<HashMap<String, MergeUi>>,
    /// MR cards currently refreshing or reporting a fetch error, by row id.
    pub mr_fetches: std::rc::Rc<HashMap<String, CardFetchUi>>,
    /// Risky Run buttons clicked once, waiting for the second click.
    pub armed_runs: std::rc::Rc<std::collections::HashSet<String>>,
    /// When the running turn started. A live trace line shows the elapsed time.
    pub run_at: Option<std::time::Instant>,
    /// The live step's wording changing: what it leaves, from where.
    pub step_from: Option<crate::trace_view::StepSwap>,
    pub tool_from: std::rc::Rc<std::collections::HashMap<String, crate::trace_view::StepSwap>>,
    /// Drawing narration inside an open fold: prose in the muted color.
    pub muted: bool,
    /// This frame's time. Trace motion is computed from it.
    pub now: std::time::Instant,
    pub now_ms: i64,
    /// Shared phase origin for shimmers and running dots.
    pub clock_epoch: std::time::Instant,
    /// The window's height, for code blocks' 70% expanded cap.
    pub viewport_h: f32,
    /// Trace lines (and code blocks) the user opened or closed, by line id.
    pub open_lines: std::rc::Rc<HashMap<String, bool>>,
    /// Natural heights of rows mid entrance or exit (`TranscriptState::row_heights`).
    pub row_heights: std::rc::Rc<std::cell::RefCell<HashMap<String, f32>>>,
    /// Maximum width for prose blocks (paragraphs, lists, headings, quotes),
    /// design pixels. Code, tables, and trace rows are not capped by this.
    pub prose_max_w: f32,
    /// Uncapped column content width, in the same unit as `prose_max_w`.
    /// Diagrams scale to this so they keep the full column.
    pub column_w: f32,
    /// Horizontal inset in window pixels for the fully opened teammate DM.
    /// Shared chat, inline replies and artifact panels keep their own layout.
    pub dm_gutter: Option<Pixels>,
    /// Maximum bubble width in window px: [`BUBBLE_MAX_FRAC`] of the reading
    /// column. Caps user, bot, and generic user bubbles, file chips, and
    /// mermaid/tables inside a bubble.
    pub bubble_max_w: Option<f32>,
    /// The main chat handles right-click actions on message bubbles.
    pub bubble_menu: bool,
    /// Debug trace: records a code block's or tool row's painted box.
    pub probe: Option<std::rc::Rc<dyn Fn(RowProbe) -> Option<AnyElement>>>,
    /// The open chat is running, so a plan with no saved phase is streaming.
    pub plan_running: bool,
    /// Plan cards the user has edited, approved, or that a fixture set.
    pub plan_cards: std::rc::Rc<std::collections::HashMap<String, crate::plan::CardState>>,
    /// Live metadata for active/completed subagents in the current chat, used
    /// by inline subagent trace rows without rewriting the parent message doc.
    pub subagent_info: std::rc::Rc<HashMap<String, SubagentInlineInfo>>,
    /// When set, this transcript is a bot 1:1 DM rendered in messaging-app style.
    pub bot_theme: Option<BotChatTheme>,
    /// Bots that wrote assistant messages in a shared chat, by message id.
    /// Unlike [`Self::bot_theme`], this styles only those rows.
    pub bot_messages: std::rc::Rc<std::collections::HashMap<String, BotChatTheme>>,
    /// The profile's bots, for drawing `@Name` in prose as the same portrait
    /// chip the composer uses. Empty in panels that never render a transcript.
    pub mention_bots: std::rc::Rc<Vec<Bot>>,
    /// Resolved custom avatar file paths keyed by bot id.
    pub bot_avatars: std::rc::Rc<HashMap<String, std::path::PathBuf>>,
    /// Render thinking blocks without bold emphasis (used for OpenAI 6 models).
    pub plain_thinking: bool,
}

/// Visual identity passed into [`RowContext`] when rendering a bot's messaging-app DM.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotChatTheme {
    pub id: String,
    pub name: String,
    pub appearance: keel_proto::bots::BotAppearance,
    pub avatar_path: Option<std::path::PathBuf>,
    pub is_creator: bool,
}

/// Compact per-subagent live metadata surfaced on inline trace rows.
#[derive(Clone, Debug, Default)]
pub struct SubagentInlineInfo {
    pub can_stop: bool,
    pub stop_requested: bool,
    pub description: String,
    /// Tool calls it has made so far.
    pub tools: u32,
    /// Start (wall-clock ms), for the live elapsed time.
    pub created_at: i64,
    pub duration_ms: Option<u64>,
}

/// Which row box a debug probe reads.
#[derive(Clone, Copy)]
pub enum RowProbe {
    Code,
    Tool,
}

fn diagram_height(
    language: &Option<String>,
    content: &str,
    closed: bool,
    width: Pixels,
) -> Option<Pixels> {
    if let Some(diagram) = crate::diagram::parse(language.as_deref(), content) {
        return Some(px(crate::diagram::size(&diagram, f32::from(width)).1 + 36.));
    }
    let col = (f32::from(width) - 2.).max(100.);
    let swapped = crate::mermaid::maybe_swap_direction(content, col);
    let size = crate::mermaid::size(&swapped).filter(|_| is_mermaid(language, closed))?;
    let (_, h) = crate::mermaid::inline_fit(size, col);
    Some(px(36. + h + crate::mermaid::PAD * 2.))
}

/// A finished `mermaid` fence, or a `diagram` fence that is not a box drawing.
/// A fence still streaming stays code until it closes.
fn is_mermaid(language: &Option<String>, closed: bool) -> bool {
    closed
        && matches!(
            language.as_deref().map(str::trim),
            Some("mermaid" | "diagram")
        )
}

fn render_mermaid(
    item: &TranscriptRowItem,
    _language: &Option<String>,
    content: &str,
    rc: &RowContext,
    inside_bubble: bool,
) -> gpui::Stateful<gpui::Div> {
    let t = rc.tokens;
    let row_id = item.row_id().to_string();
    let col = bubble_scale_w(rc, inside_bubble);
    let (source, size, s) = mermaid_inline_layout(content, col, inside_bubble);
    let drawn_h = (size.1 * s).min(crate::mermaid::MAX_INLINE_H);
    let clipped = size.1 * s > crate::mermaid::MAX_INLINE_H + 1.0;
    let title = crate::mermaid::diagram_title(&source);
    let menu_open = rc.diagram_menu.as_deref() == Some(item.row_id());
    let group: gpui::SharedString = format!("diagram-{}", item.row_id()).into();
    let card_bg = if t == Tokens::dark() { t.input } else { t.floating };
    let (expand_id, expand_src, expand_action) =
        (row_id.clone(), source.clone(), rc.on_action.clone());

    div()
        .id(ElementId::Name(format!("diagram-{}", item.row_id()).into()))
        .relative()
        .hover_probe(group.clone())
        .group(group.clone())
        .w_full()
        .when(rc.dm_gutter.is_none() || inside_bubble, |d| d.my_2())
        .rounded(crate::style::r_lg())
        .border_1()
        .border_color(c(t.border))
        .bg(c(card_bg))
        .overflow_hidden()
        .flex()
        .flex_col()
        .child(diagram_header(
            item,
            &title,
            rc.copied.as_deref() == Some(item.row_id()),
            if rc.copied.as_deref() == Some(item.row_id()) {
                rc.copied_at
            } else {
                None
            },
            menu_open,
            rc.diagram_menu_exit.as_ref().filter(|(row, _)| row == item.row_id()).map(|(_, n)| *n),
            rc.diagram_menu_ix,
            rc.diagram_menu_keyboard,
            rc.reduced,
            group,
            rc.on_action.clone(),
            row_id,
            source.clone(),
            t,
        ))
        .child(
            div()
                .relative()
                .w_full()
                .px(px(crate::mermaid::PAD))
                .pt_1()
                .pb_4()
                .flex()
                .justify_center()
                .overflow_hidden()
                .max_h(px(drawn_h + crate::mermaid::PAD * 2.))
                .child(
                    mermaid_canvas(source, t, "inline", rc.on_action.clone())
                        .w_full()
                        .max_w(px(size.0 * s))
                        .h(px(size.1 * s)),
                )
                .when(clipped, |el| {
                    el.child(
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .bottom_0()
                            .h(zpx(64.))
                            .bg(gpui::linear_gradient(
                                180.,
                                gpui::linear_color_stop(c(card_bg).opacity(0.), 0.),
                                gpui::linear_color_stop(c(card_bg), 0.90),
                            ))
                            .flex()
                            .items_end()
                            .justify_end()
                            .pr(zpx(10.))
                            .pb(zpx(10.))
                            .child(
                                div()
                                    .id(ElementId::Name(
                                        format!("diagram-expand-corner-{expand_id}").into(),
                                    ))
                                    .role(gpui::Role::Button)
                                    .focusable()
                                    .tab_stop(true)
                                    .aria_label("Expand diagram")
                                    .h(zpx(24.))
                                    .px(zpx(9.))
                                    .flex()
                                    .items_center()
                                    .gap(zpx(5.))
                                    .rounded(crate::style::r_md())
                                    .bg(c(t.floating))
                                    .border_1()
                                    .border_color(c(t.border))
                                    .t_caption()
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(c(t.text))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(c(t.hover)))
                                    .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                                    .on_click(move |_, _, cx| {
                                        expand_action(
                                            RowAction::OpenDiagram {
                                                row_id: expand_id.clone(),
                                                source: expand_src.clone(),
                                            },
                                            cx,
                                        );
                                    })
                                    .child(Icon::Expand.el(zpx(11.)))
                                    .child("Expand"),
                            ),
                    )
                }),
        )
}

fn render_diagram(
    item: &TranscriptRowItem,
    language: &Option<String>,
    content: &str,
    diagram: &crate::diagram::Diagram,
    rc: &RowContext,
    inside_bubble: bool,
) -> gpui::Stateful<gpui::Div> {
    let t = rc.tokens;
    let diagram = diagram.clone();
    let label = language.clone().unwrap_or_else(|| "diagram".into());
    let on_action = rc.on_action.clone();
    let (row_id, text) = (item.row_id().to_string(), content.to_string());
    let col = bubble_scale_w(rc, inside_bubble).max(120.);
    div()
        .id(ElementId::Name(format!("diagram-{}", item.row_id()).into()))
        .w_full()
        .when(rc.dm_gutter.is_none() || inside_bubble, |d| d.my_2())
        .rounded(crate::style::r_lg())
        .bg(c(t.floating))
        .border_1()
        .border_color(c(t.border))
        .overflow_hidden()
        .flex()
        .flex_col()
        .child(diagram_bar(
            item,
            &label,
            rc.copied.as_deref(),
            on_action,
            row_id,
            text,
            None,
            t,
        ))
        .child(
            gpui::canvas(
                {
                    let diagram = diagram.clone();
                    move |bounds, window, _| {
                        let w = f32::from(bounds.size.width).max(120.);
                        let placed = crate::diagram::place(&diagram, w);
                        // One hitbox per node, so a node can be clicked.
                        let nodes: Vec<(gpui::Hitbox, String)> = diagram
                            .nodes
                            .iter()
                            .filter_map(|node| {
                                let (x, y, w, h) = *placed.nodes.get(&node.id)?;
                                let at = gpui::Bounds::new(
                                    shift(bounds.origin, x, y),
                                    gpui::size(px(w), px(h)),
                                );
                                Some((
                                    window.insert_hitbox(at, gpui::HitboxBehavior::Normal),
                                    node.label.clone(),
                                ))
                            })
                            .collect();
                        (bounds.origin, placed, nodes)
                    }
                },
                {
                    let (diagram, on_action) = (diagram.clone(), rc.on_action.clone());
                    move |_, (origin, placed, nodes), window, cx| {
                        paint_diagram(&diagram, &placed, origin, t, window, cx);
                        clickable_nodes(nodes, on_action.clone(), window);
                    }
                },
            )
            .w_full()
            .h(px(crate::diagram::size(&diagram, col).1)),
        )
}

/// Header bar for a generative UI chart: badge on left, hover-only copy dropdown on right.
fn chart_bar(
    item: &TranscriptRowItem,
    chart: &crate::chart::Chart,
    group: gpui::SharedString,
    menu_open: bool,
    menu_exit: Option<u64>,
    menu_ix: usize,
    keyboard_opened: bool,
    data_view: bool,
    copied: Option<&str>,
    copied_at: Option<std::time::Instant>,
    reduced: bool,
    on_action: OnRowAction,
    t: Tokens,
) -> gpui::Div {
    let id = item.row_id();
    let row_id = id.to_string();
    let is_copied =
        copied.is_some_and(|c| c == id || c == format!("{id}#csv") || c == format!("{id}#image"));
    let copied_at = if is_copied { copied_at } else { None };

    let icon = match chart.kind {
        crate::chart::Kind::Bar => Icon::ChartColumn,
        crate::chart::Kind::Line => Icon::ChartLine,
    };
    let title = chart.display_title();

    let badge = div()
        .min_w_0()
        .flex_1()
        .flex()
        .flex_row()
        .items_center()
        .gap(zpx(8.))
        .t_caption()
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(c(t.text_muted))
        .child(icon.el(zpx(14.)))
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(zpx(12.))
                .child(title),
        );

    let copy_trigger = chart_copy_dropdown(
        id,
        row_id.clone(),
        chart.clone(),
        is_copied,
        copied_at,
        menu_open,
        menu_exit,
        menu_ix,
        keyboard_opened,
        reduced,
        t,
        on_action.clone(),
    );

    let reveal = reveal_on_hover_curved(
        format!("chart-actions-{id}"),
        group,
        if menu_open || is_copied { 1. } else { 0. },
        1.,
        std::time::Duration::from_millis(150),
        std::time::Duration::from_millis(100),
        div().child(copy_trigger),
    );

    let view_seg = |key: &'static str, active: bool, next_val: &'static str| {
        let on_toggle = on_action.clone();
        let row_key = format!("{row_id}~data={next_val}");
        div()
            .id(ElementId::Name(format!("chart-view-{id}-{key}").into()))
            .role(gpui::Role::Tab)
            .focusable()
            .tab_stop(true)
            .aria_selected(active)
            .px(zpx(7.))
            .h(zpx(20.))
            .flex()
            .items_center()
            .rounded(crate::style::r_sm())
            .text_size(zpx(11.))
            .font_weight(if active {
                gpui::FontWeight::MEDIUM
            } else {
                gpui::FontWeight::NORMAL
            })
            .bg(if active {
                c(t.selected)
            } else {
                gpui::transparent_black()
            })
            .text_color(c(if active { t.text } else { t.text_muted }))
            .cursor_pointer()
            .hover(|s| s.text_color(c(t.text)))
            .active(|s| s.opacity(crate::style::PRESS_OPACITY))
            .on_click(move |_, _, cx| {
                on_toggle(
                    RowAction::Toggle {
                        row_id: row_key.clone(),
                    },
                    cx,
                );
            })
            .child(key)
    };
    let view_tabs = div()
        .id(ElementId::Name(format!("chart-views-{id}").into()))
        .role(gpui::Role::TabList)
        .flex_none()
        .p(zpx(2.))
        .rounded(crate::style::r_sm())
        .bg(c(t.surface).opacity(0.65))
        .border_1()
        .border_color(c(t.border).opacity(0.7))
        .flex()
        .items_center()
        .gap(zpx(1.))
        .child(view_seg("Chart", !data_view, "0"))
        .child(view_seg("Data", data_view, "1"));

    div()
        .pt(zpx(10.))
        .pb(zpx(2.))
        .px_4()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(zpx(8.))
        .child(badge)
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(zpx(6.))
                .child(view_tabs)
                .child(reveal),
        )
}

/// The inline toolbar retains its geometry; the menu gets its own viewport
/// anchor and paint tier rather than being clipped by a virtual transcript row.
pub(crate) fn anchored_copy_dropdown(
    menu: impl IntoElement + Styled + 'static,
    id: &str,
    top: Pixels,
    leaving: Option<u64>,
    cut: bool,
    layer: usize,
) -> AnyElement {
    let el = crate::motion::popover(menu, id, false, leaving, cut);
    div()
        .absolute()
        .top(top)
        .right_0()
        .w_0()
        .h_0()
        .child(
            gpui::deferred(
                gpui::anchored()
                    .anchor(gpui::Anchor::TopRight)
                    .snap_to_window_with_margin(zpx(8.))
                    .child(el),
            )
            .with_priority(layer),
        )
        .into_any_element()
}

fn chart_copy_dropdown(
    id: &str,
    row_id: String,
    chart: crate::chart::Chart,
    copied: bool,
    copied_at: Option<std::time::Instant>,
    menu_open: bool,
    menu_exit: Option<u64>,
    menu_ix: usize,
    keyboard_opened: bool,
    reduced: bool,
    t: Tokens,
    on_action: OnRowAction,
) -> impl IntoElement {
    let action_copy_csv = on_action.clone();
    let action_copy_img = on_action.clone();
    let action_close = on_action.clone();
    let action_toggle = on_action.clone();
    let (csv_row, chart_csv) = (row_id.clone(), chart.clone());
    let (img_row, chart_img) = (row_id.clone(), chart.clone());
    let t_row = row_id;

    let trigger = div()
        .id(ElementId::Name(format!("copy-trigger-{id}").into()))
        .flex_none()
        .size(zpx(28.))
        .rounded(crate::style::r_sm())
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .text_color(c(t.text_muted))
        .hover_fade(c(t.hover), Some(c(t.selected)))
        .hover(move |s| s.text_color(c(t.text)))
        .on_click(move |_, _, cx| {
            action_toggle(
                RowAction::ToggleDiagramMenu {
                    row_id: t_row.clone(),
                },
                cx,
            );
        })
        .keel_tooltip(move |_, cx| {
            let tip = if copied { "Copied" } else { "Copy" };
            cx.new(|_| crate::view::Tip::new(tip, t)).into()
        })
        .child(copy_swap_icon(copied, copied_at, zpx(13.), t, reduced));

    let selected_csv = keyboard_opened && menu_ix == 0;
    let selected_img = keyboard_opened && menu_ix == 1;

    let menu = if menu_open || menu_exit.is_some() {
        let menu_el = div()
            .id(ElementId::Name(format!("copy-menu-{id}").into()))
            .w(zpx(136.))
            .when(menu_open, |menu| menu.occlude())
            .p(zpx(3.))
            .flex()
            .flex_col()
            .gap_0p5()
            .bg(c(t.floating))
            .rounded(crate::style::r_md())
            .border_1()
            .border_color(c(t.border).opacity(0.20))
            .shadow(vec![gpui::BoxShadow {
                color: c(t.shadow).opacity(0.35),
                offset: gpui::point(zpx(0.), zpx(4.)),
                blur_radius: zpx(10.),
                spread_radius: zpx(-2.),
                inset: false,
            }])
            .when(menu_open, |menu| {
                menu.on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            })
            .on_mouse_down_out(move |_, _, cx| {
                if menu_open {
                    action_close(RowAction::CloseDiagramMenu, cx);
                }
            })
            .child(dropdown_row(
                format!("copy-csv-{id}"),
                Icon::FileText,
                "Copy as CSV",
                selected_csv,
                t,
                move |_, _, cx| {
                    if !menu_open { return; }
                    action_copy_csv(
                        RowAction::Copy {
                            row_id: format!("{csv_row}#csv"),
                            content: chart_csv.to_csv(),
                        },
                        cx,
                    );
                },
            ))
            .child(dropdown_row(
                format!("copy-image-{id}"),
                Icon::Image,
                "Copy as image",
                selected_img,
                t,
                move |_, _, cx| {
                    if !menu_open { return; }
                    action_copy_img(
                        RowAction::CopyChartImage {
                            row_id: format!("{img_row}#image"),
                            chart: Box::new(chart_img.clone()),
                            tokens: t,
                        },
                        cx,
                    );
                },
            ));

        Some(anchored_copy_dropdown(
            menu_el,
            &format!("inline-copy-{id}"),
            zpx(32.),
            menu_exit,
            reduced || (keyboard_opened && menu_exit.is_none()),
            1,
        ))
    } else {
        None
    };

    div().relative().flex_none().child(trigger).children(menu)
}

/// A generative UI chart: quiet, sleek, modern, consistent with refined cards.
fn render_chart(
    item: &TranscriptRowItem,
    chart: &crate::chart::Chart,
    _replaces: &Option<Box<TranscriptBlock>>,
    rc: &RowContext,
) -> gpui::Div {
    div()
        .w_full()
        .when(rc.dm_gutter.is_none(), |d| d.py_1())
        .child(render_chart_card(item, chart, _replaces, rc))
}

fn render_chart_card(
    item: &TranscriptRowItem,
    chart: &crate::chart::Chart,
    _replaces: &Option<Box<TranscriptBlock>>,
    rc: &RowContext,
) -> gpui::Stateful<gpui::Div> {
    let t = rc.tokens;
    let row_id = item.row_id().to_string();
    let group = SharedString::from(format!("chart-group-{row_id}"));
    let menu_open = rc.diagram_menu.as_deref() == Some(&row_id);
    let data_view = rc
        .open_lines
        .get(&format!("{row_id}~data"))
        .copied()
        .unwrap_or(false);

    let header_bar = chart_bar(
        item,
        chart,
        group.clone(),
        menu_open,
        rc.diagram_menu_exit
            .as_ref()
            .filter(|(row, _)| row == item.row_id())
            .map(|(_, n)| *n),
        rc.diagram_menu_ix,
        rc.diagram_menu_keyboard,
        data_view,
        rc.copied.as_deref(),
        rc.copied_at,
        rc.reduced,
        rc.on_action.clone(),
        t,
    );

    // Optional headline value row under the header
    let headline_row = chart.headline.as_ref().map(|h| {
        let delta_color = match h.better.as_deref() {
            Some("higher") => {
                if h.delta.as_deref().unwrap_or("").starts_with('-') {
                    c(t.danger)
                } else {
                    c(t.success)
                }
            }
            Some("lower") => {
                if h.delta.as_deref().unwrap_or("").starts_with('-') {
                    c(t.success)
                } else {
                    c(t.danger)
                }
            }
            _ => c(t.text_muted),
        };
        div()
            .px_4()
            .pt(zpx(2.))
            .pb(zpx(6.))
            .flex()
            .flex_row()
            .items_baseline()
            .gap_2()
            .child(
                div()
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_size(zpx(20.))
                    .line_height(zpx(24.))
                    .text_color(c(t.text))
                    .child(h.value.clone()),
            )
            .children(h.delta.as_ref().map(|d| {
                div()
                    .text_size(zpx(12.))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(delta_color)
                    .child(d.clone())
            }))
            .children(h.label.as_ref().map(|lbl| {
                div()
                    .text_size(zpx(12.))
                    .text_color(c(t.text_muted))
                    .child(lbl.clone())
            }))
    });

    let row_id_str = row_id.clone();
    let active_series: Vec<bool> = (0..chart.series.len())
        .map(|ix| {
            !rc.open_lines
                .get(&format!("{row_id_str}~hide-series-{ix}"))
                .copied()
                .unwrap_or(false)
        })
        .collect();
    let active_count = active_series.iter().filter(|&&a| a).count();

    let legend = chart.series.iter().enumerate().map(|(ix, series)| {
        let hide_key = format!("{row_id_str}~hide-series-{ix}");
        let hidden = rc.open_lines.get(&hide_key).copied().unwrap_or(false);
        let can_toggle = hidden || active_count > 1;
        let color = series_color(t, ix, series.highlight);
        let on_toggle = rc.on_action.clone();
        let toggle_key = if hidden {
            format!("{hide_key}=0")
        } else {
            format!("{hide_key}=1")
        };

        div()
            .id(ElementId::Name(format!("legend-{row_id_str}-{ix}").into()))
            .when(can_toggle, |d| {
                d.role(gpui::Role::Button)
                    .focusable()
                    .tab_stop(true)
                    .aria_label(format!(
                        "{} {}",
                        if hidden { "Show" } else { "Hide" },
                        series.name
                    ))
            })
            .px(zpx(6.))
            .py(zpx(3.))
            .rounded(crate::style::r_sm())
            .flex()
            .items_center()
            .gap(zpx(6.))
            .text_color(c(t.text_muted))
            .when(can_toggle, |d| {
                d.cursor_pointer()
                    .hover_fade_outset(c(t.hover), Some(c(t.selected)), zpx(2.), zpx(1.))
                    .hover(|s| s.text_color(c(t.text)))
                    .on_click(move |_, _, cx| {
                        on_toggle(
                            RowAction::Toggle {
                                row_id: toggle_key.clone(),
                            },
                            cx,
                        );
                    })
            })
            .child(
                div()
                    .size(px(8.))
                    .rounded(px(2.))
                    .bg(color)
                    .when(hidden, |d| d.opacity(0.35)),
            )
            .child(
                div()
                    .text_size(zpx(12.))
                    .font_weight(gpui::FontWeight::NORMAL)
                    .when(hidden, |d| d.opacity(0.45))
                    .child(series.name.clone()),
            )
    });

    let show_legend = chart.series.len() > 1;
    let legend_row = show_legend.then(|| {
        div()
            .px(zpx(10.))
            .pt(zpx(2.))
            .pb(zpx(6.))
            .flex()
            .flex_wrap()
            .gap_2()
            .children(legend)
    });

    let chart_clone = chart.clone();
    let row_id_clone = row_id.clone();
    let enter_at = item.enter;
    let reduced = rc.reduced;
    let needs_top_gap = headline_row.is_none() && !show_legend;
    let content = if data_view {
        let mut table = div()
            .w_full()
            .px_4()
            .pt(zpx(8.))
            .pb(zpx(12.))
            .flex()
            .flex_col()
            .gap(zpx(2.));
        let mut head = div()
            .w_full()
            .pb(zpx(5.))
            .border_b_1()
            .border_color(c(t.border))
            .flex()
            .items_center()
            .gap(zpx(12.))
            .t_caption()
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(c(t.text_muted))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(if chart.x.is_empty() {
                        "Item".to_string()
                    } else {
                        chart.x.clone()
                    }),
            );
        for s in &chart.series {
            head = head.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_right()
                    .child(s.name.clone()),
            );
        }
        table = table.child(head);
        for (ix, lbl) in chart.labels.iter().enumerate() {
            let mut row = div()
                .w_full()
                .py(zpx(4.))
                .when(ix + 1 < chart.labels.len(), |d| {
                    d.border_b_1().border_color(c(t.border).opacity(0.45))
                })
                .flex()
                .items_center()
                .gap(zpx(12.))
                .t_small()
                .tabular_figures()
                .child(div().flex_1().min_w_0().truncate().text_color(c(t.text)).child(lbl.clone()));
            for s in &chart.series {
                let cell = s
                    .values
                    .get(ix)
                    .copied()
                    .flatten()
                    .map(|v| chart.format_value(v))
                    .unwrap_or_else(|| "—".to_string());
                let is_missing = s.values.get(ix).copied().flatten().is_none();
                row = row.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_right()
                        .text_color(c(if is_missing { t.text_faint } else { t.text_muted }))
                        .child(cell),
                );
            }
            table = table.child(row);
        }
        if let Some(ref r) = chart.reference {
            let lbl = r.label.as_deref().unwrap_or("Reference");
            table = table.child(
                div()
                    .pt(zpx(6.))
                    .t_caption()
                    .tabular_figures()
                    .text_color(c(t.warning))
                    .child(format!("{lbl}: {}", chart.format_value(r.value))),
            );
        }
        div()
            .flex()
            .flex_col()
            .children(headline_row)
            .child(table)
    } else {
        div()
            .flex()
            .flex_col()
            .children(headline_row)
            .children(legend_row)
            .child(
                div().when(needs_top_gap, |d| d.pt(zpx(6.))).child(
                    gpui::canvas(
                        |bounds, window, _| {
                            window.insert_hitbox(bounds, gpui::HitboxBehavior::Normal)
                        },
                        move |bounds, hitbox, window, cx| {
                            paint_chart(
                                &chart_clone,
                                &row_id_clone,
                                menu_open,
                                enter_at,
                                bounds,
                                &hitbox,
                                &active_series,
                                reduced,
                                t,
                                window,
                                cx,
                            )
                        },
                    )
                    .w_full()
                    .h(px(crate::chart::HEIGHT)),
                ),
            )
    };

    div()
        .id(ElementId::Name(format!("chart-card-{row_id}").into()))
        .relative()
        .hover_probe(group)
        .w_full()
        .rounded(crate::style::r_lg())
        .bg(c(t.floating))
        .border_1()
        .border_color(c(t.border))
        .overflow_hidden()
        .flex()
        .flex_col()
        .child(header_bar)
        .child(content)
}

/// Shared "Recommended" pill for choice rows and comparison columns.
fn recommended_pill(id: String, reduced: bool, t: Tokens) -> gpui::AnyElement {
    crate::motion::settle(
        div()
            .flex_none()
            .h(zpx(20.))
            .px(zpx(8.))
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .bg(c(t.accent))
            .text_color(c(t.text_on_accent))
            .text_size(zpx(11.))
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .child("Recommended"),
        id,
        reduced,
    )
}

/// Choice buttons as a card: a header, then one row per option with its
/// number, label, a "Recommended" pill, and an arrow that lights on hover.
/// The latest card waits until the turn finishes before accepting a click.
fn render_choices(
    item: &TranscriptRowItem,
    choices: &crate::choices::Choices,
    rc: &RowContext,
) -> gpui::Div {
    let t = rc.tokens;
    use crate::choices::ChoiceState;

    let state = ChoiceState::for_message(rc.choice_turn.as_ref(), &item.message_id);
    let live = state == ChoiceState::Ready;
    let (icon, label) = match state {
        ChoiceState::Pending => (Icon::Spinner, "Waiting for agent"),
        ChoiceState::Ready => (Icon::PointerClick, "Pick one"),
        ChoiceState::Closed if rc.bot_theme.is_some() || rc.bot_messages.contains_key(&item.message_id) =>
            (Icon::Minus, "Closed"),
        ChoiceState::Closed => (Icon::Check, "Answered"),
    };
    let header = div()
        .h(zpx(CHOICE_HEADER_H))
        .px_3()
        .flex()
        .items_center()
        .gap_1p5()
        .border_b_1()
        .border_color(c(t.border).opacity(0.65))
        .text_size(zpx(11.5))
        .text_color(c(t.text_muted))
        .child(icon.el(zpx(12.)))
        .child(label)
        .when(live, |d| {
            d.child(
                div()
                    .text_color(c(t.text_faint))
                    .child("· click or press 1–6"),
            )
        });
    let teammate_message = (rc.bot_theme.is_some() || rc.bot_messages.contains_key(&item.message_id))
        .then(|| item.message_id.clone());
    let card_message = teammate_message.clone();
    let card_options = choices.options.clone();
    let card_on_action = rc.on_action.clone();
    let rows = choices.options.iter().enumerate().map(|(ix, label)| {
        let click_message = teammate_message.clone();
        let key_message = teammate_message.clone();
        let recommended = choices.recommended == Some(ix);
        let group = SharedString::from(format!("choice-{}-{ix}", item.row_id()));
        let (text, key_text, on_action, key_action) = (
            label.clone(),
            label.clone(),
            rc.on_action.clone(),
            rc.on_action.clone(),
        );
        let badge = div()
            .flex_none()
            .size(zpx(20.))
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .tabular_figures()
            .text_size(zpx(11.))
            .when(recommended, |d| {
                d.bg(c(t.accent)).text_color(c(t.text_on_accent))
            })
            .when(!recommended, |d| {
                d.border_1()
                    .border_color(c(t.border))
                    .text_color(c(t.text_muted))
            })
            .child((ix + 1).to_string());
        let row = div()
            .id(ElementId::Name(group.clone()))
            .group(group.clone())
            .min_h(zpx(CHOICE_ROW_H))
            .px_3()
            .py(zpx(8.))
            .flex()
            .items_center()
            .gap_3()
            .when(ix > 0, |d| {
                d.border_t_1().border_color(c(t.border).opacity(0.65))
            })
            .when(live, |d| {
                d.role(gpui::Role::Button)
                    .focusable()
                    .tab_stop(true)
                    .aria_label(label.clone())
                    .hover_fade(c(t.hover), Some(c(t.selected)))
                    .focus_visible(|s| s.bg(c(t.selected)))
            })
            .child(badge)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(zpx(13.5))
                    .line_height(zpx(19.))
                    .text_color(c(t.text))
                    .child(label.clone()),
            )
            .when(recommended, |d| {
                d.child(recommended_pill(
                    format!("choice-rec-{}-{ix}", item.row_id()),
                    rc.reduced,
                    t,
                ))
            })
            .when(live, |d| {
                d.cursor_pointer()
                    .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                    .on_click(move |_, _, cx| {
                        on_action(RowAction::Choose { teammate_message: click_message.clone(), text: text.clone() }, cx)
                    })
                    .on_key_down(move |ev, _, cx| {
                        if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                            key_action(RowAction::Choose { teammate_message: key_message.clone(), text: key_text.clone() }, cx);
                            cx.stop_propagation();
                        }
                    })
                    .child(
                        div()
                            .flex_none()
                            .text_color(c(t.text_faint))
                            .group_hover(group, |s| s.text_color(c(t.text)))
                            .child(Icon::Forward.el(zpx(13.))),
                    )
            });
        crate::motion::stagger_in(
            row,
            format!("choice-{}-{ix}", item.row_id()),
            ix,
            rc.reduced,
        )
    });
    div().w_full().when(rc.dm_gutter.is_none(), |d| d.py_1()).child(
        div()
            .id(ElementId::Name(
                format!("choices-card-{}", item.row_id()).into(),
            ))
            .w_full()
            .rounded(crate::style::r_lg())
            .border_1()
            .border_color(c(t.border))
            .bg(c(t.floating))
            .overflow_hidden()
            .when(!live, |d| d.opacity(0.6))
            .when(live, |d| {
                d.on_key_down(move |ev, _, cx| {
                    let k = ev.keystroke.key.as_str();
                    if k.len() == 1
                        && let Some(digit) = k.bytes().next().and_then(|b| b.checked_sub(b'1'))
                        && let Some(opt) = card_options.get(digit as usize)
                    {
                        card_on_action(RowAction::Choose { teammate_message: card_message.clone(), text: opt.clone() }, cx);
                        cx.stop_propagation();
                    }
                })
            })
            .child(header)
            .children(rows),
    )
}

/// A test run as a card: a status badge and headline with the command,
/// a bar split into passed, failed and skipped, the counts, then the
/// failing tests' names.
fn render_tests(
    item: &TranscriptRowItem,
    run: &crate::test_run::TestRun,
    rc: &RowContext,
) -> gpui::Div {
    div()
        .w_full()
        .when(rc.dm_gutter.is_none(), |d| d.py_1())
        .flex()
        .flex_col()
        .gap(zpx(if rc.dm_gutter.is_some() { 8. } else { 6. }))
        .child(render_tests_card(item, run, rc))
        .child(
            div()
                .t_caption()
                .text_color(c(rc.tokens.text_faint))
                .child("Agent-reported test counts — not independently verified by Keel."),
        )
}

fn render_tests_card(
    item: &TranscriptRowItem,
    run: &crate::test_run::TestRun,
    rc: &RowContext,
) -> gpui::Div {
    let t = rc.tokens;
    let (mark, status) = if run.failed > 0 {
        (Icon::Alert, c(t.danger))
    } else if run.passed > 0 {
        (Icon::Check, c(t.success))
    } else {
        (Icon::Minus, c(t.text_muted))
    };
    let count = |n: u64, label: &'static str, color: Hsla| {
        div()
            .flex()
            .items_center()
            .gap_1()
            .child(div().size(px(6.)).rounded_full().bg(color))
            .child(format!("{n} {label}"))
    };
    let summary = div()
        .px_3()
        .pt(px(10.))
        .pb(px(10.))
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(crate::motion::settle(
                    div()
                        .flex_none()
                        .size(zpx(20.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .bg(status.opacity(0.15))
                        .text_color(status)
                        .child(mark.el(zpx(11.))),
                    format!("tests-mark-{}", item.row_id()),
                    rc.reduced,
                ))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .tabular_figures()
                        .text_size(zpx(13.5))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(c(t.text))
                        .child(run.headline()),
                )
                .when(!run.command.is_empty(), |d| {
                    d.child(
                        div()
                            .flex_none()
                            .max_w(relative(0.45))
                            .truncate()
                            .font_family(MONO)
                            .text_size(zpx(11.5))
                            .text_color(c(t.text_faint))
                            .child(run.command.clone()),
                    )
                }),
        )
        .child(test_bar(run, t, rc.reduced))
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap_x(zpx(12.))
                .gap_y(zpx(4.))
                .tabular_figures()
                .text_size(zpx(11.5))
                .text_color(c(t.text_muted))
                .child(count(run.passed, "passed", c(t.success)))
                .when(run.failed > 0, |d| {
                    d.child(count(run.failed, "failed", c(t.danger)))
                })
                .when(run.skipped > 0, |d| {
                    d.child(count(run.skipped, "skipped", c(t.text_faint)))
                })
                .when(run.not_run > 0, |d| {
                    d.child(count(run.not_run, "not run", c(t.warning)))
                }),
        );
    let failures = (!run.failures.is_empty()).then(|| {
        const CAP: usize = 6;
        let fails_key = format!("{}~fails", item.row_id());
        let show_all = rc.open_lines.get(&fails_key).copied().unwrap_or(false);
        let extra = run.failures.len().saturating_sub(CAP);
        let visible = if show_all || extra == 0 {
            &run.failures[..]
        } else {
            &run.failures[..CAP]
        };
        let mut block = div()
            .border_t_1()
            .border_color(c(t.border).opacity(0.65))
            .px_3()
            .py(px(6.))
            .flex()
            .flex_col()
            .children(visible.iter().enumerate().map(|(ix, name)| {
                let full_name = name.clone();
                let row = div()
                    .id(ElementId::Name(
                        format!("test-fail-tip-{}-{ix}", item.row_id()).into(),
                    ))
                    .h(px(22.))
                    .flex()
                    .items_center()
                    .gap_2()
                    .keel_tooltip(move |_, cx| {
                        cx.new(|_| crate::view::tooltip::Tip::new(full_name.clone(), t)).into()
                    })
                    .child(
                        div()
                            .flex_none()
                            .size(px(5.))
                            .rounded_full()
                            .bg(c(t.danger)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(MONO)
                            .text_size(zpx(12.))
                            .text_color(c(t.text_muted))
                            .child(name.clone()),
                    );
                crate::motion::stagger_in(
                    row,
                    format!("test-fail-{}-{ix}", item.row_id()),
                    ix,
                    rc.reduced,
                )
            }));
        if extra > 0 {
            let on_toggle = rc.on_action.clone();
            let next = if show_all {
                format!("{fails_key}=0")
            } else {
                format!("{fails_key}=1")
            };
            let label = if show_all {
                "Show fewer failures".to_string()
            } else {
                format!("Show all {} failures", run.failures.len())
            };
            block = block.child(
                div()
                    .id(ElementId::Name(
                        format!("test-fails-toggle-{}", item.row_id()).into(),
                    ))
                    .role(gpui::Role::Button)
                    .focusable()
                    .tab_stop(true)
                    .h(zpx(24.))
                    .mt(zpx(2.))
                    .flex()
                    .items_center()
                    .gap(zpx(5.))
                    .text_size(zpx(11.5))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(c(t.text_muted))
                    .cursor_pointer()
                    .hover(|s| s.text_color(c(t.text)))
                    .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                    .on_click(move |_, _, cx| {
                        on_toggle(
                            RowAction::Toggle {
                                row_id: next.clone(),
                            },
                            cx,
                        );
                    })
                    .child(if show_all {
                        Icon::ChevronDown.el(zpx(11.))
                    } else {
                        Icon::ChevronDown.el(zpx(11.)).with_transformation(
                            gpui::Transformation::rotate(gpui::radians(
                                -std::f32::consts::FRAC_PI_2,
                            )),
                        )
                    })
                    .child(label),
            );
        }
        block
    });
    div()
        .w_full()
        .rounded(crate::style::r_lg())
        .border_1()
        .border_color(c(t.border))
        .bg(c(t.floating))
        .overflow_hidden()
        .child(summary)
        .children(failures)
}

/// The pass/fail bar. Static: growing its width would reflow the card, and
/// this gpui has no clip-path to reveal it in place.
fn test_bar(run: &crate::test_run::TestRun, t: Tokens, _reduced: bool) -> gpui::Div {
    let total = run.total().max(1) as f32;
    let segment = |n: u64, color: Hsla| {
        (n > 0).then(|| div().h_full().w(relative(n as f32 / total)).bg(color))
    };
    div()
        .w_full()
        .h(px(6.))
        .flex()
        .rounded_full()
        .overflow_hidden()
        .bg(c(t.border))
        .children(segment(run.passed, c(t.success)))
        .children(segment(run.failed, c(t.danger)))
        .children(segment(run.not_run, c(t.warning)))
        .children(segment(run.skipped, c(t.text_faint)))
}

/// A merge request as a singular sleek card: single status-tinted MR icon,
/// truncated title (full text on hover), hover-revealed icon controls
/// (Details tooltip, Refresh, Open), and a compact metadata line with the
/// MR status pill, `!iid`, and `source → target` branches.
fn render_mr_card(
    item: &TranscriptRowItem,
    card: &crate::mr_card::MrCard,
    message_id: &str,
    part_id: &str,
    rc: &RowContext,
) -> gpui::Div {
    use crate::mr::MrStatus;
    let t = rc.tokens;
    let snap = &card.snap;
    let row_id = item.row_id().to_string();
    let group = format!("mr-card-{row_id}");
    let fetch_state = rc.mr_fetches.get(&row_id);
    let refreshing = matches!(fetch_state, Some(CardFetchUi::Refreshing));
    let card_error = match fetch_state {
        Some(CardFetchUi::Failed(err)) => Some(err.clone()),
        _ => None,
    };
    let status = snap.status();
    let tint = if status == MrStatus::Unknown {
        c(t.text_muted)
    } else {
        c(crate::mr::status_color(Some(status), t))
    };
    let merge = rc.merges.get(&row_id).cloned();
    let status_label = if refreshing && !snap.is_loaded() {
        "Loading…".to_string()
    } else {
        snap.status_text()
    };
    let status_dot = if snap.draft {
        div()
            .flex_none()
            .size(px(6.))
            .rounded_full()
            .border_1()
            .border_color(tint)
    } else {
        div().flex_none().size(px(6.)).rounded_full().bg(tint)
    };
    let status_pill = div()
        .flex_none()
        .h(zpx(20.))
        .px_2()
        .flex()
        .items_center()
        .gap_1p5()
        .rounded_full()
        .bg(tint.opacity(0.12))
        .text_size(zpx(11.5))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(tint)
        .child(status_dot)
        .child(status_label);
    let branch_pill = |id_suffix: &str, name: String, max_w_px: f32| {
        let tip = name.clone();
        div()
            .id(ElementId::Name(format!("mr-{id_suffix}-{row_id}").into()))
            .min_w_0()
            .max_w(zpx(max_w_px))
            .truncate()
            .px_1p5()
            .py(px(2.))
            .rounded(crate::style::r_sm())
            .border_1()
            .border_color(c(t.border).opacity(0.6))
            .bg(c(t.surface).opacity(0.75))
            .text_size(zpx(11.5))
            .line_height(zpx(14.))
            .text_color(c(t.text_muted))
            .keel_tooltip(move |_, cx| cx.new(|_| crate::view::Tip::new(tip.clone(), t)).into())
            .child(name)
    };
    let branches = (!snap.source_branch.is_empty()).then(|| {
        div()
            .min_w_0()
            .flex()
            .items_center()
            .gap_1()
            .child(branch_pill("src", snap.source_branch.clone(), 260.))
            .child(
                div()
                    .flex_none()
                    .text_size(zpx(11.))
                    .text_color(c(t.text_faint))
                    .child("→"),
            )
            .child(branch_pill("dst", snap.target_branch.clone(), 150.))
    });
    let icon_ctrl = |id: String, muted: bool| {
        div()
            .id(ElementId::Name(id.into()))
            .flex_none()
            .size(zpx(24.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(crate::style::r_md())
            .border_1()
            .border_color(gpui::transparent_black())
            .text_color(c(if muted { t.text_faint } else { t.text_muted }))
    };
    let interactive_ctrl = |d: gpui::Stateful<gpui::Div>| {
        d.cursor_pointer()
            .hover(|s| s.text_color(c(t.text)))
            .hover_fade(c(t.hover), Some(c(t.selected)))
            .focusable()
            .tab_stop(true)
            .focus_visible(|s| s.opacity(1.).border_color(c(t.accent)))
    };
    let open = {
        let (url, on_action) = (card.url(), rc.on_action.clone());
        interactive_ctrl(icon_ctrl(format!("mr-open-{row_id}"), false))
            .aria_label("Open merge request")
            .keel_tooltip(move |_, cx| {
                cx.new(|_| crate::view::Tip::new("Open on GitLab", t))
                    .into()
            })
            .on_click(move |_, _, cx| on_action(RowAction::OpenUrl { url: url.clone() }, cx))
            .child(Icon::External.el(zpx(12.)))
    };
    let refresh_btn = {
        let (on_action, r_id, msg_id, p_id) = (
            rc.on_action.clone(),
            row_id.clone(),
            message_id.to_string(),
            part_id.to_string(),
        );
        icon_ctrl(format!("mr-refresh-{row_id}"), refreshing)
            .aria_label("Refresh merge request")
            .when(!refreshing, |d| {
                interactive_ctrl(d).on_click(move |_, _, cx| {
                    on_action(
                        RowAction::RefreshMr {
                            row_id: r_id.clone(),
                            message_id: msg_id.clone(),
                            part_id: p_id.clone(),
                        },
                        cx,
                    )
                })
            })
            .keel_tooltip(move |_, cx| {
                cx.new(|_| crate::view::Tip::new("Refresh MR from GitLab", t))
                    .into()
            })
            .child(if refreshing {
                Icon::Spinner.el(zpx(12.))
            } else {
                Icon::Reload.el(zpx(12.))
            })
    };
    let rows = mr_detail_rows(card, status, t);
    let spoken = format!(
        "Merge request {}. {}",
        card.mr.label(),
        rows.iter()
            .map(MrDetailRow::spoken)
            .collect::<Vec<_>>()
            .join(". ")
    );
    let details = {
        let heading: SharedString = card.mr.label().into();
        let tip_rows = rows.clone();
        interactive_ctrl(icon_ctrl(format!("mr-details-{row_id}"), false))
            .aria_label(spoken)
            .keel_tooltip(move |_, cx| {
                let (heading, rows) = (heading.clone(), tip_rows.clone());
                cx.new(|_| MrDetailsTip { heading, rows, t, entrance: crate::view::tooltip::Entrance::new() }).into()
            })
            .child(Icon::Info.el(zpx(13.)))
    };
    let badge = if snap.draft {
        div()
            .flex_none()
            .size(zpx(20.))
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .border_1()
            .border_color(tint.opacity(0.65))
            .text_color(tint)
            .child(Icon::GitLab.el(zpx(11.)))
    } else {
        div()
            .flex_none()
            .size(zpx(20.))
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .bg(tint.opacity(0.14))
            .text_color(tint)
            .child(Icon::GitLab.el(zpx(11.)))
    };
    let title_el = if !snap.title.is_empty() {
        let full = snap.title.clone();
        div()
            .id(ElementId::Name(format!("mr-title-{row_id}").into()))
            .flex_1()
            .min_w_0()
            .truncate()
            .text_size(zpx(14.))
            .line_height(zpx(19.))
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .text_color(c(t.text))
            .keel_tooltip(move |_, cx| cx.new(|_| crate::view::Tip::new(full.clone(), t)).into())
            .child(snap.title.clone())
            .into_any_element()
    } else if refreshing {
        div()
            .flex_1()
            .min_w_0()
            .truncate()
            .text_size(zpx(13.))
            .text_color(c(t.text_faint))
            .child("Fetching merge request details…")
            .into_any_element()
    } else {
        div()
            .flex_1()
            .min_w_0()
            .truncate()
            .text_size(zpx(13.))
            .text_color(c(t.text_muted))
            .child(card.mr.project.clone())
            .into_any_element()
    };
    let controls = reveal_on_hover_curved(
        format!("mr-reveal-controls-{row_id}"),
        group.clone(),
        if refreshing { 1. } else { 0. },
        1.,
        std::time::Duration::from_millis(160),
        std::time::Duration::from_millis(110),
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap_0p5()
            .child(details)
            .child(refresh_btn)
            .child(open),
    )
    .with_offset(4., 0.);
    let top_row = div()
        .min_h(zpx(24.))
        .flex()
        .items_center()
        .gap_2()
        .min_w_0()
        .child(badge)
        .child(title_el)
        .child(controls);
    let meta_row = div()
        .min_h(zpx(20.))
        .pl(zpx(28.))
        .flex()
        .items_center()
        .gap_2()
        .min_w_0()
        .child(status_pill)
        .child(
            div()
                .flex_none()
                .text_size(zpx(11.5))
                .text_color(c(t.text_faint))
                .child(card.mr.label()),
        )
        .children(branches);
    let main_body = div()
        .px_3p5()
        .py(px(11.))
        .flex()
        .flex_col()
        .gap(px(7.))
        .child(top_row)
        .child(meta_row);
    let error_bar = card_error.map(|err| {
        let (on_action, r_id, msg_id, p_id) = (
            rc.on_action.clone(),
            row_id.clone(),
            message_id.to_string(),
            part_id.to_string(),
        );
        div()
            .border_t_1()
            .border_color(c(t.border).opacity(0.65))
            .px_3p5()
            .py(px(6.))
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .text_color(c(t.danger))
                    .child(Icon::Alert.el(zpx(12.))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(zpx(11.5))
                    .text_color(c(t.text_muted))
                    .child(err),
            )
            .child(
                div()
                    .id(ElementId::Name(format!("mr-retry-{row_id}").into()))
                    .role(gpui::Role::Button)
                    .focusable()
                    .tab_stop(true)
                    .aria_label("Retry fetching merge request")
                    .flex_none()
                    .px_2()
                    .h(zpx(22.))
                    .flex()
                    .items_center()
                    .rounded(crate::style::r_sm())
                    .text_size(zpx(11.5))
                    .text_color(c(t.accent))
                    .cursor_pointer()
                    .hover_fade(c(t.hover), Some(c(t.selected)))
                    .on_click(move |_, _, cx| {
                        on_action(
                            RowAction::RefreshMr {
                                row_id: r_id.clone(),
                                message_id: msg_id.clone(),
                                part_id: p_id.clone(),
                            },
                            cx,
                        )
                    })
                    .child("Retry"),
            )
    });
    let can_merge = mr_can_merge(card);
    let merge_btn_el = can_merge.then(|| {
        let on_action = rc.on_action.clone();
        let (label, icon, busy) = match &merge {
            Some(MergeUi::Armed) => ("Click again to merge".to_string(), Icon::Check, false),
            Some(MergeUi::Merging) => ("Merging…".to_string(), Icon::Spinner, true),
            _ => (format!("Merge {}", card.mr.label()), Icon::GitLab, false),
        };
        let armed = matches!(merge, Some(MergeUi::Armed));
        let (row, message_id, part_id) =
            (row_id.clone(), message_id.to_string(), part_id.to_string());
        let merge_btn = div()
            .id(ElementId::Name(format!("mr-merge-{row_id}").into()))
            .role(gpui::Role::Button)
            .focusable()
            .tab_stop(!busy)
            .aria_label(label.clone())
            .flex_none()
            .h(zpx(26.))
            .px_3()
            .flex()
            .items_center()
            .gap_1p5()
            .rounded(crate::style::r_md())
            .text_size(zpx(12.))
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(c(t.text_on_accent))
            .bg(c(if armed { t.success } else { t.accent }))
            .when(busy, |d| d.opacity(0.7))
            .when(!busy, |d| {
                d.cursor_pointer()
                    .hover(move |s| s.opacity(0.9))
                    .active(move |s| s.opacity(crate::style::PRESS_OPACITY))
                    .on_click(move |_, _, cx| {
                        on_action(
                            RowAction::Merge {
                                row_id: row.clone(),
                                message_id: message_id.clone(),
                                part_id: part_id.clone(),
                            },
                            cx,
                        )
                    })
            })
            .child(icon.el(zpx(11.5)))
            .child(label);
        if armed {
            crate::motion::settle(merge_btn, format!("mr-armed-{row_id}"), rc.reduced)
        } else {
            merge_btn.into_any_element()
        }
    });
    let merge_err = match &merge {
        Some(MergeUi::Failed(why)) => Some(why.clone()),
        _ => None,
    };
    let foot = (can_merge || merge_err.is_some()).then(|| {
        let left = if let Some(err) = merge_err {
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(zpx(11.5))
                .text_color(c(t.danger))
                .child(err)
                .into_any_element()
        } else {
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(zpx(11.5))
                .text_color(c(t.text_faint))
                .child(format!(
                    "Keel checks {} on GitLab again before merging",
                    card.mr.label()
                ))
                .into_any_element()
        };
        div()
            .border_t_1()
            .border_color(c(t.border).opacity(0.65))
            .bg(c(t.surface).opacity(0.55))
            .px_3p5()
            .py(px(7.))
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .child(left)
            .children(merge_btn_el)
    });
    let card_el = div()
        .id(ElementId::Name(format!("mr-card-{row_id}").into()))
        .w_full()
        .rounded(crate::style::r_lg())
        .border_1()
        .border_color(c(t.border))
        .bg(c(t.floating))
        .overflow_hidden()
        .hover_probe(group)
        .child(main_body)
        .children(error_bar)
        .children(foot);
    div().w_full().when(rc.dm_gutter.is_none(), |d| d.py_1()).child(card_el)
}

/// Whether an MR card shows its Merge footer: Merge is offered and the MR is
/// still open. The height estimator uses the same rule.
fn mr_can_merge(card: &crate::mr_card::MrCard) -> bool {
    use crate::mr::MrStatus;
    let status = card.snap.status();
    card.offer_merge
        && !status.is_done()
        && status != MrStatus::Failed
        && status != MrStatus::Unknown
}

/// One line of the Details tooltip.
#[derive(Clone)]
struct MrDetailRow {
    label: &'static str,
    /// A colored dot before the value: the state and CI.
    dot: Option<u32>,
    /// The value as spans; `None` takes the default text color.
    value: Vec<(SharedString, Option<u32>)>,
    /// The change bar's five cells: green for additions, red for deletions.
    bar: Option<[u32; 5]>,
    /// A faint line under the value, such as the exact time under a relative one.
    note: Option<SharedString>,
}

impl MrDetailRow {
    fn text(label: &'static str, value: impl Into<SharedString>) -> Self {
        Self {
            label,
            dot: None,
            value: vec![(value.into(), None)],
            bar: None,
            note: None,
        }
    }

    /// The row as one phrase, for assistive tech.
    fn spoken(&self) -> String {
        let value = self
            .value
            .iter()
            .map(|(text, _)| text.to_string())
            .collect::<Vec<_>>()
            .join(" ");
        match &self.note {
            Some(note) => format!("{}: {value}, {note}", self.label),
            None => format!("{}: {value}", self.label),
        }
    }
}

/// The Details tooltip's rows: CI, change stats, times, and the project.
/// MR status lives on the main card itself.
fn mr_detail_rows(
    card: &crate::mr_card::MrCard,
    status: crate::mr::MrStatus,
    t: Tokens,
) -> Vec<MrDetailRow> {
    use crate::mr::{MrStatus, ago_iso, format_local_iso};
    let snap = &card.snap;
    let mut rows = Vec::new();
    if !snap.pipeline.is_empty() {
        let (word, color) = match snap.pipeline.as_str() {
            "success" => ("Passed".to_string(), t.success),
            "failed" => ("Failed".to_string(), t.danger),
            "running"
            | "pending"
            | "created"
            | "preparing"
            | "waiting_for_resource"
            | "scheduled" => ("Running".to_string(), t.warning),
            "canceled" => ("Canceled".to_string(), t.text_faint),
            "skipped" => ("Skipped".to_string(), t.text_faint),
            other => (other.to_string(), t.text_faint),
        };
        rows.push(MrDetailRow {
            label: "CI",
            dot: Some(color),
            value: vec![(word.into(), None)],
            bar: None,
            note: None,
        });
    }
    let (adds, dels) = (snap.additions, snap.deletions);
    let files = snap.files_changed.map(|n| {
        if n == 1 {
            "1 file".to_string()
        } else {
            format!("{n} files")
        }
    });
    if files.is_some() || adds.is_some() || dels.is_some() {
        let mut value: Vec<(SharedString, Option<u32>)> = Vec::new();
        if let Some(files) = files {
            value.push((files.into(), None));
        }
        if let Some(a) = adds {
            value.push((format!("+{a}").into(), Some(t.success)));
        }
        if let Some(d) = dels {
            value.push((format!("-{d}").into(), Some(t.danger)));
        }
        rows.push(MrDetailRow {
            label: "Changes",
            dot: None,
            value,
            bar: adds.zip(dels).and_then(|(a, d)| diff_bar_cells(a, d, t)),
            note: None,
        });
    }
    let time_row = |label: &'static str, iso: &str| -> Option<MrDetailRow> {
        let ago = ago_iso(iso)?;
        Some(MrDetailRow {
            label,
            dot: None,
            value: vec![(ago.into(), None)],
            bar: None,
            note: format_local_iso(iso).map(SharedString::from),
        })
    };
    rows.extend(time_row("Opened", &snap.created_at));
    match status {
        MrStatus::Merged => rows.extend(time_row("Merged", &snap.merged_at)),
        MrStatus::Closed => rows.extend(time_row("Closed", &snap.closed_at)),
        _ if !snap.updated_at.is_empty() && snap.updated_at != snap.created_at => {
            rows.extend(time_row("Updated", &snap.updated_at))
        }
        _ => {}
    }
    rows.push(MrDetailRow::text("Project", card.mr.project.clone()));
    rows
}

/// The change bar's five cells: green for the share of additions, red for the
/// rest. `None` when the MR changes nothing.
fn diff_bar_cells(add: u64, del: u64, t: Tokens) -> Option<[u32; 5]> {
    let total = add + del;
    if total == 0 {
        return None;
    }
    let mut green = ((add as f32 / total as f32) * 5.0).round() as usize;
    if add > 0 && green == 0 {
        green = 1;
    }
    if del > 0 && green == 5 {
        green = 4;
    }
    Some(std::array::from_fn(|i| {
        if i < green { t.success } else { t.danger }
    }))
}

/// The MR card's Details tooltip: the MR's label, then one line per row of
/// [`mr_detail_rows`]. Labels share a column; values are colored spans.
struct MrDetailsTip {
    heading: SharedString,
    rows: Vec<MrDetailRow>,
    t: Tokens,
    entrance: crate::view::tooltip::Entrance,
}

impl Render for MrDetailsTip {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let t = self.t;
        let body = crate::view::tooltip::surface(t)
            .w(zpx(328.))
            .min_w_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .gap(zpx(6.))
            .px(zpx(12.))
            .py(zpx(10.))
            .text_size(zpx(12.))
            .line_height(zpx(16.))
            .text_color(c(t.text))
            .child(
                div()
                    .pb(zpx(6.))
                    .border_b_1()
                    .border_color(c(t.border).opacity(0.55))
                    .font_family(crate::style::SANS)
                    .text_size(zpx(11.5))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(c(t.text_muted))
                    .child(self.heading.clone()),
            )
            .children(self.rows.iter().map(|row| {
                let single_text = row.dot.is_none() && row.bar.is_none() && row.value.len() == 1;
                let value =
                    if single_text {
                        let (text, color) = &row.value[0];
                        if row.label == "Project" {
                            let wrapped: SharedString = text.replace('/', "/\u{200b}").into();
                            div()
                                .min_w_0()
                                .whitespace_normal()
                                .text_size(zpx(11.5))
                                .line_height(zpx(15.))
                                .text_color(c(t.text_muted))
                                .child(wrapped)
                                .into_any_element()
                        } else {
                            div()
                                .min_w_0()
                                .truncate()
                                .text_color(c((*color).unwrap_or(t.text)))
                                .child(text.clone())
                                .into_any_element()
                        }
                    } else {
                        div()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .children(row.dot.map(|dot| {
                                div().flex_none().size(px(6.)).rounded_full().bg(c(dot))
                            }))
                            .children(row.value.iter().map(|(text, color)| {
                                div()
                                    .flex_none()
                                    .text_color(c((*color).unwrap_or(t.text)))
                                    .child(text.clone())
                            }))
                            .children(row.bar.map(|cells| {
                                div()
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .gap(px(2.))
                                    .children(cells.into_iter().map(|cell| {
                                        div().size(px(5.)).rounded(px(1.5)).bg(c(cell))
                                    }))
                            }))
                            .into_any_element()
                    };
                div()
                    .min_w_0()
                    .flex()
                    .items_start()
                    .gap_2p5()
                    .child(
                        div()
                            .flex_none()
                            .w(zpx(54.))
                            .text_size(zpx(11.5))
                            .line_height(zpx(16.))
                            .text_color(c(t.text_faint))
                            .child(row.label),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(zpx(1.))
                            .child(value)
                            .children(row.note.clone().map(|note| {
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(zpx(11.))
                                    .line_height(zpx(14.))
                                    .text_color(c(t.text_faint))
                                    .child(note)
                            })),
                    )
            }));
        crate::view::tooltip::enter(body, &self.entrance, window)
    }
}

/// Before → after figures as a row of tiles: the label, the new value large,
/// then the change (green when it went the better way, red when worse) and
/// the old value.
/// Numbered steps. Done steps stay readable, the current one is the filled
/// badge, and later ones fade. Rows cascade in; the current badge settles
/// with a small scale so the eye lands on it.
fn render_steps(
    item: &TranscriptRowItem,
    steps: &crate::steps::Steps,
    rc: &RowContext,
) -> gpui::Div {
    let t = rc.tokens;
    let is_guide = steps.kind == crate::steps::StepKind::Guide;
    let done = steps.done();
    let header = div()
        .h(zpx(CHOICE_HEADER_H))
        .px_3()
        .flex()
        .items_center()
        .gap_1p5()
        .border_b_1()
        .border_color(c(t.border).opacity(0.65))
        .text_size(zpx(11.5))
        .tabular_figures()
        .text_color(c(t.text_muted))
        .child(if is_guide {
            Icon::BookOpen.el(zpx(12.))
        } else {
            Icon::ListChecks.el(zpx(12.))
        })
        .child(if is_guide {
            format!("Guide · {} steps", steps.items.len())
        } else {
            format!("{done} of {}", steps.items.len())
        });
    let rows = steps.items.iter().enumerate().map(|(ix, label)| {
        let state = if is_guide {
            "guide"
        } else if steps.current == Some(ix) {
            "now"
        } else if ix < done {
            "done"
        } else {
            "later"
        };
        let badge = div()
            .flex_none()
            .size(zpx(20.))
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .tabular_figures()
            .text_size(zpx(11.))
            .when(state == "now", |d| {
                d.bg(c(t.accent)).text_color(c(t.text_on_accent))
            })
            .when(state == "done", |d| {
                d.bg(c(t.success).opacity(0.15))
                    .text_color(c(t.success))
                    .child(Icon::Check.el(zpx(11.)))
            })
            .when(state == "guide", |d| {
                d.border_1()
                    .border_color(c(t.border))
                    .text_color(c(t.text_muted))
                    .child((ix + 1).to_string())
            })
            .when(state == "later", |d| {
                d.border_1()
                    .border_color(c(t.border))
                    .text_color(c(t.text_faint))
                    .child((ix + 1).to_string())
            });
        let badge = if state == "now" {
            crate::motion::settle(
                badge.child((ix + 1).to_string()),
                format!("step-now-{}-{ix}", item.row_id()),
                rc.reduced,
            )
        } else {
            badge.into_any_element()
        };
        let row = div()
            .min_h(zpx(CHOICE_ROW_H))
            .px_3()
            .py(zpx(8.))
            .flex()
            .items_center()
            .gap_3()
            .when(ix > 0, |d| {
                d.border_t_1().border_color(c(t.border).opacity(0.65))
            })
            .when(state == "later", |d| d.opacity(0.55))
            .child(badge)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(zpx(13.5))
                    .line_height(zpx(19.))
                    .text_color(c(if state == "later" {
                        t.text_muted
                    } else {
                        t.text
                    }))
                    .child(label.clone()),
            )
            .when(state == "now", |d| {
                d.child(
                    div()
                        .flex_none()
                        .text_size(zpx(11.))
                        .text_color(c(t.text_faint))
                        .child("now"),
                )
            });
        crate::motion::stagger_in(row, format!("step-{}-{ix}", item.row_id()), ix, rc.reduced)
    });
    div().w_full().when(rc.dm_gutter.is_none(), |d| d.py_1()).child(
        div()
            .w_full()
            .rounded(crate::style::r_lg())
            .border_1()
            .border_color(c(t.border))
            .bg(c(t.floating))
            .overflow_hidden()
            .child(header)
            .children(rows),
    )
}

/// One sentence. It rises a few pixels into place; a warning keeps its
/// color, and reduced motion is a fade only.
fn render_callout(
    item: &TranscriptRowItem,
    callout: &crate::callout::Callout,
    rc: &RowContext,
) -> gpui::Div {
    let t = rc.tokens;
    let is_warn = callout.kind == crate::callout::Kind::Warning;
    let (icon, tone) = match callout.kind {
        crate::callout::Kind::Warning => (Icon::Alert, t.warning),
        crate::callout::Kind::Note => (Icon::Info, t.text_muted),
    };
    let card = div()
        .w_full()
        .px_3()
        .py(px(10.))
        .flex()
        .flex_col()
        .gap_1()
        .rounded(crate::style::r_lg())
        .border_1()
        .border_color(if is_warn {
            c(t.warning).opacity(0.32)
        } else {
            c(t.border)
        })
        .bg(if is_warn {
            c(t.warning).opacity(0.06)
        } else {
            c(t.floating)
        })
        .child(
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .text_size(zpx(11.5))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(c(tone))
                .child(icon.el(zpx(12.)))
                .child(callout.label()),
        )
        .child(
            div()
                .text_size(zpx(13.5))
                .line_height(zpx(19.5))
                .text_color(c(t.text))
                .child(selectable(
                    format!("callout-select-{}", item.row_id()),
                    &callout.text,
                    0,
                    rc,
                    |s| s.into_any_element(),
                    gpui::StyledText::new(callout.text.clone()),
                )),
        );
    let has_card_motion = matches!(item.activity_paint, Some(ActivityPaint::Card(_)));
    div()
        .w_full()
        .when(rc.dm_gutter.is_none(), |d| d.py_1())
        .child(if has_card_motion {
            card.into_any_element()
        } else {
            crate::motion::appear(
                card,
                format!("callout-{}", item.row_id()),
                crate::motion::BASE,
                4.,
                rc.reduced,
            )
        })
}

/// Claims side by side in one unified split card: a quiet header bar,
/// hairline-divided columns, tonal step on the recommended option, and
/// wrapping claims that never clip.
fn render_compare(
    item: &TranscriptRowItem,
    columns: &[crate::compare::Column],
    rc: &RowContext,
) -> gpui::Div {
    let t = rc.tokens;
    let row_id = item.row_id();
    let stack = rc.column_w < 460.;
    let has_summary = columns.iter().any(|c| c.summary.is_some());
    let header = div()
        .h(zpx(COMPARE_HEAD_H))
        .px(zpx(14.))
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .border_b_1()
        .border_color(c(t.border).opacity(0.65))
        .child(
            div()
                .flex()
                .items_center()
                .gap(zpx(8.))
                .child(Icon::GitCompare.el(zpx(14.)).text_color(c(t.text_muted)))
                .child(
                    div()
                        .text_size(zpx(13.))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(c(t.text))
                        .child("Compare"),
                ),
        )
        .child(
            div()
                .flex_none()
                .font_features(gpui::FontFeatures(std::sync::Arc::new(vec![(
                    "tnum".into(),
                    1,
                )])))
                .text_size(zpx(12.))
                .text_color(c(t.text_faint))
                .child(format!("{} options", columns.len())),
        );

    let cols = columns.iter().enumerate().map(|(ix, col)| {
        let recommended = col.recommended;
        let points = col.points.iter().map(|point| {
            div()
                .w_full()
                .flex()
                .items_start()
                .gap(zpx(8.))
                .child(
                    div()
                        .flex_none()
                        .mt(zpx(if recommended { 6.5 } else { 7. }))
                        .size(zpx(if recommended { 5. } else { 4. }))
                        .rounded_full()
                        .bg(if recommended {
                            c(t.accent)
                        } else {
                            c(t.text_faint)
                        }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(zpx(12.5))
                        .line_height(zpx(18.))
                        .text_color(if recommended {
                            c(t.text)
                        } else {
                            c(t.text).opacity(0.86)
                        })
                        .child(point.clone()),
                )
        });

        let col_header = div()
            .w_full()
            .px(zpx(14.))
            .pt(zpx(12.))
            .pb(zpx(10.))
            .flex()
            .flex_col()
            .gap(zpx(3.))
            .border_b_1()
            .border_color(c(t.border).opacity(0.45))
            .when(recommended, |d| d.bg(c(t.accent).opacity(0.03)))
            .child(
                div()
                    .w_full()
                    .min_h(zpx(20.))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(zpx(6.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(zpx(13.5))
                            .line_height(zpx(18.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(c(t.text))
                            .child(col.title.clone()),
                    )
                    .when(recommended, |d| {
                        d.child(recommended_pill(
                            format!("compare-rec-{row_id}-{ix}"),
                            rc.reduced,
                            t,
                        ))
                    }),
            )
            .when_some(col.summary.as_ref(), |d, summary| {
                d.child(
                    div()
                        .w_full()
                        .text_size(zpx(12.))
                        .line_height(zpx(16.))
                        .text_color(c(t.text_muted))
                        .child(summary.clone()),
                )
            })
            .when(has_summary && !stack && col.summary.is_none(), |d| {
                d.child(div().h(zpx(16.)))
            });

        let col_body = div()
            .w_full()
            .px(zpx(14.))
            .py(zpx(12.))
            .flex()
            .flex_col()
            .gap(zpx(8.))
            .children(points);

        let col_content = crate::motion::stagger_in(
            div()
                .w_full()
                .flex()
                .flex_col()
                .child(col_header)
                .child(col_body),
            format!("compare-{row_id}-{ix}"),
            ix,
            rc.reduced,
        );

        div()
            .when(!stack, |d| d.flex_1())
            .when(stack, |d| d.w_full())
            .min_w_0()
            .flex()
            .flex_col()
            .when(ix > 0, |d| {
                if stack {
                    d.border_t_1().border_color(c(t.border).opacity(0.65))
                } else {
                    d.border_l_1().border_color(c(t.border).opacity(0.65))
                }
            })
            .when(recommended, |d| d.bg(c(t.accent).opacity(0.045)))
            .child(col_content)
    });

    let card = div()
        .w_full()
        .rounded(crate::style::r_lg())
        .border_1()
        .border_color(c(t.border))
        .bg(c(t.floating))
        .overflow_hidden()
        .child(header)
        .child(
            div()
                .w_full()
                .flex()
                .when(stack, |d| d.flex_col())
                .when(!stack, |d| d.flex_row().items_stretch())
                .children(cols),
        );

    div().w_full().when(rc.dm_gutter.is_none(), |d| d.py_1()).child(crate::motion::appear(
        card,
        format!("compare-card-{row_id}"),
        crate::motion::BASE,
        4.,
        rc.reduced,
    ))
}

/// A quiet row of deliverables. Individual chip widths come from the actual
/// label, with an ellipsis cap; the strip wraps as the transcript narrows.
fn render_design_frames(
    item: &TranscriptRowItem,
    tags: &[crate::frame_tag::FrameTag],
    rc: &RowContext,
) -> gpui::Div {
    use crate::frame_tag::{CHIP_GAP, CHIP_HEIGHT, STRIP_PAD_V};

    let column_w = rc.column_w.min(rc.prose_max_w);
    let width_limit = zpx(FrameTag::chip_width_limit(column_w));
    div()
        .w_full()
        .max_w(zpx(column_w.max(1.)))
        .min_w_0()
        .when(rc.dm_gutter.is_none(), |d| d.pt(zpx(STRIP_PAD_V - 1.)).pb(zpx(1.)))
        .flex()
        .flex_row()
        .flex_wrap()
        .gap(zpx(CHIP_GAP))
        .children(tags.iter().enumerate().map(|(ix, tag)| {
            let title = tag.title();
            // The ordinal disambiguates matching numeric IDs on different boards.
            let id = format!("{}#frame-{ix}-{}", item.row_id(), tag.reference().id);
            div().h(zpx(CHIP_HEIGHT)).flex().items_center().child(
                design_frame_chip(id, tag, title, width_limit, rc),
            )
        }))
}

const DOCUMENT_H: f32 = 68.;

fn render_document(
    item: &TranscriptRowItem,
    document: &crate::file_changes::Document,
    rc: &RowContext,
) -> gpui::Div {
    let t = rc.tokens;
    let path = std::path::Path::new(&document.path);
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let ext = path
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_uppercase();
    let html = document.kind == "HTML";
    let hint = if html {
        "Preview in right-side browser"
    } else {
        "Open in right sidebar"
    };
    // Fixed file-format inks pair with white lettering in both themes.
    let ink = match ext.as_str() {
        "PPTX" => 0xD94E26FF,
        "PDF" => 0xDA3845FF,
        "DOCX" | "DOC" => 0x2866CDFF,
        _ => 0x417783FF,
    };
    let mark = if html {
        div()
            .flex_none()
            .size(zpx(40.))
            .rounded(crate::style::r_lg())
            .bg(c(t.hover))
            .flex()
            .items_center()
            .justify_center()
            .child(Icon::Globe.el(zpx(24.)).text_color(c(t.text)))
    } else {
        div()
            .relative()
            .flex_none()
            .size(zpx(40.))
            .child(Icon::DocumentSheet.el(zpx(40.)).text_color(c(ink)))
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(zpx(19.))
                    .text_center()
                    .text_size(zpx(9.))
                    .line_height(zpx(12.))
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(c(0xFFFFFFFF))
                    .child(ext),
            )
    };
    let meta = format!(
        "{}  ·  {}",
        document.kind,
        crate::files::human_bytes(document.bytes)
    );
    let path = document.path.clone();
    let tip = name.clone();
    let on_action = rc.on_action.clone();
    let card = div()
        .id(ElementId::Name(
            format!("document-{}", item.row_id()).into(),
        ))
        .w_full()
        .min_w_0()
        .h(zpx(DOCUMENT_H))
        .px(zpx(14.))
        .flex()
        .items_center()
        .gap(zpx(12.))
        .rounded(crate::style::r_lg())
        .border_1()
        .border_color(c(t.border))
        .bg(c(t.floating))
        .cursor_pointer()
        .focusable()
        .tab_stop(true)
        .aria_label(format!("{hint} — {name}"))
        .focus_visible(|s| s.border_color(c(t.focus)))
        .hover_fade(c(t.hover), Some(c(t.selected)))
        .keel_tooltip(move |_, cx| {
            cx.new(|_| FileTip {
                entrance: crate::view::tooltip::Entrance::new(),
                icon: Icon::ArrowUpRight,
                title: tip.clone(),
                hint: hint.into(),
                tokens: t,
            })
            .into()
        })
        .on_click(move |_, _, cx| on_action(RowAction::OpenFile { path: path.clone() }, cx))
        .child(mark)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(zpx(2.))
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis_middle()
                        .text_color(c(t.text))
                        .text_size(zpx(14.))
                        .line_height(zpx(19.))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(name),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(zpx(12.))
                        .line_height(zpx(16.))
                        .text_color(c(t.text_muted))
                        .child(meta),
                ),
        )
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(zpx(5.))
                .text_size(zpx(13.))
                .text_color(c(t.text_muted))
                .when(html, |d| d.child("Preview"))
                .child(Icon::ArrowUpRight.el(zpx(18.))),
        );
    div().w_full().when(rc.dm_gutter.is_none(), |d| d.py_1()).child(card)
}

/// The files a turn changed: a headline with the total lines added and
/// removed, then one row per file (status badge, path, counts and a
/// five-block diffstat), each opening the file.
fn render_file_changes(
    item: &TranscriptRowItem,
    card: &crate::file_changes::FileChanges,
    expanded: bool,
    rc: &RowContext,
) -> gpui::Div {
    let t = rc.tokens;
    let (added, removed) = card.totals();
    let counts = |added: Option<u32>, removed: Option<u32>| {
        div()
            .flex_none()
            .flex()
            .gap_1p5()
            .tabular_figures()
            .font_family(MONO)
            .text_size(zpx(11.5))
            .when_some(added.filter(|n| *n > 0), |d, n| {
                d.child(div().text_color(c(t.success)).child(format!("+{n}")))
            })
            .when_some(removed.filter(|n| *n > 0), |d, n| {
                d.child(div().text_color(c(t.danger)).child(format!("−{n}")))
            })
    };

    // If there is only 1 file changed, render a single file change component directly without collapse or expand behavior.
    if card.files.len() == 1 && card.more == 0 {
        let file = &card.files[0];
        let (badge, tone) = match file.status {
            'A' => ("A", t.success),
            'D' => ("D", t.danger),
            '?' => ("U", t.success),
            'R' => ("R", t.accent),
            'U' => ("!", t.warning),
            _ => ("M", t.warning),
        };
        let (dir, name) = match file.path.rsplit_once('/') {
            Some((dir, name)) => (format!("{dir}/"), name.to_string()),
            None => (String::new(), file.path.clone()),
        };
        let has_counts = file.added.is_some() || file.removed.is_some();
        let diffstat = has_counts.then(|| {
            let (green, red) =
                crate::file_changes::blocks(file.added.unwrap_or(0), file.removed.unwrap_or(0));
            div()
                .flex_none()
                .flex()
                .gap(px(2.))
                .children((0..5).map(|block| {
                    let color = if block < green {
                        c(t.success)
                    } else if block < green + red {
                        c(t.danger)
                    } else {
                        c(t.border)
                    };
                    div().size(px(7.)).rounded(px(1.5)).bg(color)
                }))
        });
        let path = file.path.clone();
        let on_action = rc.on_action.clone();
        let single_row = div()
            .id(ElementId::Name(
                format!("changed-{}-0", item.row_id()).into(),
            ))
            .role(gpui::Role::Button)
            .focusable()
            .tab_stop(true)
            .aria_label(format!("Open diff for {}", file.path))
            .h(zpx(FILES_HEAD_H))
            .px_3()
            .flex()
            .items_center()
            .gap_2()
            .cursor_pointer()
            .hover_fade(c(t.hover), Some(c(t.selected)))
            .on_click(move |_, _, cx| on_action(RowAction::OpenFileDiff { path: path.clone() }, cx))
            .child(
                div()
                    .flex_none()
                    .size(zpx(16.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(crate::style::r_sm())
                    .bg(c(tone).opacity(0.15))
                    .text_color(c(tone))
                    .text_size(zpx(10.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(badge),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .text_size(zpx(12.5))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(c(t.text_faint))
                            .child(dir),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_color(c(if file.status == 'D' {
                                t.text_faint
                            } else {
                                t.text
                            }))
                            .when(file.status == 'D', |d| d.line_through())
                            .child(name),
                    ),
            )
            .child(counts(file.added, file.removed))
            .children(diffstat);

        return div().w_full().when(rc.dm_gutter.is_none(), |d| d.py_1()).child(
            div()
                .w_full()
                .rounded(crate::style::r_lg())
                .border_1()
                .border_color(c(t.border))
                .bg(c(t.floating))
                .overflow_hidden()
                .child(single_row),
        );
    }
    let row_id = item.row_id().to_string();
    let on_action = rc.on_action.clone();
    let total_diffstat = (added > 0 || removed > 0).then(|| {
        let (green, red) = crate::file_changes::blocks(added, removed);
        div()
            .flex_none()
            .flex()
            .gap(px(2.))
            .children((0..5).map(|block| {
                let color = if block < green {
                    c(t.success)
                } else if block < green + red {
                    c(t.danger)
                } else {
                    c(t.border)
                };
                div().size(px(6.)).rounded(px(1.5)).bg(color)
            }))
    });
    let head = div()
        .id(ElementId::Name(
            format!("files-head-{}", item.row_id()).into(),
        ))
        .role(gpui::Role::Button)
        .focusable()
        .tab_stop(true)
        .aria_label(card.headline())
        .h(zpx(FILES_HEAD_H))
        .px_3()
        .flex()
        .items_center()
        .gap_2()
        .cursor_pointer()
        .hover_fade(c(t.hover), Some(c(t.selected)))
        .on_click(move |_, _, cx| {
            on_action(
                RowAction::Toggle {
                    row_id: row_id.clone(),
                },
                cx,
            )
        })
        .child(Icon::FileDiff.el(zpx(13.)))
        .child(
            div()
                .flex_1()
                .flex()
                .items_center()
                .gap_2()
                .min_w_0()
                .child(
                    div()
                        .flex_none()
                        .text_size(zpx(12.5))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(c(t.text))
                        .child(card.headline()),
                )
                .child(counts(Some(added), Some(removed)))
                .children(total_diffstat),
        )
        .child(
            div()
                .flex_none()
                .t_caption()
                .text_color(c(t.text_muted))
                .child(if expanded { "Hide" } else { "Review" }),
        )
        .child(chevron(expanded, item.row_id(), rc));
    let rows = card.files.iter().enumerate().map(|(ix, file)| {
        let (badge, tone) = match file.status {
            'A' => ("A", t.success),
            'D' => ("D", t.danger),
            '?' => ("U", t.success),
            'R' => ("R", t.accent),
            'U' => ("!", t.warning),
            _ => ("M", t.warning),
        };
        let (dir, name) = match file.path.rsplit_once('/') {
            Some((dir, name)) => (format!("{dir}/"), name.to_string()),
            None => (String::new(), file.path.clone()),
        };
        let has_counts = file.added.is_some() || file.removed.is_some();
        let diffstat = has_counts.then(|| {
            let (green, red) =
                crate::file_changes::blocks(file.added.unwrap_or(0), file.removed.unwrap_or(0));
            div()
                .flex_none()
                .flex()
                .gap(px(2.))
                .children((0..5).map(|block| {
                    let color = if block < green {
                        c(t.success)
                    } else if block < green + red {
                        c(t.danger)
                    } else {
                        c(t.border)
                    };
                    div().size(px(7.)).rounded(px(1.5)).bg(color)
                }))
        });
        let (path, on_action) = (file.path.clone(), rc.on_action.clone());
        div()
            .id(ElementId::Name(
                format!("changed-{}-{ix}", item.row_id()).into(),
            ))
            .h(zpx(FILE_ROW_H))
            .px_3()
            .flex()
            .items_center()
            .gap_2()
            .cursor_pointer()
            .hover_fade(c(t.hover), Some(c(t.selected)))
            .on_click(move |_, _, cx| on_action(RowAction::OpenFileDiff { path: path.clone() }, cx))
            .child(
                div()
                    .flex_none()
                    .size(zpx(16.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(crate::style::r_sm())
                    .bg(c(tone).opacity(0.15))
                    .text_color(c(tone))
                    .text_size(zpx(10.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(badge),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .text_size(zpx(12.5))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(c(t.text_faint))
                            .child(dir),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_color(c(if file.status == 'D' {
                                t.text_faint
                            } else {
                                t.text
                            }))
                            .when(file.status == 'D', |d| d.line_through())
                            .child(name),
                    ),
            )
            .child(counts(file.added, file.removed))
            .children(diffstat)
    });
    let more = (card.more > 0).then(|| {
        div()
            .h(zpx(FILE_ROW_H))
            .px_3()
            .flex()
            .items_center()
            .text_size(zpx(12.))
            .text_color(c(t.text_faint))
            .child(format!("+{} more", card.more))
    });
    let body = div()
        .w_full()
        .flex()
        .flex_col()
        .border_t_1()
        .border_color(c(t.border).opacity(0.65))
        .children(rows)
        .children(more);
    let body_height =
        FILE_ROW_H * card.files.len() as f32 + if card.more > 0 { FILE_ROW_H } else { 0.0 };
    let body_animated = fold_body(body, item.row_id(), expanded, body_height, rc);
    div().w_full().when(rc.dm_gutter.is_none(), |d| d.py_1()).child(
        div()
            .w_full()
            .rounded(crate::style::r_lg())
            .border_1()
            .border_color(c(t.border))
            .bg(c(t.floating))
            .overflow_hidden()
            .child(head)
            .children(body_animated),
    )
}

const FILES_HEAD_H: f32 = 36.;
const FILE_ROW_H: f32 = 30.;
const MR_HEAD_H: f32 = 75.;
const MR_FOOT_H: f32 = 44.;
const TESTS_SUMMARY_H: f32 = 84.;
const CHOICE_HEADER_H: f32 = 30.;
const CHOICE_ROW_H: f32 = 40.;
const CALLOUT_H: f32 = 64.;
const COMPARE_HEAD_H: f32 = 36.;

/// Series colors: restrained colorblind-safe palette (series 0 stays ink).
fn series_color(t: Tokens, ix: usize, highlight: bool) -> Hsla {
    c(crate::chart::series_palette_hex(&t, ix, highlight))
}

#[derive(Clone, Copy)]
struct ChartTween {
    from: f32,
    target: f32,
    start: Instant,
    dur_inc: f32,
    dur_dec: f32,
}

impl ChartTween {
    fn new(val: f32, now: Instant, dur_inc: f32, dur_dec: f32) -> Self {
        Self {
            from: val,
            target: val,
            start: now,
            dur_inc,
            dur_dec,
        }
    }

    fn value(&self, now: Instant) -> (f32, bool) {
        if (self.target - self.from).abs() <= 1e-4 {
            return (self.target, false);
        }
        let dur = if self.target >= self.from {
            self.dur_inc
        } else {
            self.dur_dec
        };
        if dur <= 0.0 {
            return (self.target, false);
        }
        let t = (now.duration_since(self.start).as_secs_f32() / dur).clamp(0.0, 1.0);
        let ease = crate::motion::ease_out_strong(t);
        (self.from + (self.target - self.from) * ease, t < 1.0)
    }

    fn set(&mut self, target: f32, now: Instant, instant: bool) {
        if instant {
            self.from = target;
            self.target = target;
            self.start = now;
            return;
        }
        if (self.target - target).abs() > 1e-4 {
            let (cur, _) = self.value(now);
            self.from = cur;
            self.target = target;
            self.start = now;
        }
    }

    fn snap(&mut self, val: f32, now: Instant) {
        self.from = val;
        self.target = val;
        self.start = now;
    }
}

#[derive(Clone)]
struct ChartLabelCache {
    axis_bits: (u64, u64, u64),
    muted_color: u32,
    labels: Vec<String>,
    every: usize,
    max_tick_w: f32,
    y_ticks: Vec<(f64, String, gpui::ShapedLine)>,
    x_labels: Vec<(usize, gpui::ShapedLine)>,
}

struct CachedTipRow {
    si: usize,
    raw_name: String,
    fitted_name: String,
    value_text: String,
    highlight: bool,
    missing: bool,
    name_line: gpui::ShapedLine,
    value_line: gpui::ShapedLine,
    value_w: f32,
}

struct ChartTipCache {
    ix: usize,
    max_w_bits: u32,
    text_color: u32,
    muted_color: u32,
    head_text: String,
    head_line: gpui::ShapedLine,
    rows: Vec<CachedTipRow>,
    target_wide: f32,
    high: f32,
}

#[derive(Clone)]
struct ChartState {
    entry_origin: Option<Instant>,
    prev_bounds: (f64, f64),
    target_axis: (f64, f64, f64),
    axis_start: Instant,
    hovered_group: Option<usize>,
    dev_hovered: Option<Option<usize>>,
    tip_last_group: Option<usize>,
    tip_x: ChartTween,
    tip_w: ChartTween,
    tip_opacity: ChartTween,
    guide_x: ChartTween,
    hover_dim: ChartTween,
    series_vis: Vec<ChartTween>,
    group_focus: Vec<ChartTween>,
    keyboard_focused: bool,
    last_pointer: Option<gpui::Point<Pixels>>,
    label_cache: Option<std::rc::Rc<ChartLabelCache>>,
    tip_cache: Option<std::rc::Rc<ChartTipCache>>,
}

impl ChartState {
    fn new(
        now: Instant,
        axis: (f64, f64, f64),
        enter_at: Option<Instant>,
        active_series: &[bool],
        n_groups: usize,
    ) -> Self {
        Self {
            entry_origin: enter_at,
            prev_bounds: (axis.0, axis.1),
            target_axis: axis,
            axis_start: now,
            hovered_group: None,
            dev_hovered: None,
            tip_last_group: None,
            tip_x: ChartTween::new(0.0, now, 0.10, 0.10),
            tip_w: ChartTween::new(0.0, now, 0.10, 0.10),
            tip_opacity: ChartTween::new(0.0, now, 0.12, 0.08),
            guide_x: ChartTween::new(0.0, now, 0.09, 0.09),
            hover_dim: ChartTween::new(1.0, now, 0.09, 0.08),
            series_vis: active_series
                .iter()
                .map(|&a| ChartTween::new(if a { 1.0 } else { 0.0 }, now, 0.20, 0.20))
                .collect(),
            group_focus: (0..n_groups)
                .map(|_| ChartTween::new(0.0, now, 0.09, 0.08))
                .collect(),
            keyboard_focused: false,
            last_pointer: None,
            label_cache: None,
            tip_cache: None,
        }
    }

    fn axis_at(&self, now: Instant, reduced: bool) -> (f64, f64, f64, f32, bool) {
        if reduced {
            return (
                self.target_axis.0,
                self.target_axis.1,
                self.target_axis.2,
                1.0,
                false,
            );
        }
        let t = (now.duration_since(self.axis_start).as_secs_f32() / 0.20).clamp(0.0, 1.0);
        let ease = crate::motion::ease_out_strong(t);
        let lo = self.prev_bounds.0 + (self.target_axis.0 - self.prev_bounds.0) * ease as f64;
        let hi = self.prev_bounds.1 + (self.target_axis.1 - self.prev_bounds.1) * ease as f64;
        (lo, hi, self.target_axis.2, ease, t < 1.0)
    }

    fn set_axis_target(&mut self, next: (f64, f64, f64), now: Instant, reduced: bool) {
        if self.target_axis == next {
            return;
        }
        if reduced {
            self.prev_bounds = (next.0, next.1);
        } else {
            let (cur_lo, cur_hi, _, _, _) = self.axis_at(now, false);
            self.prev_bounds = (cur_lo, cur_hi);
        }
        self.target_axis = next;
        self.axis_start = now;
    }

    fn sync_dimensions(
        &mut self,
        active_series: &[bool],
        n_groups: usize,
        now: Instant,
        instant: bool,
    ) {
        if self.series_vis.len() != active_series.len() {
            self.series_vis = active_series
                .iter()
                .map(|&a| ChartTween::new(if a { 1.0 } else { 0.0 }, now, 0.20, 0.20))
                .collect();
        } else {
            for (tween, &active) in self.series_vis.iter_mut().zip(active_series) {
                tween.set(if active { 1.0 } else { 0.0 }, now, instant);
            }
        }
        if self.group_focus.len() != n_groups {
            self.group_focus = (0..n_groups)
                .map(|_| ChartTween::new(0.0, now, 0.09, 0.08))
                .collect();
        }
    }
}

thread_local! {
    static CHART_STATES: std::cell::RefCell<HashMap<String, ChartState>> =
        std::cell::RefCell::new(HashMap::new());
}

fn apply_dev_hover(state: &mut ChartState, group: Option<Option<usize>>, now: Instant) {
    state.dev_hovered = group;
    match group {
        Some(Some(ix)) => {
            state.tip_last_group = Some(ix);
            state.tip_opacity.snap(1.0, now);
            state.hover_dim.snap(0.50, now);
            for (g, f) in state.group_focus.iter_mut().enumerate() {
                f.snap(if g == ix { 1.0 } else { 0.0 }, now);
            }
        }
        Some(None) => {
            state.hovered_group = None;
            state.tip_last_group = None;
            state.tip_opacity.snap(0.0, now);
            state.hover_dim.snap(1.0, now);
            state.tip_x.snap(0.0, now);
            state.tip_w.snap(0.0, now);
            state.guide_x.snap(0.0, now);
            for f in &mut state.group_focus {
                f.snap(0.0, now);
            }
        }
        None => {}
    }
}

pub(crate) fn dev_set_chart_hover(row_id: &str, group: Option<Option<usize>>) {
    let now = Instant::now();
    CHART_STATES.with(|states| {
        let mut map = states.borrow_mut();
        let mut matched = false;
        for (k, state) in map.iter_mut() {
            if row_id.is_empty() || k == row_id || k.contains(row_id) || row_id.contains(k.as_str())
            {
                matched = true;
                apply_dev_hover(state, group, now);
            }
        }
        if !matched {
            let mut state = ChartState::new(now, (0., 1., 0.25), None, &[], 0);
            apply_dev_hover(&mut state, group, now);
            map.insert(row_id.to_string(), state);
        }
    });
}

fn paint_chart_tick(
    text: &str,
    origin: gpui::Point<Pixels>,
    x: f32,
    y: f32,
    right_align: bool,
    color: Hsla,
    window: &mut gpui::Window,
    cx: &mut gpui::App,
) {
    if text.is_empty() {
        return;
    }
    let mut font = gpui::font(crate::style::SANS);
    font.features = gpui::FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)]));
    let run = TextRun {
        len: text.len(),
        font,
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = window.text_system().shape_line(
        SharedString::from(text.to_string()),
        px(11.),
        &[run],
        None,
    );
    let draw_x = if right_align {
        x - f32::from(line.width)
    } else {
        x
    };
    let _ = line.paint(
        shift(origin, draw_x, y),
        px(14.),
        TextAlign::Left,
        None,
        window,
        cx,
    );
}

/// Compute continuous `(x_offset_from_slot_center, width)` pairs for each series in a bar group.
/// Driven directly by `series_alphas` so toggling a series smoothly collapses or expands its slot
/// and glides neighboring bars into place without discrete threshold snaps.
fn bar_group_spans(slot: f32, series_alphas: &[f32]) -> Vec<(f32, f32)> {
    let eff_k: f32 = series_alphas.iter().map(|a| a.clamp(0.0, 1.0)).sum();
    if eff_k <= 0.001 || series_alphas.is_empty() {
        return vec![(0.0, 0.0); series_alphas.len()];
    }
    let gw = slot * 0.60;
    let gap = 2.0_f32;
    let denom = eff_k.max(1.0);
    let base_bar_w = ((gw - (denom - 1.0) * gap) / denom).clamp(3.0, 36.0);

    let mut prev_alpha = 0.0_f32;
    let mut gaps = Vec::with_capacity(series_alphas.len());
    let mut widths = Vec::with_capacity(series_alphas.len());
    let mut total_w = 0.0_f32;

    for (i, &raw_alpha) in series_alphas.iter().enumerate() {
        let a = raw_alpha.clamp(0.0, 1.0);
        let g = if i == 0 {
            0.0
        } else {
            gap * prev_alpha.min(1.0) * a
        };
        let w = base_bar_w * a;
        total_w += g + w;
        gaps.push(g);
        widths.push(w);
        prev_alpha += a;
    }

    let mut cursor = -total_w * 0.5;
    let mut out = Vec::with_capacity(series_alphas.len());
    for (g, w) in gaps.into_iter().zip(widths) {
        cursor += g;
        out.push((cursor, w));
        cursor += w;
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn paint_chart(
    chart: &crate::chart::Chart,
    row_id: &str,
    menu_open: bool,
    enter_at: Option<Instant>,
    bounds: gpui::Bounds<Pixels>,
    hitbox: &gpui::Hitbox,
    active_series: &[bool],
    reduced: bool,
    t: Tokens,
    window: &mut gpui::Window,
    cx: &mut gpui::App,
) {
    let now = Instant::now();
    let origin = bounds.origin;
    let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    let (_, top, _, plot_h) = crate::chart::plot_box(w, h);
    let any_active = active_series.iter().any(|&a| a);
    let (target_lo, target_hi, target_step) = chart.axis_for(active_series);
    let n = chart.labels.len();

    let mut state = CHART_STATES.with(|states| {
        states
            .borrow_mut()
            .entry(row_id.to_string())
            .or_insert_with(|| {
                ChartState::new(
                    now,
                    (target_lo, target_hi, target_step),
                    if reduced { None } else { enter_at },
                    active_series,
                    n,
                )
            })
            .clone()
    });

    let mut needs_refresh = false;

    state.sync_dimensions(active_series, n, now, reduced);
    let series_alphas: Vec<f32> = state
        .series_vis
        .iter()
        .map(|tw| {
            let (v, moving) = tw.value(now);
            if moving {
                needs_refresh = true;
            }
            v
        })
        .collect();
    let any_series_visible = any_active || series_alphas.iter().any(|&a| a > 0.005);

    // Keep last real axis while hidden series fade out; only update axis when at least one series is active.
    if any_active {
        state.set_axis_target((target_lo, target_hi, target_step), now, reduced);
    }
    let (lo, hi, step, axis_ease, axis_moving) = state.axis_at(now, reduced);
    if axis_moving {
        needs_refresh = true;
    }

    // Align the Y-tick column's left edge with the card's 16px horizontal padding
    // (`px_4`), leaving a consistent 10px gap before the horizontal gridlines.
    // Cache shaped Y-ticks, X-labels, and `max_tick_w` so hover/animation frames avoid re-shaping.
    let axis_bits = (
        state.target_axis.0.to_bits(),
        state.target_axis.1.to_bits(),
        state.target_axis.2.to_bits(),
    );
    let shape_muted = |text: &str, window: &mut gpui::Window| -> gpui::ShapedLine {
        let mut font = gpui::font(crate::style::SANS);
        font.features = gpui::FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)]));
        let run = TextRun {
            len: text.len(),
            font,
            color: c(t.text_muted),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        window
            .text_system()
            .shape_line(SharedString::from(text.to_string()), px(11.), &[run], None)
    };
    let y_valid = state.label_cache.as_ref().is_some_and(|c_cache| {
        c_cache.axis_bits == axis_bits
            && c_cache.muted_color == t.text_muted
            && c_cache.labels == chart.labels
    });
    let mut label_cache = if y_valid {
        state.label_cache.as_ref().unwrap().as_ref().clone()
    } else {
        let mut max_tick_w = 0.0_f32;
        let mut y_ticks = Vec::new();
        let mut tick_probe = state.target_axis.0;
        let hi_probe = state.target_axis.1 + step * 0.1;
        while tick_probe <= hi_probe {
            let tick_str = chart.format_tick(tick_probe);
            let shaped = if tick_str.is_empty() {
                shape_muted("", window)
            } else {
                let line = shape_muted(&tick_str, window);
                max_tick_w = max_tick_w.max(f32::from(line.width));
                line
            };
            y_ticks.push((tick_probe, tick_str, shaped));
            tick_probe += step;
        }
        ChartLabelCache {
            axis_bits,
            muted_color: t.text_muted,
            labels: chart.labels.clone(),
            every: 0,
            max_tick_w,
            y_ticks,
            x_labels: Vec::new(),
        }
    };
    let left = (16.0 + label_cache.max_tick_w + 10.0).max(48.0);
    let plot_w = (w - left - 16.0).max(20.0);
    let slot = plot_w / n.max(1) as f32;
    let every = (60. / slot).ceil().max(1.) as usize;
    if label_cache.every != every {
        label_cache.every = every;
        label_cache.x_labels = chart
            .labels
            .iter()
            .enumerate()
            .step_by(every)
            .map(|(ix, name)| (ix, shape_muted(name, window)))
            .collect();
    }
    let label_cache = std::rc::Rc::new(label_cache);
    state.label_cache = Some(label_cache.clone());

    let pointer = window.mouse_position();
    let is_hovered = !menu_open && hitbox.is_hovered(window);
    let pointer_hover = is_hovered
        .then(|| {
            let x = f32::from(pointer.x - origin.x) - left;
            crate::chart::category_at_len(n, plot_w, x)
        })
        .flatten();

    if is_hovered {
        window.set_cursor_style(gpui::CursorStyle::PointingHand, hitbox);
    }

    let view = window.current_view();
    let r_id_move = row_id.to_string();
    let hb = hitbox.clone();
    window.on_mouse_event(move |ev: &gpui::MouseMoveEvent, phase, window, cx| {
        if phase != gpui::DispatchPhase::Bubble {
            return;
        }
        let now_hovered = !menu_open && hb.is_hovered(window);
        let next_cat = now_hovered
            .then(|| {
                let x = f32::from(ev.position.x - origin.x) - left;
                crate::chart::category_at_len(n, plot_w, x)
            })
            .flatten();
        let mut wake = now_hovered != is_hovered || next_cat != pointer_hover;
        if now_hovered {
            CHART_STATES.with(|states| {
                if let Some(st) = states.borrow_mut().get_mut(&r_id_move) {
                    let moved = st.last_pointer.is_none_or(|p| {
                        f32::from(ev.position.x - p.x).abs() > 1.0
                            || f32::from(ev.position.y - p.y).abs() > 1.0
                    });
                    st.last_pointer = Some(ev.position);
                    if moved && st.keyboard_focused {
                        st.keyboard_focused = false;
                        wake = true;
                    }
                }
            });
        }
        if wake {
            cx.notify(view);
        }
    });

    // Immediate hover tracking (zero artificial delay so pointer tracking & exit feel crisp)
    let effective_hover = if menu_open || !any_series_visible {
        state.hovered_group = None;
        state.tip_opacity.snap(0.0, now);
        state.hover_dim.snap(1.0, now);
        for f in &mut state.group_focus {
            f.snap(0.0, now);
        }
        None
    } else {
        match state.dev_hovered {
            Some(forced) => {
                state.hovered_group = forced;
                forced
            }
            None => {
                if pointer_hover.is_some() {
                    state.hovered_group = pointer_hover;
                } else if !state.keyboard_focused {
                    state.hovered_group = None;
                }
                state.hovered_group
            }
        }
    };

    if let Some(ix) = effective_hover {
        state.tip_last_group = Some(ix);
    }

    // Hover dimming (80ms enter, 90ms exit) and per-group slot focus (90ms enter, 80ms exit)
    let target_dim = if !menu_open && effective_hover.is_some() {
        0.50
    } else {
        1.0
    };
    state
        .hover_dim
        .set(target_dim, now, reduced || state.keyboard_focused);
    let (global_dim, dim_moving) = state.hover_dim.value(now);
    if dim_moving {
        needs_refresh = true;
    }

    let mut group_focus_vals = Vec::with_capacity(n);
    for (ix, tween) in state.group_focus.iter_mut().enumerate() {
        let target = if !menu_open && effective_hover == Some(ix) {
            1.0
        } else {
            0.0
        };
        tween.set(target, now, reduced || state.keyboard_focused);
        let (v, moving) = tween.value(now);
        if moving {
            needs_refresh = true;
        }
        group_focus_vals.push(v);
    }

    // Tooltip entrance (120ms) and exit (80ms) starting immediately on hover
    let target_opacity = if !menu_open && effective_hover.is_some() {
        1.0
    } else {
        0.0
    };
    state
        .tip_opacity
        .set(target_opacity, now, reduced || state.keyboard_focused);
    let (tip_alpha, tip_op_moving) = state.tip_opacity.value(now);
    if tip_op_moving {
        needs_refresh = true;
    }

    if effective_hover.is_none() && tip_alpha <= 0.005 {
        state.tip_last_group = None;
        state.tip_x.snap(0.0, now);
        state.tip_w.snap(0.0, now);
        state.guide_x.snap(0.0, now);
    }

    // Entry animation (only when the row arrived live)
    let total_entry_ms = match chart.kind {
        crate::chart::Kind::Bar => 200.0 + (n.saturating_sub(1) as f32 * 30.0).min(120.0),
        crate::chart::Kind::Line => 240.0,
    };
    let entry_elapsed_ms = state
        .entry_origin
        .map(|at| now.saturating_duration_since(at).as_secs_f32() * 1000.0);
    if !reduced
        && let Some(elapsed) = entry_elapsed_ms
        && elapsed < total_entry_ms
    {
        needs_refresh = true;
    }

    // Empty state when all series are hidden
    if !any_series_visible {
        let mut font = gpui::font(crate::style::SANS);
        let msg = "No series selected";
        let run = TextRun {
            len: msg.len(),
            font: std::mem::replace(&mut font, gpui::font(crate::style::SANS)),
            color: c(t.text_muted),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = window
            .text_system()
            .shape_line(SharedString::from(msg), px(12.), &[run], None);
        let cx_pos = left + (plot_w - f32::from(line.width)) / 2.;
        let cy_pos = top + (plot_h - 16.) / 2.;
        let _ = line.paint(
            shift(origin, cx_pos, cy_pos),
            px(16.),
            TextAlign::Left,
            None,
            window,
            cx,
        );
        CHART_STATES.with(|states| {
            states.borrow_mut().insert(row_id.to_string(), state);
        });
        if needs_refresh {
            window.request_animation_frame();
        }
        return;
    }

    // Paint Gridlines and Y-axis Ticks against clean target_step multiples
    let y_of = |v: f64| top + plot_h * (1. - ((v - lo) / (hi - lo).max(1e-6)) as f32);
    for (tick, tick_str, shaped) in &label_cache.y_ticks {
        let y = y_of(*tick);
        if y >= top - 4. && y <= top + plot_h + 4. {
            let edge_fade = if axis_moving {
                let in_plot = (y >= top && y <= top + plot_h) as u8 as f32;
                (0.25 + 0.75 * axis_ease) * (0.4 + 0.6 * in_plot)
            } else {
                1.0
            };
            let is_zero = tick.abs() < 1e-5;
            let grid_alpha = if is_zero { 0.18 } else { 0.08 } * edge_fade;
            window.paint_quad(gpui::fill(
                gpui::Bounds::new(
                    shift(origin, left, y.round()),
                    gpui::size(px(plot_w), px(1.)),
                ),
                c(t.text).opacity(grid_alpha),
            ));
            if !tick_str.is_empty() {
                if (edge_fade - 1.0).abs() <= 1e-4 {
                    let draw_x = (left - 10.) - f32::from(shaped.width);
                    let _ = shaped.paint(
                        shift(origin, draw_x, y - 6.),
                        px(14.),
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    );
                } else {
                    paint_chart_tick(
                        tick_str,
                        origin,
                        left - 10.,
                        y - 6.,
                        true,
                        c(t.text_muted).opacity(edge_fade),
                        window,
                        cx,
                    );
                }
            }
        }
    }

    // Paint X-axis Category Labels
    for (ix, line) in &label_cache.x_labels {
        let x = left + slot * (*ix as f32 + 0.5);
        let line_w = f32::from(line.width);
        let _ = line.paint(
            shift(origin, x - line_w / 2., top + plot_h + 8.),
            px(14.),
            TextAlign::Left,
            None,
            window,
            cx,
        );
    }

    let zero_y = y_of(0f64.clamp(lo, hi));

    match chart.kind {
        crate::chart::Kind::Bar => {
            let spans = bar_group_spans(slot, &series_alphas);
            if spans.iter().any(|(_, w)| *w > 0.25) {
                let mut min_span_x = f32::INFINITY;
                let mut max_span_x = f32::NEG_INFINITY;
                for (si, &(rel_x, bar_w)) in spans.iter().enumerate() {
                    if series_alphas[si] > 0.005 && bar_w > 0.25 {
                        min_span_x = min_span_x.min(rel_x);
                        max_span_x = max_span_x.max(rel_x + bar_w);
                    }
                }
                let group_w = if max_span_x > min_span_x {
                    max_span_x - min_span_x
                } else {
                    0.0
                };
                let max_wash = (slot - 4.0).max(24.0);
                let wash_w = (group_w + 24.0).max(56.0).min(max_wash);
                for (ix, _) in chart.labels.iter().enumerate() {
                    let slot_center = left + slot * (ix as f32 + 0.5);
                    let focus = group_focus_vals.get(ix).copied().unwrap_or(0.0);
                    if focus > 0.005 {
                        let wash_x = slot_center - wash_w * 0.5;
                        window.paint_quad(
                            gpui::fill(
                                gpui::Bounds::new(
                                    shift(origin, wash_x, top),
                                    gpui::size(px(wash_w), px(plot_h)),
                                ),
                                c(t.text).opacity(0.035 * focus),
                            )
                            .corner_radii(px(6.)),
                        );
                    }

                    let (entry_h, entry_op) = match entry_elapsed_ms {
                        Some(elapsed) if !reduced => {
                            let stagger = (ix as f32 * 30.0).min(120.0);
                            if elapsed < stagger {
                                continue;
                            }
                            let p = crate::motion::ease_out_strong(
                                ((elapsed - stagger) / 200.0).clamp(0.0, 1.0),
                            );
                            (0.06 + 0.94 * p, p)
                        }
                        _ => (1.0, 1.0),
                    };

                    let dim = 1.0 - (1.0 - global_dim) * (1.0 - focus);

                    for (si, &(rel_x, bar_w)) in spans.iter().enumerate() {
                        let series_alpha = series_alphas[si];
                        if series_alpha <= 0.005 || bar_w <= 0.25 {
                            continue;
                        }
                        let series = &chart.series[si];
                        let Some(Some(v)) = series.values.get(ix) else {
                            continue;
                        };
                        let base_color = series_color(t, si, series.highlight);
                        let color =
                            base_color.opacity(base_color.a * dim * entry_op * series_alpha);
                        let bar_x = slot_center + rel_x;
                        let val_y = y_of(*v);
                        let (raw_top, raw_bot) = (val_y.min(zero_y), val_y.max(zero_y));
                        let full_h = if *v >= 0. {
                            (raw_bot - raw_top.max(top)).max(1.0)
                        } else {
                            (raw_bot.min(top + plot_h) - raw_top).max(1.0)
                        };
                        let h = (full_h * entry_h * (0.80 + 0.20 * series_alpha)).max(1.0);
                        let top_y = if *v >= 0. { raw_bot - h } else { zero_y };
                        let r = (bar_w * 0.5).min(h * 0.5).min(3.0);
                        let corners = if *v >= 0. {
                            gpui::Corners {
                                top_left: px(r),
                                top_right: px(r),
                                bottom_left: px(0.),
                                bottom_right: px(0.),
                            }
                        } else {
                            gpui::Corners {
                                top_left: px(0.),
                                top_right: px(0.),
                                bottom_left: px(r),
                                bottom_right: px(r),
                            }
                        };
                        window.paint_quad(
                            gpui::fill(
                                gpui::Bounds::new(
                                    shift(origin, bar_x, top_y),
                                    gpui::size(px(bar_w), px(h)),
                                ),
                                color,
                            )
                            .corner_radii(corners),
                        );
                        if chart.series.len() == 1 && n <= 8 && entry_op > 0.35 && series_alpha > 0.5
                        {
                            let val_str = chart.format_tick(*v);
                            let mut font = gpui::font(crate::style::SANS);
                            font.features = gpui::FontFeatures(std::sync::Arc::new(vec![(
                                "tnum".into(),
                                1,
                            )]));
                            let run = TextRun {
                                len: val_str.len(),
                                font,
                                color: c(t.text_muted).opacity(dim * entry_op * series_alpha),
                                background_color: None,
                                underline: None,
                                strikethrough: None,
                            };
                            let shaped = window.text_system().shape_line(
                                SharedString::from(val_str),
                                px(10.5),
                                &[run],
                                None,
                            );
                            let lw = f32::from(shaped.width);
                            let lx = bar_x + bar_w * 0.5 - lw * 0.5;
                            let ly = if *v >= 0. {
                                (top_y - 15.).max(top - 12.)
                            } else {
                                (top_y + h + 3.).min(top + plot_h - 10.)
                            };
                            window.paint_quad(
                                gpui::fill(
                                    gpui::Bounds::new(
                                        shift(origin, lx - 3., ly - 0.5),
                                        gpui::size(px(lw + 6.), px(13.5)),
                                    ),
                                    c(t.floating).opacity(0.92 * dim * entry_op * series_alpha),
                                )
                                .corner_radii(px(3.)),
                            );
                            let _ = shaped.paint(
                                shift(origin, lx, ly),
                                px(13.),
                                TextAlign::Left,
                                None,
                                window,
                                cx,
                            );
                        }
                    }
                }
            }
        }
        crate::chart::Kind::Line => {
            let line_reveal_progress = match entry_elapsed_ms {
                Some(elapsed) if !reduced => {
                    crate::motion::ease_out_strong((elapsed / 240.0).clamp(0.0, 1.0))
                }
                _ => 1.0,
            };
            let first_x = left + slot * 0.5;
            let last_x = (left + plot_w - slot * 0.5).max(first_x);
            let max_reveal_x = first_x + (last_x - first_x) * line_reveal_progress;

            let mut series_splines: Vec<(usize, Vec<Vec<(f32, f32)>>)> = Vec::new();
            for (si, series) in chart.series.iter().enumerate() {
                let series_alpha = series_alphas.get(si).copied().unwrap_or(0.0);
                if series_alpha <= 0.005 {
                    continue;
                }
                let base_color = series_color(t, si, series.highlight);
                let color = base_color.opacity(base_color.a * series_alpha);
                let points: Vec<Option<(f32, f32)>> = series
                    .values
                    .iter()
                    .enumerate()
                    .map(|(ix, v)| v.map(|v| (left + slot * (ix as f32 + 0.5), y_of(v))))
                    .collect();

                let has_gaps = series.values.iter().any(Option::is_none);
                let paint_dot = |window: &mut gpui::Window, px_x: f32, px_y: f32, r: f32| {
                    let reveal_alpha = if max_reveal_x >= px_x {
                        1.0
                    } else {
                        ((max_reveal_x - (px_x - 14.0)) / 14.0).clamp(0.0, 1.0)
                    };
                    if reveal_alpha <= 0.01 {
                        return;
                    }
                    let halo = r + 1.5;
                    window.paint_quad(
                        gpui::fill(
                            gpui::Bounds::new(
                                shift(origin, px_x - halo, px_y - halo),
                                gpui::size(px(halo * 2.), px(halo * 2.)),
                            ),
                            c(t.floating).opacity(series_alpha * reveal_alpha),
                        )
                        .corner_radii(px(halo)),
                    );
                    window.paint_quad(
                        gpui::fill(
                            gpui::Bounds::new(
                                shift(origin, px_x - r, px_y - r),
                                gpui::size(px(r * 2.), px(r * 2.)),
                            ),
                            color.opacity(color.a * reveal_alpha),
                        )
                        .corner_radii(px(r)),
                    );
                };

                let mut runs = Vec::new();
                for run in points.split(Option::is_none) {
                    let pts: Vec<(f32, f32)> = run.iter().flatten().copied().collect();
                    if pts.is_empty() {
                        continue;
                    }
                    // Preserve isolated observations sitting beside null gaps.
                    if pts.len() == 1 {
                        paint_dot(window, pts[0].0, pts[0].1, 3.2);
                        runs.push(pts);
                        continue;
                    }
                    let curve_pts = crate::chart::monotone_spline(&pts);
                    let clipped = crate::chart::clip_polyline_at_x(&curve_pts, max_reveal_x);

                    if clipped.len() >= 2 {
                        // Faint area fill for primary series
                        if si == 0 {
                            let mut area = gpui::PathBuilder::fill();
                            area.move_to(shift(origin, clipped[0].0, zero_y));
                            for &(x, y) in &clipped {
                                area.line_to(shift(origin, x, y));
                            }
                            area.line_to(shift(origin, clipped.last().unwrap().0, zero_y));
                            area.close();
                            if let Ok(p) = area.build() {
                                window.paint_path(
                                    p,
                                    base_color.opacity(0.06 * series_alpha * line_reveal_progress),
                                );
                            }
                        }

                        // Stroke curve
                        let mut stroke = gpui::PathBuilder::stroke(px(1.75));
                        stroke.move_to(shift(origin, clipped[0].0, clipped[0].1));
                        for &(x, y) in &clipped[1..] {
                            stroke.line_to(shift(origin, x, y));
                        }
                        if let Ok(p) = stroke.build() {
                            window.paint_path(p, color);
                        }
                    }
                    if has_gaps {
                        paint_dot(window, pts[0].0, pts[0].1, 2.4);
                        let last = *pts.last().unwrap();
                        paint_dot(window, last.0, last.1, 2.4);
                    }
                    runs.push(curve_pts);
                }
                if chart.series.len() == 1 && n <= 8 && series_alpha > 0.5 {
                    for (ix, v) in series.values.iter().enumerate() {
                        let Some(v) = v else { continue };
                        let px_x = left + slot * (ix as f32 + 0.5);
                        if max_reveal_x < px_x - 2.0 {
                            continue;
                        }
                        let px_y = y_of(*v);
                        paint_dot(window, px_x, px_y, 2.4);
                        let val_str = chart.format_tick(*v);
                        let mut font = gpui::font(crate::style::SANS);
                        font.features = gpui::FontFeatures(std::sync::Arc::new(vec![(
                            "tnum".into(),
                            1,
                        )]));
                        let run = TextRun {
                            len: val_str.len(),
                            font,
                            color: c(t.text_muted).opacity(series_alpha),
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        };
                        let shaped = window.text_system().shape_line(
                            SharedString::from(val_str),
                            px(10.5),
                            &[run],
                            None,
                        );
                        let lw = f32::from(shaped.width);
                        let lx = (px_x - lw * 0.5).clamp(left, (left + plot_w - lw).max(left));
                        let ref_y = chart.reference.as_ref().map(|r| y_of(r.value));
                        let flip_below = ref_y
                            .is_some_and(|ry| px_y >= ry && px_y - ry < 20.0 && px_y + 20.0 <= top + plot_h);
                        let ly = if flip_below {
                            px_y + 7.
                        } else {
                            (px_y - 16.).max(top - 12.)
                        };
                        window.paint_quad(
                            gpui::fill(
                                gpui::Bounds::new(
                                    shift(origin, lx - 3., ly - 0.5),
                                    gpui::size(px(lw + 6.), px(13.5)),
                                ),
                                c(t.floating).opacity(0.92 * series_alpha),
                            )
                            .corner_radii(px(3.)),
                        );
                        let _ = shaped.paint(
                            shift(origin, lx, ly),
                            px(13.),
                            TextAlign::Left,
                            None,
                            window,
                            cx,
                        );
                    }
                }
                series_splines.push((si, runs));
            }

            // Hover guide and dot synced with tooltip horizontal glide
            let guide_alpha = if menu_open {
                0.0
            } else if reduced {
                if effective_hover.is_some() { 1.0 } else { 0.0 }
            } else {
                ((1.0 - global_dim) / 0.50).clamp(0.0, 1.0)
            };

            if !menu_open
                && guide_alpha > 0.01
                && let Some(ix) = effective_hover.or(state.tip_last_group)
            {
                let target_gx = left + slot * (ix as f32 + 0.5);
                if state.guide_x.target <= 0.0 || reduced || state.keyboard_focused {
                    state.guide_x.snap(target_gx, now);
                } else {
                    state.guide_x.set(target_gx, now, false);
                }
                let (gx, gx_moving) = state.guide_x.value(now);
                if gx_moving {
                    needs_refresh = true;
                }

                window.paint_quad(gpui::fill(
                    gpui::Bounds::new(
                        shift(origin, gx - 0.5, top),
                        gpui::size(px(1.0), px(plot_h)),
                    ),
                    c(t.text).opacity(0.20 * guide_alpha),
                ));

                for (si, runs) in &series_splines {
                    let series_alpha = series_alphas.get(*si).copied().unwrap_or(0.0);
                    if series_alpha <= 0.005 {
                        continue;
                    }
                    let gy = runs
                        .iter()
                        .find_map(|run| crate::chart::sample_polyline_y_at_x(run, gx))
                        .or_else(|| {
                            chart.series[*si]
                                .values
                                .get(ix)
                                .copied()
                                .flatten()
                                .map(&y_of)
                        });
                    if let Some(gy) = gy {
                        let dot_color = series_color(t, *si, chart.series[*si].highlight);
                        let r = 2.0 + 1.0 * guide_alpha;
                        window.paint_quad(
                            gpui::fill(
                                gpui::Bounds::new(
                                    shift(origin, gx - r, gy - r),
                                    gpui::size(px(r * 2.), px(r * 2.)),
                                ),
                                dot_color.opacity(guide_alpha * series_alpha),
                            )
                            .corner_radii(px(r)),
                        );
                    }
                }
            }
        }
    }

    // Horizontal reference / threshold line with direct end-label.
    if let Some(ref r) = chart.reference {
        let ry = y_of(r.value);
        if ry >= top - 2.0 && ry <= top + plot_h + 2.0 {
            let ref_color = c(t.warning);
            let mut x = left;
            let end_x = left + plot_w;
            while x < end_x {
                let seg = (end_x - x).min(5.0);
                window.paint_quad(gpui::fill(
                    gpui::Bounds::new(
                        shift(origin, x, ry.round()),
                        gpui::size(px(seg), px(1.25)),
                    ),
                    ref_color.opacity(0.85),
                ));
                x += 8.0;
            }
            let lbl = r
                .label
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| chart.format_tick(r.value));
            let mut font = gpui::font(crate::style::SANS);
            font.weight = gpui::FontWeight::SEMIBOLD;
            font.features = gpui::FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)]));
            let run = TextRun {
                len: lbl.len(),
                font,
                color: ref_color,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let shaped = window.text_system().shape_line(
                SharedString::from(lbl),
                px(10.5),
                &[run],
                None,
            );
            let lw = f32::from(shaped.width);
            let lx = (end_x - lw).max(left);
            let ly = (ry - 14.0).max(top + 2.0);
            window.paint_quad(
                gpui::fill(
                    gpui::Bounds::new(
                        shift(origin, lx - 3., ly - 0.5),
                        gpui::size(px(lw + 6.), px(13.5)),
                    ),
                    c(t.floating).opacity(0.94),
                )
                .corner_radii(px(3.)),
            );
            let _ = shaped.paint(
                shift(origin, lx, ly),
                px(13.),
                TextAlign::Left,
                None,
                window,
                cx,
            );
        }
    }

    // Keyboard support: Left/Right to step between groups (instant, no animation)
    let r_id = row_id.to_string();
    window.on_key_event(move |event: &gpui::KeyDownEvent, phase, _window, cx| {
        if phase != gpui::DispatchPhase::Bubble {
            return;
        }
        let key = event.keystroke.key.as_str();
        if key == "left" || key == "arrowleft" || key == "right" || key == "arrowright" {
            CHART_STATES.with(|states| {
                let mut map = states.borrow_mut();
                if let Some(state) = map.get_mut(&r_id) {
                    let has_focus_or_hover = state.keyboard_focused
                        || state.hovered_group.is_some()
                        || state.dev_hovered.is_some();
                    if has_focus_or_hover && n > 0 {
                        let now = Instant::now();
                        let cur = state.hovered_group.unwrap_or(0);
                        let next = if key == "left" || key == "arrowleft" {
                            (cur + n - 1) % n
                        } else {
                            (cur + 1) % n
                        };
                        state.keyboard_focused = true;
                        state.hovered_group = Some(next);
                        state.dev_hovered = None;
                        state.tip_last_group = Some(next);
                        state.tip_opacity.snap(1.0, now);
                        state.tip_x.snap(state.tip_x.target, now);
                        state.tip_w.snap(state.tip_w.target, now);
                        state.guide_x.snap(state.guide_x.target, now);
                        cx.notify(view);
                    }
                }
            });
        }
    });

    let r_id_mouse = row_id.to_string();
    let hb_mouse = hitbox.clone();
    window.on_mouse_event(move |_: &gpui::MouseDownEvent, phase, window, cx| {
        if phase != gpui::DispatchPhase::Bubble {
            return;
        }
        let inside = hb_mouse.is_hovered(window);
        CHART_STATES.with(|states| {
            if let Some(state) = states.borrow_mut().get_mut(&r_id_mouse) {
                if inside {
                    state.keyboard_focused = true;
                    cx.notify(view);
                } else if state.keyboard_focused {
                    state.keyboard_focused = false;
                    state.hovered_group = None;
                    cx.notify(view);
                }
            }
        });
    });

    // Tooltip handling (includes missing observations so gaps aren't silently dropped)
    if !menu_open
        && tip_alpha > 0.005
        && let Some(ix) = effective_hover.or(state.tip_last_group)
        && let Some((name, rows)) = crate::chart::hover_entries(chart, ix)
    {
        let active_rows: Vec<(usize, String, String, bool, bool)> = rows
            .into_iter()
            .filter(|(si, _, _)| active_series.get(*si).copied().unwrap_or(true))
            .map(|(si, s_name, val)| {
                let hi = chart.series.get(si).is_some_and(|s| s.highlight);
                match val {
                    Some(v) => (si, s_name, v, hi, false),
                    None => (si, s_name, "Missing".to_string(), hi, true),
                }
            })
            .collect();

        if !active_rows.is_empty() {
            paint_chart_tip(
                &name,
                &active_rows,
                &mut state,
                tip_alpha,
                origin,
                left,
                top,
                plot_w,
                slot,
                ix,
                reduced,
                now,
                &mut needs_refresh,
                t,
                window,
                cx,
            );
        }
    }

    // Persist state updates
    CHART_STATES.with(|states| {
        states.borrow_mut().insert(row_id.to_string(), state);
    });

    if needs_refresh {
        window.request_animation_frame();
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_chart_tip(
    name: &str,
    rows: &[(usize, String, String, bool, bool)],
    state: &mut ChartState,
    tip_alpha: f32,
    origin: gpui::Point<Pixels>,
    left: f32,
    top: f32,
    plot_w: f32,
    slot: f32,
    ix: usize,
    reduced: bool,
    now: Instant,
    needs_refresh: &mut bool,
    t: Tokens,
    window: &mut gpui::Window,
    cx: &mut gpui::App,
) {
    if tip_alpha <= 0.005 {
        return;
    }

    const PAD_Y: f32 = 8.;
    const PAD_X: f32 = 10.;
    const ROW: f32 = 18.;
    const SWATCH: f32 = 7.;
    const GAP: f32 = 12.;

    let shape = |text: &str, size: f32, color: Hsla, bold: bool, window: &mut gpui::Window| {
        let mut font = gpui::font(crate::style::SANS);
        if bold {
            font.weight = gpui::FontWeight::SEMIBOLD;
        }
        font.features = gpui::FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)]));
        let run = TextRun {
            len: text.len(),
            font,
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        window.text_system().shape_line(
            SharedString::from(text.to_string()),
            px(size),
            &[run],
            None,
        )
    };

    let max_w = (plot_w - 16.).max(130.);
    let max_w_bits = max_w.to_bits();
    let tip_cache_valid = state.tip_cache.as_ref().is_some_and(|c_tip| {
        c_tip.ix == ix
            && c_tip.max_w_bits == max_w_bits
            && c_tip.text_color == t.text
            && c_tip.muted_color == t.text_muted
            && c_tip.head_text == name
            && c_tip.rows.len() == rows.len()
            && c_tip.rows.iter().zip(rows).all(|(a, (si, n, v, hi, missing))| {
                a.si == *si
                    && a.raw_name == *n
                    && a.value_text == *v
                    && a.highlight == *hi
                    && a.missing == *missing
            })
    });

    let tip_cache = if tip_cache_valid {
        state.tip_cache.as_ref().unwrap().clone()
    } else {
        let value_lines: Vec<gpui::ShapedLine> = rows
            .iter()
            .map(|(_, _, v, _, missing)| {
                let col = if *missing { t.text_faint } else { t.text };
                shape(v, 11.5, c(col), !*missing, window)
            })
            .collect();
        let value_w = value_lines
            .iter()
            .map(|line| f32::from(line.width))
            .fold(0., f32::max);
        let name_room = max_w - 2. * PAD_X - SWATCH - 6. - GAP - value_w;

        let fit = |text: &str, window: &mut gpui::Window| -> (String, gpui::ShapedLine) {
            let full = shape(text, 11.5, c(t.text_muted), false, window);
            if f32::from(full.width) <= name_room {
                return (text.to_string(), full);
            }
            let mut cut: String = text.to_string();
            while !cut.is_empty() {
                cut.pop();
                let candidate = format!("{}…", cut.trim_end());
                let shaped = shape(&candidate, 11.5, c(t.text_muted), false, window);
                if f32::from(shaped.width) <= name_room {
                    return (candidate, shaped);
                }
            }
            let ellipsis = "…".to_string();
            let shaped = shape(&ellipsis, 11.5, c(t.text_muted), false, window);
            (ellipsis, shaped)
        };

        let mut name_w = 0.0_f32;
        let mut cached_rows = Vec::with_capacity(rows.len());
        for ((si, raw_name, value_text, highlight, missing), value_line) in
            rows.iter().zip(value_lines)
        {
            let (fitted_name, name_line) = fit(raw_name, window);
            name_w = name_w.max(f32::from(name_line.width));
            let value_w = f32::from(value_line.width);
            cached_rows.push(CachedTipRow {
                si: *si,
                raw_name: raw_name.clone(),
                fitted_name,
                value_text: value_text.clone(),
                highlight: *highlight,
                missing: *missing,
                name_line,
                value_line,
                value_w,
            });
        }
        let head_line = shape(name, 12., c(t.text), true, window);
        let head_w = f32::from(head_line.width);
        let body_w = SWATCH + 6. + name_w + GAP + value_w;
        let target_wide = (head_w.max(body_w) + 2. * PAD_X).clamp(130., max_w);
        let high = PAD_Y * 2. + ROW * (rows.len() + 1) as f32;
        let rc = std::rc::Rc::new(ChartTipCache {
            ix,
            max_w_bits,
            text_color: t.text,
            muted_color: t.text_muted,
            head_text: name.to_string(),
            head_line,
            rows: cached_rows,
            target_wide,
            high,
        });
        state.tip_cache = Some(rc.clone());
        rc
    };

    let target_wide = tip_cache.target_wide;
    let high = tip_cache.high;

    let at = left + slot * (ix as f32 + 0.5);
    let mut target_x = at + 12.;
    if target_x + target_wide > left + plot_w {
        target_x = (at - target_wide - 12.).max(left);
    }

    let instant_move = reduced || state.keyboard_focused;
    if state.tip_x.target <= 0.0 || instant_move {
        state.tip_x.snap(target_x, now);
    } else {
        state.tip_x.set(target_x, now, false);
    }
    if state.tip_w.target <= 0.0 || instant_move {
        state.tip_w.snap(target_wide, now);
    } else {
        state.tip_w.set(target_wide, now, false);
    }

    let (base_x, x_moving) = state.tip_x.value(now);
    let (wide, w_moving) = state.tip_w.value(now);
    if x_moving || w_moving {
        *needs_refresh = true;
    }

    let (dx, dy) = if instant_move {
        (0., 0.)
    } else {
        let dir = if target_x >= at { -4.0 } else { 4.0 };
        (dir * (1.0 - tip_alpha), (1.0 - tip_alpha) * 2.5)
    };
    let x = base_x + dx;
    let y = top + 4. + dy;

    // Minimal shadow
    window.paint_quad(
        gpui::fill(
            gpui::Bounds::new(shift(origin, x, y + 2.), gpui::size(px(wide), px(high))),
            c(t.shadow).opacity(0.18 * tip_alpha),
        )
        .corner_radii(px(9.)),
    );

    // Solid surface one tone step up (`c(t.surface)`) with a hairline border, radius 8px
    window.paint_quad(
        gpui::fill(
            gpui::Bounds::new(shift(origin, x, y), gpui::size(px(wide), px(high))),
            c(t.surface).opacity(tip_alpha),
        )
        .corner_radii(px(8.))
        .border_widths(px(1.))
        .border_color(c(t.border).opacity(0.6 * tip_alpha)),
    );

    let resting_alpha = tip_alpha >= 0.995;
    let line_y = |row: usize| y + PAD_Y + row as f32 * ROW;
    if resting_alpha {
        let _ = tip_cache.head_line.paint(
            shift(origin, x + PAD_X, line_y(0)),
            px(ROW),
            TextAlign::Left,
            None,
            window,
            cx,
        );
    } else {
        let _ = shape(name, 12., c(t.text).opacity(tip_alpha), true, window).paint(
            shift(origin, x + PAD_X, line_y(0)),
            px(ROW),
            TextAlign::Left,
            None,
            window,
            cx,
        );
    }

    for (row, r) in tip_cache.rows.iter().enumerate() {
        let ly = line_y(row + 1);
        let swatch_bounds = gpui::Bounds::new(
            shift(origin, x + PAD_X, ly + (ROW - SWATCH) / 2.),
            gpui::size(px(SWATCH), px(SWATCH)),
        );
        if r.missing {
            window.paint_quad(
                gpui::outline(
                    swatch_bounds,
                    c(t.text_faint).opacity(tip_alpha),
                    gpui::BorderStyle::Solid,
                )
                .corner_radii(px(2.)),
            );
        } else {
            window.paint_quad(
                gpui::fill(swatch_bounds, series_color(t, r.si, r.highlight).opacity(tip_alpha))
                    .corner_radii(px(2.)),
            );
        }
        if resting_alpha {
            let _ = r.name_line.paint(
                shift(origin, x + PAD_X + SWATCH + 6., ly),
                px(ROW),
                TextAlign::Left,
                None,
                window,
                cx,
            );
            let vx = x + wide - PAD_X - r.value_w;
            let _ = r.value_line.paint(
                shift(origin, vx, ly),
                px(ROW),
                TextAlign::Left,
                None,
                window,
                cx,
            );
        } else {
            let _ = shape(
                &r.fitted_name,
                11.5,
                c(t.text_muted).opacity(tip_alpha),
                false,
                window,
            )
            .paint(
                shift(origin, x + PAD_X + SWATCH + 6., ly),
                px(ROW),
                TextAlign::Left,
                None,
                window,
                cx,
            );
            let vx = x + wide - PAD_X - r.value_w;
            let val_col = if r.missing { t.text_faint } else { t.text };
            let _ = shape(
                &r.value_text,
                11.5,
                c(val_col).opacity(tip_alpha),
                !r.missing,
                window,
            )
            .paint(
                shift(origin, vx, ly),
                px(ROW),
                TextAlign::Left,
                None,
                window,
                cx,
            );
        }
    }
}

/// A mermaid diagram scaled to fit its bounds, centered. Inline the bounds
/// already have its aspect ratio; the lightbox hands it the whole window.
pub fn mermaid_canvas(
    source: String,
    t: Tokens,
    view: &'static str,
    on_action: OnRowAction,
) -> gpui::Canvas<Vec<(gpui::Hitbox, String)>> {
    // Where the diagram lands in `bounds`: scaled to fit, centered in lightbox, top-anchored inline.
    let fit = move |source: &str, bounds: gpui::Bounds<Pixels>| {
        let (w, h) = crate::mermaid::size(source)?;
        // Layout already applied column padding and scale. Paint to the
        // canvas bounds; never overflow them (inline_scale's MIN_TEXT_SCALE
        // floor would clip node labels inside a narrow bubble).
        let s = if view == "inline" {
            (f32::from(bounds.size.width) / w).min(1.)
        } else {
            (f32::from(bounds.size.width) / w).min(f32::from(bounds.size.height) / h)
        };
        let size = gpui::size(px(w * s), px(h * s));
        let at = if view == "inline" {
            gpui::Bounds::new(
                gpui::point(
                    bounds.origin.x + (bounds.size.width - size.width) / 2.,
                    bounds.origin.y,
                ),
                size,
            )
        } else {
            gpui::Bounds::new(
                bounds.center() - gpui::point(size.width / 2., size.height / 2.),
                size,
            )
        };
        Some((s, at))
    };
    let at_source = source.clone();
    gpui::canvas(
        // One hitbox per node, so a node can be clicked.
        move |bounds, window, _| {
            let Some((s, at)) = fit(&at_source, bounds) else {
                return Vec::new();
            };
            crate::mermaid::nodes(&at_source, &t)
                .into_iter()
                .map(|(label, x, y, w, h)| {
                    let node = gpui::Bounds::new(
                        shift(at.origin, x * s, y * s),
                        gpui::size(px(w * s), px(h * s)),
                    );
                    (
                        window.insert_hitbox(node, gpui::HitboxBehavior::Normal),
                        label,
                    )
                })
                .collect()
        },
        move |bounds, nodes, window, _| {
            clickable_nodes(nodes, on_action.clone(), window);
            let Some((s, at)) = fit(&source, bounds) else {
                return;
            };
            let Some((w, _)) = crate::mermaid::size(&source) else {
                return;
            };
            let raster = crate::mermaid::raster(&source, &t, w * s * window.scale_factor(), view);
            if let Some(stale) = raster.stale {
                let _ = window.drop_image(stale);
            }
            if raster.pending {
                window.request_animation_frame();
            }
            if let Some((_, image)) = raster.image {
                let _ = window.paint_image(at, at, Default::default(), image, 0, false);
            }
        },
    )
}

/// A small text button in a diagram's header bar (and the lightbox toolbar).
pub fn bar_button(
    id: String,
    icon: Icon,
    label: &'static str,
    color: u32,
    t: Tokens,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(ElementId::Name(id.into()))
        .h(zpx(22.))
        .px_2()
        .flex()
        .flex_row()
        .items_center()
        .gap_1()
        .rounded_full()
        .cursor_pointer()
        .text_color(c(color))
        .hover(|s| s.text_color(c(t.text)))
        .hover_fade(c(t.hover), Some(c(t.selected)))
        .child(icon.el(zpx(11.)))
        .when(!label.is_empty(), |d| d.child(label))
}

fn message_rows(items: &[TranscriptRowItem], ix: usize) -> Option<&[TranscriptRowItem]> {
    let item = items.get(ix)?;
    let id = &item.message_id;
    if items.get(ix + 1).is_some_and(|next| next.message_id == *id) {
        return None;
    }
    let start = items[..ix]
        .iter()
        .rposition(|r| r.message_id != *id)
        .map_or(0, |p| p + 1);
    Some(&items[start..=ix])
}

pub(crate) fn has_message_actions(items: &[TranscriptRowItem], ix: usize) -> bool {
    message_rows(items, ix).is_some_and(|rows| {
        rows.iter().any(|r| {
            r.leaving.is_none()
                && (block_has_markdown(&r.block) || bubble_image(&r.block).is_some())
        })
    })
}

pub(crate) fn message_image(items: &[TranscriptRowItem], ix: usize) -> Option<String> {
    message_rows(items, ix)?
        .iter()
        .filter(|r| r.leaving.is_none())
        .find_map(|r| bubble_image(&r.block))
}

fn block_has_markdown(block: &TranscriptBlock) -> bool {
    match block {
        TranscriptBlock::Rich { spec, .. } => matches!(
            spec["component"].as_str(),
            Some("composition" | "statistics" | "table" | "dashboard")
        ),
        TranscriptBlock::DecisionBrief { .. }
        | TranscriptBlock::Tests { .. }
        | TranscriptBlock::Compare { .. }
        | TranscriptBlock::Steps { .. }
        | TranscriptBlock::Callout { .. } => true,
        TranscriptBlock::UserMessage { text, blocks, .. } => {
            !text.trim().is_empty() || blocks.iter().any(block_has_markdown)
        }
        TranscriptBlock::Paragraph { .. }
        | TranscriptBlock::Heading { .. }
        | TranscriptBlock::Quote { .. }
        | TranscriptBlock::Code { .. }
        | TranscriptBlock::List { .. }
        | TranscriptBlock::Table { .. }
        | TranscriptBlock::Rule { .. }
        | TranscriptBlock::Chart { .. } => true,
        TranscriptBlock::Interim(_) => false,
        _ => false,
    }
}

/// The text of the message `items[ix]` ends, as Markdown; `None` when the
/// next row is still the same message or it has no text (tools, images).
pub fn message_text(items: &[TranscriptRowItem], ix: usize) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    for item in message_rows(items, ix)?
        .iter()
        .filter(|r| r.leaving.is_none())
    {
        if item.table_part.as_ref().is_some_and(|part| !part.first)
            && let TranscriptBlock::Table { rows, .. } = &item.block
            && let Some(table) = parts.last_mut()
        {
            for cells in rows {
                table.push('\n');
                table.push_str(&markdown_table_row(cells));
            }
        } else if let Some(text) = block_markdown(&item.block) {
            parts.push(text);
        }
    }
    (!parts.is_empty()).then(|| parts.join("\n\n"))
}

fn markdown_table_row(cells: &[Inline]) -> String {
    format!(
        "| {} |",
        cells
            .iter()
            .map(|c| c.text.as_str())
            .collect::<Vec<_>>()
            .join(" | ")
    )
}

pub(crate) fn block_markdown(block: &TranscriptBlock) -> Option<String> {
    Some(match block {
        TranscriptBlock::UserMessage { text, blocks, .. } => {
            if !text.trim().is_empty() {
                text.clone()
            } else {
                blocks
                    .iter()
                    .filter_map(block_markdown)
                    .collect::<Vec<_>>()
                    .join("\n\n")
            }
        }
        TranscriptBlock::Paragraph { content, .. } => content.clone(),
        TranscriptBlock::Heading { level, content, .. } => {
            format!("{} {content}", "#".repeat(*level as usize))
        }
        TranscriptBlock::Quote { content, .. } => content
            .lines()
            .map(|l| format!("> {l}"))
            .collect::<Vec<_>>()
            .join("\n"),
        TranscriptBlock::Code {
            language, content, ..
        } => format!("```{}\n{content}\n```", language.as_deref().unwrap_or("")),
        TranscriptBlock::List { items, .. } => items
            .iter()
            .map(|it| {
                let task = match it.task {
                    Some(true) => "[x] ",
                    Some(false) => "[ ] ",
                    None => "",
                };
                format!("{}{} {task}{}", "  ".repeat(it.depth), it.marker, it.text)
            })
            .collect::<Vec<_>>()
            .join("\n"),
        TranscriptBlock::Table { header, rows, .. } => std::iter::once(markdown_table_row(header))
            .chain(std::iter::once(format!(
                "|{}",
                " --- |".repeat(header.len().max(1))
            )))
            .chain(rows.iter().map(|r| markdown_table_row(r)))
            .collect::<Vec<_>>()
            .join("\n"),
        TranscriptBlock::Rule { .. } => "---".into(),
        TranscriptBlock::Chart {
            replaces: Some(table),
            ..
        } => return block_markdown(table),
        TranscriptBlock::Chart { chart, .. } => return Some(chart.to_markdown()),
        TranscriptBlock::Rich { spec, .. } if spec["component"] == "composition" => {
            rich::composition::markdown(&spec["root"])
        }
        TranscriptBlock::Rich { spec, .. }
            if matches!(
                spec["component"].as_str(),
                Some("statistics" | "table" | "dashboard")
            ) =>
        {
            rich::markdown_card(spec)
        }
        TranscriptBlock::Tests { run, .. } => {
            let mut out = if run.not_run > 0 {
                format!(
                    "Tests (agent-reported, not verified by Keel): {} passed, {} failed, {} skipped, {} not run.",
                    run.passed, run.failed, run.skipped, run.not_run
                )
            } else {
                format!(
                    "Tests (agent-reported, not verified by Keel): {} passed, {} failed, {} skipped.",
                    run.passed, run.failed, run.skipped
                )
            };
            for failure in &run.failures {
                out.push_str(&format!("\n- {failure}"));
            }
            out
        }
        TranscriptBlock::Compare { columns, .. } => columns
            .iter()
            .map(|col| {
                let mut lines = vec![format!(
                    "**{}**{}",
                    col.title,
                    if col.recommended { " (recommended)" } else { "" }
                )];
                if let Some(summary) = &col.summary {
                    lines.push(summary.clone());
                }
                lines.extend(col.points.iter().map(|p| format!("- {p}")));
                lines.join("\n")
            })
            .collect::<Vec<_>>()
            .join("\n\n"),
        TranscriptBlock::Steps { steps, .. } => steps
            .items
            .iter()
            .enumerate()
            .map(|(i, s)| format!("{}. {s}", i + 1))
            .collect::<Vec<_>>()
            .join("\n"),
        TranscriptBlock::Callout { callout, .. } => {
            let label = match callout.kind {
                crate::callout::Kind::Warning => "Warning",
                crate::callout::Kind::Note => "Note",
            };
            format!("> **{label}:** {}", callout.text)
        }
        TranscriptBlock::DecisionBrief { brief, .. } => decision_brief::copy_text(brief),
        // The narration between steps is part of the trace, not the answer:
        // Copy gives the same text whether the fold is open or closed.
        TranscriptBlock::Interim(_) => return None,
        _ => return None,
    })
}

/// "Copied" key for a diagram's image copy; its code copy uses the row id.
pub fn image_copy_key(row_id: &str) -> String {
    format!("{row_id}#image")
}

/// Stacked Copy / Check icon that crossfades with a centered micro-scale when
/// entering and exiting the copied state, driving animation frames only while moving.
pub fn copy_swap_icon(
    copied: bool,
    copied_at: Option<std::time::Instant>,
    size: Pixels,
    t: Tokens,
    reduced: bool,
) -> AnyElement {
    let look = crate::motion::copy_swap_look(copied, copied_at, std::time::Instant::now(), reduced);
    let layer = |icon: Icon, opacity: f32, scale: f32| {
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .opacity(opacity)
            .child(
                icon.el(size)
                    .with_transformation(gpui::Transformation::scale(gpui::size(scale, scale))),
            )
    };
    let mut stack = div().relative().flex_none().size(size);
    if look.copy_opacity > 0. {
        stack = stack.child(layer(Icon::Copy, look.copy_opacity, look.copy_scale));
    }
    if look.check_opacity > 0. {
        stack = stack.child(
            layer(Icon::Check, look.check_opacity, look.check_scale).text_color(c(t.accent)),
        );
    }
    if look.animating {
        stack = stack.child(
            gpui::canvas(
                |_, _, _| (),
                |_, _, window, _| window.request_animation_frame(),
            )
            .absolute()
            .inset_0(),
        );
    }
    stack.into_any_element()
}

fn diagram_header(
    item: &TranscriptRowItem,
    title: &str,
    copied: bool,
    copied_at: Option<std::time::Instant>,
    menu_open: bool,
    menu_exit: Option<u64>,
    menu_ix: usize,
    keyboard_opened: bool,
    reduced: bool,
    group: gpui::SharedString,
    on_action: OnRowAction,
    row_id: String,
    source: String,
    t: Tokens,
) -> gpui::Div {
    let id = item.row_id();
    let badge = div()
        .min_w_0()
        .flex_1()
        .flex()
        .flex_row()
        .items_center()
        .gap(zpx(8.))
        .t_caption()
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(c(t.text_muted))
        .child(Icon::Network.el(zpx(14.)))
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(zpx(12.))
                .child(title.to_string()),
        );

    let (open_id, open_src) = (row_id.clone(), source.clone());
    let open = on_action.clone();
    let expand_btn = div()
        .id(ElementId::Name(format!("expand-{}", id).into()))
        .role(gpui::Role::Button)
        .focusable()
        .tab_stop(true)
        .aria_label("Expand diagram")
        .flex_none()
        .size(zpx(28.))
        .rounded(crate::style::r_sm())
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .text_color(c(t.text_muted))
        .hover_fade(c(t.hover), Some(c(t.selected)))
        .hover(move |s| s.text_color(c(t.text)))
        .on_click(move |_, _, cx| {
            open(
                RowAction::OpenDiagram {
                    row_id: open_id.clone(),
                    source: open_src.clone(),
                },
                cx,
            );
        })
        .keel_tooltip(move |_, cx| cx.new(|_| crate::view::Tip::new("Expand", t)).into())
        .child(Icon::Expand.el(zpx(13.)));

    let copy_trigger = copy_dropdown(
        id,
        row_id,
        source,
        copied,
        copied_at,
        menu_open,
        menu_exit,
        menu_ix,
        keyboard_opened,
        reduced,
        t,
        on_action,
    );

    let toolbar_actions = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(zpx(4.))
        .child(expand_btn)
        .child(copy_trigger);

    let reveal = reveal_on_hover_curved(
        format!("diagram-actions-{}", id),
        group,
        if menu_open || copied { 1. } else { 0. },
        1.,
        std::time::Duration::from_millis(150),
        std::time::Duration::from_millis(100),
        toolbar_actions,
    );

    div()
        .h(zpx(36.))
        .px_4()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .child(badge)
        .child(reveal)
}

fn copy_dropdown(
    id: &str,
    row_id: String,
    source: String,
    copied: bool,
    copied_at: Option<std::time::Instant>,
    menu_open: bool,
    menu_exit: Option<u64>,
    menu_ix: usize,
    keyboard_opened: bool,
    reduced: bool,
    t: Tokens,
    on_action: OnRowAction,
) -> impl IntoElement {
    let action_copy_code = on_action.clone();
    let action_copy_img = on_action.clone();
    let action_close = on_action.clone();
    let action_toggle = on_action.clone();
    let (c_row, c_src) = (row_id.clone(), source.clone());
    let (i_row, i_src) = (row_id.clone(), source.clone());
    let t_row = row_id;

    let trigger = div()
        .id(ElementId::Name(format!("copy-trigger-{id}").into()))
        .flex_none()
        .size(zpx(28.))
        .rounded(crate::style::r_sm())
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .text_color(c(t.text_muted))
        .hover_fade(c(t.hover), Some(c(t.selected)))
        .hover(move |s| s.text_color(c(t.text)))
        .on_click(move |_, _, cx| {
            action_toggle(
                RowAction::ToggleDiagramMenu {
                    row_id: t_row.clone(),
                },
                cx,
            );
        })
        .keel_tooltip(move |_, cx| {
            let tip = if copied { "Copied" } else { "Copy" };
            cx.new(|_| crate::view::Tip::new(tip, t)).into()
        })
        .child(copy_swap_icon(copied, copied_at, zpx(13.), t, reduced));

    let selected_code = keyboard_opened && menu_ix == 0;
    let selected_img = keyboard_opened && menu_ix == 1;

    let menu = if menu_open || menu_exit.is_some() {
        let menu_el = div()
            .id(ElementId::Name(format!("copy-menu-{id}").into()))
            .w(zpx(136.))
            .when(menu_open, |menu| menu.occlude())
            .p(zpx(3.))
            .flex()
            .flex_col()
            .gap_0p5()
            .bg(c(t.floating))
            .rounded(crate::style::r_md())
            .border_1()
            .border_color(c(t.border).opacity(0.20))
            .shadow(vec![gpui::BoxShadow {
                color: c(t.shadow).opacity(0.35),
                offset: gpui::point(zpx(0.), zpx(4.)),
                blur_radius: zpx(10.),
                spread_radius: zpx(-2.),
                inset: false,
            }])
            .when(menu_open, |menu| {
                menu.on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            })
            .on_mouse_down_out(move |_, _, cx| {
                if menu_open {
                    action_close(RowAction::CloseDiagramMenu, cx);
                }
            })
            .child(dropdown_row(
                format!("copy-code-{id}"),
                Icon::Code,
                "Copy as code",
                selected_code,
                t,
                move |_, _, cx| {
                    if !menu_open { return; }
                    action_copy_code(
                        RowAction::Copy {
                            row_id: c_row.clone(),
                            content: c_src.clone(),
                        },
                        cx,
                    );
                },
            ))
            .child(dropdown_row(
                format!("copy-image-{id}"),
                Icon::Image,
                "Copy as image",
                selected_img,
                t,
                move |_, _, cx| {
                    if !menu_open { return; }
                    action_copy_img(
                        RowAction::CopyImage {
                            row_id: i_row.clone(),
                            source: i_src.clone(),
                            tokens: t,
                        },
                        cx,
                    );
                },
            ));

        Some(anchored_copy_dropdown(
            menu_el,
            &format!("inline-copy-{id}"),
            zpx(32.),
            menu_exit,
            reduced || (keyboard_opened && menu_exit.is_none()),
            1,
        ))
    } else {
        None
    };

    div().relative().flex_none().child(trigger).children(menu)
}

fn dropdown_row(
    id: String,
    icon: Icon,
    label: &'static str,
    selected: bool,
    t: Tokens,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(ElementId::Name(id.into()))
        .h(zpx(26.))
        .px_2()
        .rounded(crate::style::r_sm())
        .flex()
        .flex_row()
        .items_center()
        .gap(zpx(6.))
        .cursor_pointer()
        .text_size(zpx(12.))
        .font_weight(gpui::FontWeight::NORMAL)
        .text_color(c(t.text))
        .when(selected, |d| d.bg(c(t.selected)))
        .when(!selected, |d| d.hover_fade(c(t.hover), Some(c(t.selected))))
        .when(selected, |d| d.active(|s| s.opacity(crate::style::PRESS_OPACITY)))
        .on_click(on_click)
        .child(
            div()
                .w(zpx(14.))
                .flex_none()
                .flex()
                .justify_center()
                .text_color(c(t.text_muted))
                .child(icon.el(zpx(12.))),
        )
        .child(div().whitespace_nowrap().child(label))
}

/// Header bar: subtle title badge on the left, floating segmented pill on the right.
fn diagram_bar(
    item: &TranscriptRowItem,
    label: &str,
    copied: Option<&str>,
    on_action: OnRowAction,
    row_id: String,
    text: String,
    mermaid: Option<Tokens>,
    t: Tokens,
) -> gpui::Div {
    let id = item.row_id();
    let code_copied = copied == Some(row_id.as_str());
    let image_copied = copied == Some(image_copy_key(&row_id).as_str());
    let tint = |done: bool| if done { t.success } else { t.text_faint };

    let display_label = if label == "mermaid" {
        "Diagram".to_string()
    } else {
        label.to_string()
    };
    let badge = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(zpx(8.))
        .t_caption()
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(c(t.text_muted))
        .child(Icon::Network.el(zpx(14.)))
        .child(display_label);

    let actions = div()
        .flex()
        .flex_row()
        .items_center()
        .gap_0p5()
        .p_0p5()
        .rounded_full()
        .bg(c(t.surface))
        .border_1()
        .border_color(c(t.border));

    let actions = match mermaid {
        Some(tokens) => {
            let (open, image) = (on_action.clone(), on_action.clone());
            let (open_id, open_src, image_id, image_src) =
                (row_id.clone(), text.clone(), row_id.clone(), text.clone());
            actions
                .child(
                    bar_button(
                        format!("expand-{id}"),
                        Icon::Expand,
                        "Expand",
                        t.text_faint,
                        t,
                    )
                    .on_click(move |_, _, cx| {
                        open(
                            RowAction::OpenDiagram {
                                row_id: open_id.clone(),
                                source: open_src.clone(),
                            },
                            cx,
                        )
                    }),
                )
                .child(
                    bar_button(
                        format!("copy-image-{id}"),
                        if image_copied {
                            Icon::Check
                        } else {
                            Icon::Copy
                        },
                        if image_copied { "Copied" } else { "Copy image" },
                        tint(image_copied),
                        t,
                    )
                    .on_click(move |_, _, cx| {
                        image(
                            RowAction::CopyImage {
                                row_id: image_id.clone(),
                                source: image_src.clone(),
                                tokens,
                            },
                            cx,
                        )
                    }),
                )
        }
        None => actions,
    };
    let code_label = match (code_copied, mermaid.is_some()) {
        (true, _) => "Copied",
        (false, true) => "Copy code",
        (false, false) => "Copy",
    };
    let actions = actions.child(
        bar_button(
            format!("copy-{id}"),
            if code_copied { Icon::Check } else { Icon::Copy },
            code_label,
            tint(code_copied),
            t,
        )
        .on_click(move |_, _, cx| {
            on_action(
                RowAction::Copy {
                    row_id: row_id.clone(),
                    content: text.clone(),
                },
                cx,
            )
        }),
    );

    div()
        .h(zpx(32.))
        .px_3()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .t_caption()
        .text_color(c(t.text_faint))
        .child(badge)
        .child(actions)
}

fn paint_diagram(
    diagram: &crate::diagram::Diagram,
    placed: &crate::diagram::Placed,
    origin: gpui::Point<Pixels>,
    t: Tokens,
    window: &mut gpui::Window,
    cx: &mut gpui::App,
) {
    let ink = c(t.text);
    let faint = c(t.text_faint);
    let fill = c(t.surface);
    let border = c(t.border);
    let accent = c(t.accent);
    let box_of = |id: &str| placed.nodes.get(id).copied();
    for edge in &diagram.edges {
        let Some((x1, y1, w1, h1)) = box_of(&edge.from) else {
            continue;
        };
        let Some((x2, y2, w2, h2)) = box_of(&edge.to) else {
            continue;
        };
        let back = y2 + h2 <= y1 + 4.;
        let vertical =
            !back && y2 >= y1 + h1 - 4. && (x1 - x2).abs() < (y2 - (y1 + h1)).abs().max(8.);
        let (ax, ay, bx, by, dir) = if back {
            (
                x1,
                y1 + h1 / 2.,
                x2,
                y2 + h2 / 2.,
                crate::diagram::Dir::Left,
            )
        } else if vertical {
            (
                x1 + w1 / 2.,
                y1 + h1,
                x2 + w2 / 2.,
                y2,
                crate::diagram::Dir::Down,
            )
        } else if x2 >= x1 {
            (
                x1 + w1,
                y1 + h1 / 2.,
                x2,
                y2 + h2 / 2.,
                crate::diagram::Dir::Right,
            )
        } else {
            (
                x1,
                y1 + h1 / 2.,
                x2 + w2,
                y2 + h2 / 2.,
                crate::diagram::Dir::Left,
            )
        };
        if back {
            side_return(origin, ax, ay, bx, by, accent, window);
        } else {
            elbow(origin, ax, ay, bx, by, vertical, accent, window);
        }
        arrow_head(origin, bx, by, dir, accent, window);
        if !edge.label.is_empty() {
            paint_label(
                &edge.label,
                origin,
                (ax + bx) / 2. - 16.,
                (ay + by) / 2. - 14.,
                faint,
                window,
                cx,
            );
        }
    }
    for node in &diagram.nodes {
        let Some((x, y, w, h)) = box_of(&node.id) else {
            continue;
        };
        window.paint_quad(
            gpui::fill(
                gpui::Bounds::new(shift(origin, x, y), gpui::size(px(w), px(h))),
                fill,
            )
            .corner_radii(px(8.))
            .border_widths(px(1.))
            .border_color(border),
        );
        paint_label(
            &node.label,
            origin,
            x + 8.,
            y + (h - 14.) / 2.,
            ink,
            window,
            cx,
        );
    }
}

/// Diagram nodes as click targets: a pointer over each, and a click starts a
/// question about that node in the composer.
fn clickable_nodes(
    nodes: Vec<(gpui::Hitbox, String)>,
    on_action: OnRowAction,
    window: &mut gpui::Window,
) {
    for (hitbox, _) in &nodes {
        window.set_cursor_style(gpui::CursorStyle::PointingHand, hitbox);
    }
    window.on_mouse_event(move |event: &gpui::MouseDownEvent, phase, window, cx| {
        if phase != gpui::DispatchPhase::Bubble || event.button != gpui::MouseButton::Left {
            return;
        }
        if let Some((_, label)) = nodes.iter().find(|(hitbox, _)| hitbox.is_hovered(window)) {
            on_action(
                RowAction::AskAbout {
                    label: label.clone(),
                },
                cx,
            );
        }
    });
}

fn shift(origin: gpui::Point<Pixels>, x: f32, y: f32) -> gpui::Point<Pixels> {
    gpui::point(origin.x + px(x), origin.y + px(y))
}

/// A cycle edge goes out the left of the source and into the left of the target,
/// a few pixels off the column, instead of sweeping the whole pane.
fn side_return(
    origin: gpui::Point<Pixels>,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    color: Hsla,
    window: &mut gpui::Window,
) {
    let rail = x1.min(x2) - 14.;
    let mut path = gpui::PathBuilder::stroke(px(1.25));
    path.move_to(shift(origin, x1, y1));
    path.line_to(shift(origin, rail, y1));
    path.line_to(shift(origin, rail, y2));
    path.line_to(shift(origin, x2, y2));
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

fn elbow(
    origin: gpui::Point<Pixels>,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    vertical: bool,
    color: Hsla,
    window: &mut gpui::Window,
) {
    let mut path = gpui::PathBuilder::stroke(px(1.25));
    path.move_to(shift(origin, x1, y1));
    if vertical {
        let mid = (y1 + y2) / 2.;
        path.line_to(shift(origin, x1, mid));
        path.line_to(shift(origin, x2, mid));
    } else {
        let mid = (x1 + x2) / 2.;
        path.line_to(shift(origin, mid, y1));
        path.line_to(shift(origin, mid, y2));
    }
    path.line_to(shift(origin, x2, y2));
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

fn arrow_head(
    origin: gpui::Point<Pixels>,
    x: f32,
    y: f32,
    dir: crate::diagram::Dir,
    color: Hsla,
    window: &mut gpui::Window,
) {
    let (dx, dy) = match dir {
        crate::diagram::Dir::Right => (1., 0.),
        crate::diagram::Dir::Left => (-1., 0.),
        crate::diagram::Dir::Down => (0., 1.),
        crate::diagram::Dir::Up => (0., -1.),
    };
    let back = (x - dx * 7., y - dy * 7.);
    let mut path = gpui::PathBuilder::fill();
    path.move_to(shift(origin, x, y));
    path.line_to(shift(origin, back.0 - dy * 3.5, back.1 + dx * 3.5));
    path.line_to(shift(origin, back.0 + dy * 3.5, back.1 - dx * 3.5));
    path.close();
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

fn paint_label(
    text: &str,
    origin: gpui::Point<Pixels>,
    x: f32,
    y: f32,
    color: Hsla,
    window: &mut gpui::Window,
    cx: &mut gpui::App,
) {
    let text: String = text.chars().take(crate::diagram::LABEL_CHARS).collect();
    if text.is_empty() {
        return;
    }
    let run = TextRun {
        len: text.len(),
        font: gpui::font(MONO),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = window
        .text_system()
        .shape_line(SharedString::from(text), px(12.), &[run], None);
    let _ = line.paint(
        shift(origin, x, y),
        px(16.),
        TextAlign::Left,
        None,
        window,
        cx,
    );
}

/// What a row is, for the space around it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Flow {
    Text,
    Heading(u8),
    Trace,
    /// Narration inside an open fold, among the trace lines.
    Note,
    Block,
}

fn flow(block: &TranscriptBlock) -> Flow {
    match block {
        TranscriptBlock::Paragraph { .. }
        | TranscriptBlock::List { .. }
        | TranscriptBlock::Quote { .. } => Flow::Text,
        TranscriptBlock::Heading { level, .. } => Flow::Heading(*level),
        TranscriptBlock::ToolGroup { .. }
        | TranscriptBlock::Reasoning { .. }
        | TranscriptBlock::Plan { .. }
        | TranscriptBlock::TraceNotes { .. }
        | TranscriptBlock::TurnSummary { .. }
        | TranscriptBlock::ToolOutcomeSummary { .. }
        | TranscriptBlock::Subagent { .. }
        | TranscriptBlock::SubagentGroup { .. } => Flow::Trace,
        TranscriptBlock::Interim(_) => Flow::Note,
        _ => Flow::Block,
    }
}

/// Prose line height (px at zoom 1): 22.5 on the 14 px body, about 1.6.
pub const PROSE_LINE: f32 = 22.5;
/// Reading measure for prose, in design pixels: the docked composer's width
/// (the reading column less `px_4` on each side). Code, tables, and trace
/// rows still use the whole column.
pub fn prose_max_w() -> f32 {
    f32::from(crate::style::column_content_max()) / crate::style::zoom()
}

/// Fraction of the reading column a chat bubble may occupy.
pub const BUBBLE_MAX_FRAC: f32 = 0.84;
/// Horizontal padding inside a bot / bot-DM bubble (`px_3p5`).
const BUBBLE_PAD_X: f32 = 14.;

fn teammate_outgoing_fill(t: Tokens) -> Option<u32> {
    if t == Tokens::dark() {
        Some(0x303843FF)
    } else if t == Tokens::light() {
        Some(0xE4E8EDFF)
    } else {
        // Preserve the theme's own outgoing treatment for a custom palette.
        None
    }
}

/// Detect the quote header written by the reply composer. Read the raw
/// message because the Markdown block flattens the header and quoted text.
fn compact_reply_quote(text: &str) -> Option<(&str, String)> {
    use pulldown_cmark::{Event, Parser, TagEnd};

    const MAX_CHARS: usize = 240;
    let (author, quote, _) = keel_proto::command::split_reply(text)?;
    let quote = quote
        .lines()
        .map(|line| line.strip_prefix("> ").unwrap_or_default())
        .collect::<Vec<_>>()
        .join("\n");
    if quote.trim().is_empty() {
        return None;
    }
    let mut plain = String::new();
    for event in Parser::new(&quote) {
        match event {
            Event::Text(text) | Event::Code(text) => plain.push_str(&text),
            Event::SoftBreak
            | Event::HardBreak
            | Event::End(
                TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::Item | TagEnd::CodeBlock,
            ) => plain.push(' '),
            _ => {}
        }
    }
    let plain = if plain.trim().is_empty() {
        &quote
    } else {
        &plain
    };
    let plain = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = plain.chars();
    let mut preview: String = chars.by_ref().take(MAX_CHARS).collect();
    if chars.next().is_some() && !preview.ends_with('…') {
        preview.push('…');
    }
    Some((author, preview))
}

pub(crate) fn bubble_image(block: &TranscriptBlock) -> Option<String> {
    let blocks = match block {
        TranscriptBlock::UserMessage { blocks, .. } => blocks.as_slice(),
        _ => std::slice::from_ref(block),
    };
    blocks.iter().find_map(|block| match block {
        TranscriptBlock::Images { items, .. } => {
            items.iter().find_map(|image| image.path.clone())
        }
        _ => None,
    })
}

pub(crate) const MESSAGE_ACTIONS_IN: std::time::Duration = std::time::Duration::from_millis(140);
pub(crate) const MESSAGE_ACTIONS_OUT: std::time::Duration = std::time::Duration::from_millis(100);

pub(crate) fn message_actions_button(
    row_id: String,
    t: Tokens,
    action: OnRowAction,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id("bubble-actions")
        .size(zpx(24.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(crate::style::r_md())
        .border_1()
        .border_color(gpui::transparent_black())
        .text_color(c(t.text_muted))
        .cursor_pointer()
        .hover(|s| s.bg(c(t.hover)).text_color(c(t.text)))
        .active(|s| s.bg(c(t.selected)))
        .focusable()
        .tab_stop(true)
        .focus_visible(|s| s.opacity(1.).border_color(c(t.accent)))
        .aria_label("Message actions")
        .keel_tooltip(move |_, cx| {
            cx.new(|_| crate::view::Tip::new("Message actions", t))
                .into()
        })
        .on_click(move |event, _, cx| {
            cx.stop_propagation();
            action(
                RowAction::BubbleMenu {
                    position: event.position(),
                    row_id: row_id.clone(),
                    keyboard: matches!(event, gpui::ClickEvent::Keyboard(_)),
                },
                cx,
            );
        })
        .child(Icon::Ellipsis.el(zpx(14.)))
}

fn message_context_menu(
    row: gpui::Stateful<gpui::Div>,
    item: &TranscriptRowItem,
    rc: &RowContext,
) -> gpui::Stateful<gpui::Div> {
    let action = rc.on_action.clone();
    let row_id = item.row_id().to_string();
    row.on_mouse_down(gpui::MouseButton::Right, move |event, _, cx| {
        cx.stop_propagation();
        action(
            RowAction::BubbleMenu {
                position: event.position,
                row_id: row_id.clone(),
                keyboard: false,
            },
            cx,
        );
    })
}

fn bubble_actions(
    bubble: gpui::Div,
    item: &TranscriptRowItem,
    rc: &RowContext,
) -> AnyElement {
    if !rc.bubble_menu || item.leaving.is_some() {
        return message_content_cap(bubble, item, rc).into_any_element();
    }
    let bubble = message_context_menu(bubble.id("message-bubble"), item, rc);
    if !block_has_markdown(&item.block) && bubble_image(&item.block).is_none() {
        return message_content_cap(bubble, item, rc).into_any_element();
    }

    let group = "bubble-actions-hover";
    let button = message_actions_button(item.row_id().to_string(), rc.tokens, rc.on_action.clone());
    let user = item.role == "user";
    let reveal = reveal_on_hover_curved(
        "bubble-actions-reveal",
        group,
        0.,
        1.,
        MESSAGE_ACTIONS_IN,
        MESSAGE_ACTIONS_OUT,
        button,
    )
    .animated_in_list();
    message_content_cap(div().relative().flex().flex_col(), item, rc)
        .id("bubble-with-actions")
        .hover_probe_outset(group, zpx(28.), px(0.))
        .child(bubble)
        .child(
            div()
                .absolute()
                .top(zpx(6.))
                .when(user, |d| d.right(relative(1.)).pr(zpx(4.)))
                .when(!user, |d| d.left(relative(1.)).pl(zpx(4.)))
                .child(reveal),
        )
        .into_any_element()
}

fn message_content_cap<D: Styled>(d: D, item: &TranscriptRowItem, rc: &RowContext) -> D {
    if rc.bot_theme.is_some()
        && item.role == "assistant"
        && !matches!(item.block, TranscriptBlock::UserMessage { .. })
    {
        // Attachments use the same reading measure as main-chat cards. Prose
        // still reads as a message, with the existing bounded bubble.
        return d.w_full().min_w_0();
    }
    bubble_cap(d, rc)
}

fn bubble_cap<D: Styled>(d: D, rc: &RowContext) -> D {
    match rc.bubble_max_w {
        Some(w) => d.max_w(px(w)),
        None => d.max_w(relative(BUBBLE_MAX_FRAC)),
    }
}

/// Design-pixel width of the mermaid / table card inside a bubble: the outer
/// cap less the bubble's own horizontal pad, then converted from window px.
fn bubble_inner_col(bubble_max_w: f32, zoom: f32) -> f32 {
    (bubble_max_w - BUBBLE_PAD_X * 2.).max(1.) / zoom.max(0.001)
}

/// Design-pixel width mermaid and tables should scale to. Inside a bubble
/// this is the card inside [`RowContext::bubble_max_w`], not the outer cap.
fn bubble_scale_w(rc: &RowContext, inside_bubble: bool) -> f32 {
    if inside_bubble {
        rc.bubble_max_w
            .map(|w| bubble_inner_col(w, crate::style::zoom()))
            .unwrap_or(rc.column_w)
    } else {
        rc.column_w
    }
}

/// Layout and scale a mermaid fence for a column `col` design-px wide.
/// Outside a bubble this is [`crate::mermaid::maybe_swap_direction`] plus
/// [`crate::mermaid::inline_scale`]. Inside a bubble, skip a TD→LR swap that
/// would overflow at [`crate::mermaid::MIN_TEXT_SCALE`], and shrink to the
/// card rather than clipping node labels.
fn mermaid_inline_layout(content: &str, col: f32, fit_tight: bool) -> (String, (f32, f32), f32) {
    let mut source = crate::mermaid::maybe_swap_direction(content, col).into_owned();
    let mut size = crate::mermaid::size(&source).unwrap_or((1., 1.));
    if !fit_tight {
        return (source, size, crate::mermaid::inline_scale(size, col));
    }
    let avail = (col - crate::mermaid::PAD * 2.).max(1.);
    if source != content && (avail / size.0).min(1.) < crate::mermaid::MIN_TEXT_SCALE {
        source = content.to_string();
        size = crate::mermaid::size(&source).unwrap_or((1., 1.));
    }
    let s = (avail / size.0).min(1.);
    (source, size, s)
}

/// Slack in a prose row's pre-layout height: the gap above it plus the row's
/// own padding. Tracks the paragraph rhythm so an entrance isn't short.
const PROSE_HEIGHT_FUDGE: f32 = 19.;

/// Space above a row, from what comes before it. Paragraphs and lists sit
/// about 0.8 of a line apart; code and tables a little further. Headings keep
/// more room above than below, scaled with that paragraph gap. Trace lines
/// stay tight among themselves and clear of the text around them.
pub fn row_gap(prev: Option<&TranscriptRowItem>, cur: &TranscriptRowItem) -> f32 {
    if cur.role == "user" {
        return 12.;
    }
    let Some(prev) = prev else { return 4. };
    if prev.role != cur.role {
        return 14.;
    }
    if matches!(cur.block, TranscriptBlock::DesignFrames { .. }) {
        return if prev.message_id == cur.message_id { 4. } else { 8. };
    }
    let first = prev.message_id != cur.message_id
        && flow(&prev.block) != Flow::Trace
        && flow(&cur.block) != Flow::Trace;
    match (flow(&prev.block), flow(&cur.block)) {
        // Chat-native heading & paragraph rhythm: tighter than long-form prose
        // while keeping clear visual grouping around headings and blocks.
        (_, Flow::Heading(level)) => match level {
            1 => 28.,
            2 => 22.,
            3 => 18.,
            _ => 15.,
        },
        (Flow::Heading(level), _) => match level {
            1 => 10.,
            2 => 8.,
            _ => 7.,
        },
        (Flow::Trace, Flow::Trace) => 2.,
        // Narration sits in the step list: a little air around it, tighter
        // than between paragraphs of the answer.
        (Flow::Trace | Flow::Note, Flow::Note) | (Flow::Note, Flow::Trace) => 6.,
        (Flow::Text, Flow::Text) if !first => 13.,
        (Flow::Text, Flow::Block) | (Flow::Block, Flow::Text) => 16.,
        // A new message's prose reads as its own block, a step past paragraphs.
        (Flow::Text, Flow::Text) => 18.,
        _ => 14.,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ChatRowMode {
    Main,
    TeamInbox,
    Direct,
}

fn chat_row_mode(rc: &RowContext) -> ChatRowMode {
    if rc.dm_gutter.is_some() {
        ChatRowMode::Direct
    } else if rc.bot_theme.is_some() {
        ChatRowMode::TeamInbox
    } else {
        ChatRowMode::Main
    }
}

fn chat_row_gap(
    prev: Option<&TranscriptRowItem>,
    cur: &TranscriptRowItem,
    mode: ChatRowMode,
) -> f32 {
    if cur.table_part.as_ref().is_some_and(|part| !part.first) {
        return 0.;
    }
    if mode == ChatRowMode::TeamInbox && matches!(cur.role.as_str(), "user" | "assistant") {
        return match prev {
            None => 4.,
            Some(p) if p.role != cur.role => 12.,
            Some(p)
                if matches!(p.block, TranscriptBlock::UserMessage { .. })
                    && matches!(cur.block, TranscriptBlock::UserMessage { .. }) => 2.,
            Some(_) => 6.,
        };
    }
    if mode != ChatRowMode::Direct {
        return row_gap(prev, cur);
    }
    // The full DM list passes the previous *visible* row. This gap is the
    // complete separation; neither row adds exterior top/bottom padding.
    let Some(prev) = prev else { return 0. };
    if prev.role != cur.role {
        return 16.;
    }
    let before = dm_row_kind(&prev.block);
    let after = dm_row_kind(&cur.block);
    if prev.message_id != cur.message_id {
        // Adjacent outgoing messages read as a single burst.
        return if cur.role == "user" && before == DmRowKind::Bubble && after == DmRowKind::Bubble {
            4.
        } else {
            12.
        };
    }
    match (before, after) {
        (DmRowKind::Bubble, DmRowKind::Bubble) => 4.,
        (DmRowKind::Bubble, _) | (_, DmRowKind::Bubble)
        | (DmRowKind::Support, _) | (_, DmRowKind::Support) => 8.,
        (DmRowKind::Card, DmRowKind::Card) => 12.,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DmRowKind {
    Bubble,
    Card,
    Support,
}

fn dm_row_kind(block: &TranscriptBlock) -> DmRowKind {
    match block {
        TranscriptBlock::UserMessage { .. } => DmRowKind::Bubble,
        TranscriptBlock::Shots { id, .. } if crate::turn::is_dm_work_previews(id) => {
            DmRowKind::Support
        }
        TranscriptBlock::Paragraph { .. }
        | TranscriptBlock::Heading { .. }
        | TranscriptBlock::Quote { .. }
        | TranscriptBlock::List { .. }
        | TranscriptBlock::Rule { .. }
        | TranscriptBlock::Interim(_)
        | TranscriptBlock::ToolOutcomeSummary { .. }
        | TranscriptBlock::Reasoning { .. }
        | TranscriptBlock::ToolGroup { .. }
        | TranscriptBlock::Plan { .. }
        | TranscriptBlock::TraceNotes { .. }
        | TranscriptBlock::TurnSummary { .. }
        | TranscriptBlock::SubagentGroup { .. }
        | TranscriptBlock::Subagent { .. } => DmRowKind::Support,
        _ => DmRowKind::Card,
    }
}

fn message_row_chrome<D: Styled>(row: D, rc: &RowContext) -> D {
    match rc.dm_gutter {
        Some(gutter) => row.px(gutter),
        None => row.px_4().pb(zpx(2.)),
    }
}

/// A bot's name header belongs to the first row of its message only. Trace,
/// reasoning, and answer rows share the message id, so they share one header.
fn bot_head_for(
    prev_message: Option<&str>,
    prev_role: Option<&str>,
    message: &str,
    role: &str,
) -> bool {
    prev_message != Some(message) || prev_role != Some(role)
}

pub(crate) fn is_main_agent_reply(item: &TranscriptRowItem, rc: &RowContext) -> bool {
    rc.bubble_menu
        && item.role == "assistant"
        && item.leaving.is_none()
        && rc.bot_theme.is_none()
        && !rc.bot_messages.contains_key(&item.message_id)
}

pub fn render_row(
    ix: usize,
    item: &TranscriptRowItem,
    prev: Option<&TranscriptRowItem>,
    rc: &RowContext,
) -> AnyElement {
    let reduced = rc.reduced;
    let rc = &RowContext {
        order: (ix as u64) << 20,
        ..rc.clone()
    };
    if is_hidden_bot_trace_row(item, rc) {
        return div()
            .id(ElementId::Name(format!("row-{}", item.row_id()).into()))
            .h(px(0.))
            .into_any_element();
    }
    let gap = chat_row_gap(prev, item, chat_row_mode(rc));
    // One bot name header per message, even when a trace or reasoning row
    // precedes the answer bubble. Repeating it after every trace looked like
    // two different bots answered the same turn.
    let bot_head = bot_head_for(
        prev.map(|p| p.message_id.as_str()),
        prev.map(|p| p.role.as_str()),
        &item.message_id,
        &item.role,
    );
    let reply_dy = item.reply_dy(rc.now, reduced);
    let row = render_row_body_with_head(item, rc, bot_head)
        .pt(zpx(gap))
        // The normal row's bottom inset belongs only at the end of a table.
        .when(item.table_part.as_ref().is_some_and(|part| !part.last), |row| row.pb(px(0.)))
        .opacity(item.reply_opacity(rc.now, reduced))
        .when(reply_dy > 0.01, |d| d.relative().top(zpx(reply_dy)))
        .when(
            is_main_agent_reply(item, rc)
                && (block_has_markdown(&item.block) || bubble_image(&item.block).is_some()),
            |row| message_context_menu(row, item, rc),
        );
    // The live header continues the waiting loader's line. Its words already
    // animate via StepSwap; a second row entrance would dim and shift both.
    if matches!(item.block, TranscriptBlock::TurnSummary { live: true, .. }) {
        return row.into_any_element();
    }
    let Some(look) = item.look(rc.now, reduced) else {
        // Nested disclosures and streamed output change the height after
        // entry. A subsequent parent collapse must start at the current size.
        if matches!(
            item.block,
            TranscriptBlock::ToolGroup { .. } | TranscriptBlock::Reasoning { .. }
        ) {
            let heights = rc.row_heights.clone();
            let id = item.row_id().to_owned();
            let measure = gpui::canvas(
                move |bounds, _, _| {
                    heights
                        .borrow_mut()
                        .insert(id, f32::from(bounds.size.height));
                },
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0()
            .size_full();
            return row.relative().child(measure).into_any_element();
        }
        return row.into_any_element();
    };
    // Timestamp-driven, in plain wrappers (no animation ids), so the row
    // keeps its identity: fade and rise inside, and the height gliding from
    // its measured natural height outside.
    let id = item.row_id().to_string();
    let heights = rc.row_heights.clone();
    let natural = heights
        .borrow()
        .get(&id)
        .copied()
        .or_else(|| match &item.block {
            // These rows have a fixed line height. Include their gap and
            // zoom immediately, before the first animated measurement.
            TranscriptBlock::Subagent { .. } | TranscriptBlock::SubagentGroup { .. } => {
                Some(f32::from(zpx(crate::trace_view::LINE_H + gap)))
            }
            TranscriptBlock::ToolGroup {
                tools, expanded, ..
            } if tools.len() == 1 && tools[0].is_receipt() => Some(
                32.0 + if *expanded {
                    receipt_body_height(&tools[0])
                } else {
                    0.0
                },
            ),
            TranscriptBlock::ToolGroup {
                id,
                tools,
                overrides,
                ..
            } => Some(tool_group_height(id, tools, overrides)),
            TranscriptBlock::Reasoning {
                content, expanded, ..
            } => Some(
                crate::trace_view::LINE_H
                    + if *expanded {
                        content.lines().count() as f32 * 18.0
                    } else {
                        0.0
                    },
            ),
            TranscriptBlock::Plan {
                entries,
                live,
                expanded,
                ..
            } => Some(
                crate::trace_view::LINE_H
                    * (1 + if expanded.unwrap_or(*live) {
                        entries.len()
                    } else {
                        0
                    }) as f32
                    + 4.0,
            ),
            TranscriptBlock::TraceNotes { .. } | TranscriptBlock::TurnSummary { .. } => {
                Some(crate::trace_view::LINE_H)
            }
            TranscriptBlock::Paragraph { content, .. } => {
                let lines = content.lines().count().max(1);
                Some((lines as f32) * PROSE_LINE + PROSE_HEIGHT_FUDGE)
            }
            TranscriptBlock::Interim(inner) => match inner.as_ref() {
                TranscriptBlock::Paragraph { content, .. } => {
                    Some((content.lines().count().max(1) as f32) * PROSE_LINE + PROSE_HEIGHT_FUDGE)
                }
                _ => None,
            },
            TranscriptBlock::Heading { level, .. } => Some(match level {
                1 => 52.0,
                2 => 44.0,
                _ => 38.0,
            }),
            TranscriptBlock::UserMessage { text, blocks, .. } => {
                let lines = text.lines().count().max(1);
                let extra = blocks.len().saturating_sub(1) as f32 * 8.0;
                Some((lines as f32) * PROSE_LINE + 16.0 + 12.0 + extra)
            }
            _ => None,
        });
    let measure = gpui::canvas(
        move |bounds, _, _| {
            heights
                .borrow_mut()
                .insert(id, f32::from(bounds.size.height));
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .w_full()
    .h_full();
    let inner = div()
        .relative()
        .flex_none()
        .w_full()
        .opacity(look.opacity)
        .top(zpx(look.dy))
        .child(row)
        .child(measure);
    let height = if matches!(item.block, TranscriptBlock::UserMessage { .. })
        && item.leaving.is_none()
    {
        // Keep the user prompt's full slot while it fades/rises in so Thinking
        // and live tool lines never start at the header and jump down a frame later.
        None
    } else {
        match natural {
            Some(h) => Some(h * look.height),
            // Entering, not measured yet: start closed. Leaving: one natural frame.
            None if item.leaving.is_none() => Some(0.),
            None => None,
        }
    };
    div()
        .w_full()
        .flex()
        .flex_col()
        .overflow_hidden()
        .when_some(height, |d, h| d.h(px(h)))
        .child(inner)
        .into_any_element()
}

/// Render a sequence of [`TranscriptBlock`]s using Keel's exact main-chat row
/// renderer (prose, code blocks, tables, tool groups, labels, thinking rails,
/// plans, diffs) outside the virtualized chat list.
pub fn render_transcript_blocks(
    message_id: &str,
    blocks: Vec<TranscriptBlock>,
    rc: &RowContext,
) -> Vec<AnyElement> {
    render_chat_message_blocks(message_id, "assistant", blocks, rc)
}

pub(crate) fn render_chat_message_blocks(
    message_id: &str,
    role: &str,
    blocks: Vec<TranscriptBlock>,
    rc: &RowContext,
) -> Vec<AnyElement> {
    render_chat_message_blocks_with_activity(message_id, role, blocks, rc, &[])
}

pub(crate) fn render_chat_message_blocks_with_activity(
    message_id: &str,
    role: &str,
    blocks: Vec<TranscriptBlock>,
    rc: &RowContext,
    marks: &[(String, ActivityPaint)],
) -> Vec<AnyElement> {
    let rows: Vec<TranscriptRowItem> = blocks
        .into_iter()
        .map(|block| {
            let mut row = TranscriptRowItem::new(message_id, role, block);
            row.activity_paint = marks.iter().find(|(id, _)| id == row.row_id()).map(|(_, mark)| mark.clone());
            row
        })
        .collect();
    let mut prev_visible: Option<&TranscriptRowItem> = None;
    rows.iter()
        .enumerate()
        .map(|(ix, item)| {
            if is_hidden_bot_trace_row(item, rc) {
                return div()
                    .id(ElementId::Name(format!("row-{}", item.row_id()).into()))
                    .h(px(0.))
                    .into_any_element();
            }
            let gap = chat_row_gap(prev_visible, item, chat_row_mode(rc));
            prev_visible = Some(item);
            let item_rc = RowContext {
                order: rc.order.saturating_add((ix as u64) << 12),
                ..rc.clone()
            };
            render_row_body(item, &item_rc)
                .pt(zpx(gap))
                .opacity(item.reply_opacity(rc.now, rc.reduced))
                .into_any_element()
        })
        .collect()
}

fn render_row_body(item: &TranscriptRowItem, rc: &RowContext) -> gpui::Stateful<gpui::Div> {
    render_row_body_inner(item, rc, false, false)
}

fn render_row_body_with_head(
    item: &TranscriptRowItem,
    rc: &RowContext,
    bot_head: bool,
) -> gpui::Stateful<gpui::Div> {
    render_row_body_inner(item, rc, false, bot_head)
}

// Local turn errors carry one historical marker in the stored text.
// Consume it only at paint time: other readers and original reason bytes
// remain unchanged, including a second marker originating in the reason.
fn generated_warning_body<'a>(role: &str, content: &'a str) -> (&'a str, usize) {
    const MARKER: &str = "⚠ ";
    if role == "error" && let Some(body) = content.strip_prefix(MARKER) {
        return (body, MARKER.len());
    }
    (content, 0)
}


fn render_inline_turn_error(
    item: &TranscriptRowItem,
    reason: &str,
    rc: &RowContext,
) -> gpui::Stateful<gpui::Div> {
    let t = rc.tokens;
    let (reason, _) = generated_warning_body(&item.role, reason);
    let notice = inline_turn_error::notice(reason);
    message_row_chrome(div().id(ElementId::Name(format!("row-{}", item.row_id()).into())), rc)
        .w_full()
        .child(
            div()
                .w_full()
                .max_w(zpx(rc.prose_max_w.min(460.)))
                .min_w_0()
                .px(zpx(10.))
                .py(zpx(7.))
                .flex()
                .items_start()
                .gap(zpx(8.))
                .rounded(crate::style::r_md())
                .border_1()
                .border_color(c(t.warning).opacity(0.24))
                .bg(c(t.warning).opacity(0.045))
                .child(
                    div()
                        .flex_none()
                        .pt(zpx(2.))
                        .text_color(c(t.warning))
                        .child(Icon::Alert.el(zpx(14.))),
                )
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap(zpx(2.))
                        .child(
                            div()
                                .text_size(zpx(13.))
                                .line_height(zpx(18.))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(c(t.text))
                                .child(notice.title),
                        )
                        .when_some(notice.hint, |d, hint| {
                            d.child(
                                div()
                                    .text_size(zpx(12.))
                                    .line_height(zpx(16.))
                                    .text_color(c(t.text_muted))
                                    .child(hint),
                            )
                        }),
                )
                .when_some(notice.details, |d, content| {
                    let on_action = rc.on_action.clone();
                    d.child(
                        div()
                            .id(SharedString::from(format!(
                                "inline-turn-error-details-{}",
                                item.row_id()
                            )))
                            .flex_none()
                            .px_1p5()
                            .min_h(zpx(20.))
                            .flex()
                            .items_center()
                            .rounded(crate::style::r_md())
                            .text_size(zpx(12.))
                            .text_color(c(t.text_muted))
                            .cursor_pointer()
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(|s| s.bg(c(t.selected)).text_color(c(t.text)))
                            .hover(|s| s.bg(c(t.hover)).text_color(c(t.text)))
                            .aria_label("Show technical error details")
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                on_action(
                                    RowAction::OpenFullOutput {
                                        title: Some("Error details".into()),
                                        content: content.clone(),
                                        error: false,
                                    },
                                    cx,
                                );
                            })
                            .child("Details"),
                    )
                }),
        )
}

fn render_row_body_inner(
    item: &TranscriptRowItem,
    rc: &RowContext,
    inside_bubble: bool,
    bot_head: bool,
) -> gpui::Stateful<gpui::Div> {
    if let TranscriptBlock::Interim(inner) = &item.block {
        // The same prose, muted: same type and wrap, so moving into the fold
        // only changes its color.
        let inner = item.with_block(inner.as_ref().clone());
        let rc = RowContext {
            muted: true,
            ..rc.clone()
        };
        return render_row_body_inner(&inner, &rc, inside_bubble, bot_head);
    }
    let (t, syntax) = (rc.tokens, rc.syntax);
    let role_is_user = item.role == "user";
    let role_is_error = item.role == "error";

    let is_resume_error = role_is_error
        && match &item.block {
            TranscriptBlock::Paragraph { content, .. } => {
                content.contains("Couldn't resume this session")
            }
            _ => false,
        };
    if is_resume_error {
        let (on_retry, on_fresh) = (rc.on_action.clone(), rc.on_action.clone());
        return message_row_chrome(
            div().id(ElementId::Name(format!("row-{}", item.row_id()).into())),
            rc,
        )
            .w_full()
            .child(
                div()
                    .w_full()
                    .p_4()
                    .rounded(crate::style::r_lg())
                    .border_1()
                    .border_color(c(t.border))
                    .bg(c(t.surface))
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_color(c(t.warning))
                                    .child(Icon::Alert.el(zpx(16.))),
                            )
                            .child(
                                div()
                                    .t_body()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(c(t.text))
                                    .child("Couldn't resume this session"),
                            ),
                    )
                    .child(
                        div()
                            .t_small()
                            .text_color(c(t.text_muted))
                            .child("The saved conversation could not be reloaded. Your message has been kept in the composer below."),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .pt_1()
                            .child(
                                div()
                                    .id("resume-retry-btn")
                                    .px_3()
                                    .py_1p5()
                                    .rounded(crate::style::r_md())
                                    .border_1()
                                    .border_color(c(t.border))
                                    .bg(c(t.surface))
                                    .hover(|s| s.bg(c(t.hover)))
                                    .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                                    .cursor_pointer()
                                    .t_small()
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(c(t.text))
                                    .child("Retry")
                                    .on_click(move |_, _, cx| on_retry(RowAction::ResumeRetry, cx)),
                            )
                            .child(
                                div()
                                    .id("resume-fresh-btn")
                                    .px_3()
                                    .py_1p5()
                                    .rounded(crate::style::r_md())
                                    .bg(c(t.accent))
                                    .hover(|s| s.opacity(0.9))
                                    .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                                    .cursor_pointer()
                                    .t_small()
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(c(t.text_on_accent))
                                    .child("Start fresh")
                                    .on_click(move |_, _, cx| on_fresh(RowAction::ResumeStartFresh, cx)),
                            ),
                    ),
            );
    }
    if role_is_error && let TranscriptBlock::Paragraph { content, .. } = &item.block {
        return render_inline_turn_error(item, content, rc);
    }
    // Solid body ink avoids alpha shifting over non-window surfaces and softens
    // dark-mode halation while keeping headings/bold crisp at full `t.text`.
    let prose = |d: gpui::Div| {
        d.w_full()
            .max_w(zpx(rc.prose_max_w.min(crate::style::PROSE_READ_MAX)))
            .text_size(zpx(READING.size))
            .line_height(TranscriptState::prose_line_height())
            .text_color(if rc.muted {
                c(t.text_muted)
            } else {
                crate::style::body_ink(t)
            })
    };
    let content_elem = match &item.block {
        TranscriptBlock::UserMessage { text, blocks, .. } => {
            let mut reply = role_is_user.then(|| compact_reply_quote(text)).flatten();
            div()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(zpx(8.))
                .children(blocks.iter().enumerate().map(|(ix, block)| {
                    if matches!(block, TranscriptBlock::Quote { .. })
                        && let Some((author, preview)) = reply.take()
                    {
                        let ink = c(t.text_muted);
                        return div()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .pl_2()
                            .border_l_2()
                            .border_color(ink.opacity(0.35))
                            .child(
                                div()
                                    .min_w_0()
                                    .t_small()
                                    .truncate()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(ink)
                                    .child(format!("Replying to {author}")),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .t_small()
                                    .line_clamp(3)
                                    .text_color(ink)
                                    .child(preview),
                            )
                            .into_any_element();
                    }
                    let child = TranscriptRowItem::new(&item.message_id, &item.role, block.clone());
                    let rc = RowContext {
                        order: rc.order.saturating_add((ix as u64) << 12),
                        ..rc.clone()
                    };
                    render_row_body_inner(&child, &rc, true, false).into_any_element()
                }))
        }
        TranscriptBlock::Code {
            language,
            content,
            spans,
            closed,
            run,
            ..
        } => {
            let with_dm_rail = |diagram: gpui::Stateful<gpui::Div>| {
                if !inside_bubble && rc.dm_gutter.is_some() {
                    message_row_chrome(
                        div().id(ElementId::Name(format!("row-{}", item.row_id()).into())),
                        rc,
                    )
                    .w_full()
                    .child(diagram)
                } else {
                    diagram
                }
            };
            if let Some(diagram) = crate::diagram::parse(language.as_deref(), content) {
                return with_dm_rail(render_diagram(
                    item, language, content, &diagram, rc, inside_bubble,
                ));
            }
            let is_mermaid_lang = matches!(
                language.as_deref().map(str::trim),
                Some("mermaid" | "diagram")
            );
            if is_mermaid_lang && *closed && crate::mermaid::renders(content, &rc.tokens) {
                return with_dm_rail(render_mermaid(item, language, content, rc, inside_bubble));
            }
            let mut props = fence_props(item, language, content, spans, *closed, run.as_ref(), rc);
            let streaming_mermaid = is_mermaid_lang && !*closed;
            if !streaming_mermaid {
                props.streaming_lines = item.code_line_alphas(rc.now, rc.reduced);
            }
            if is_mermaid_lang && *closed && !crate::mermaid::renders(content, &rc.tokens) {
                props.variant = crate::code_block::CodeVariant::Destructive;
                props.title = Some(crate::mermaid::diagram_title(content));
                let line_count = content.lines().count().max(1);
                let mut variants = vec![crate::code_block::LineVariant::Default; line_count];
                if let Some((err_line, _)) = crate::mermaid::parse_error(content) {
                    if err_line < variants.len() {
                        variants[err_line] = crate::code_block::LineVariant::Removed;
                    }
                }
                props.line_variants = Some(variants);
            }
            let (on_action, row_id, text, run) = (
                rc.on_action.clone(),
                item.row_id().to_string(),
                content.clone(),
                run.clone(),
            );
            let more = props.expanded;
            let on_code: crate::code_block::OnCodeAction = std::rc::Rc::new(move |action, cx| {
                use crate::code_block::CodeAction;
                let toggle = |key: &str, open: bool| RowAction::Toggle {
                    row_id: format!("{row_id}~{key}={}", u8::from(!open)),
                };
                match action {
                    CodeAction::Copy { .. } => on_action(
                        RowAction::Copy {
                            row_id: row_id.clone(),
                            content: text.clone(),
                        },
                        cx,
                    ),
                    CodeAction::Insert { text } => {
                        on_action(RowAction::InsertInTerminal { text }, cx)
                    }
                    CodeAction::ShowMore => on_action(toggle("more", more), cx),
                    CodeAction::Run => {
                        if let Some(run) = &run {
                            on_action(
                                RowAction::Run {
                                    row_id: row_id.clone(),
                                    command: run.command.clone(),
                                    risky: run.risky,
                                },
                                cx,
                            );
                        }
                    }
                    CodeAction::ShowFull {
                        content,
                        title,
                        error,
                    }
                    | CodeAction::OpenViewer {
                        content,
                        title,
                        error,
                    } => {
                        on_action(
                            RowAction::OpenFullOutput {
                                title,
                                content,
                                error,
                            },
                            cx,
                        );
                    }
                }
            });
            div()
                .relative()
                .w_full()
                .when(rc.dm_gutter.is_none() || inside_bubble, |d| d.my_1())
                .when(streaming_mermaid, |d| d.opacity(0.6))
                .child(crate::code_block::render(
                    &props,
                    t,
                    &syntax,
                    rc.viewport_h,
                    on_code,
                ))
                .children(rc.probe.as_ref().and_then(|p| p(RowProbe::Code)))
        }
        TranscriptBlock::Heading {
            level,
            content,
            spans,
            ..
        } => {
            let (size, line, weight) = match level {
                1 => (20., 28., gpui::FontWeight::SEMIBOLD),
                2 => (17., 24., gpui::FontWeight::SEMIBOLD),
                3 => (15., 22., gpui::FontWeight::SEMIBOLD),
                4 => (14., 21., gpui::FontWeight::SEMIBOLD),
                _ => (13., 20., gpui::FontWeight::MEDIUM),
            };
            div()
                .w_full()
                .max_w(zpx(rc.prose_max_w.min(crate::style::PROSE_READ_MAX)))
                .text_size(zpx(size))
                .line_height(zpx(line))
                .font_weight(weight)
                .text_color(c(if *level >= 5 || rc.muted {
                    t.text_muted
                } else {
                    t.text
                }))
                .child(inline_text(
                    format!("h-{}", item.row_id()),
                    content,
                    spans,
                    0,
                    item.ink(rc, 0),
                    0,
                    rc,
                ))
        }
        // Unwrapped at the top of this fn.
        TranscriptBlock::Interim(_) => div(),
        TranscriptBlock::Paragraph { content, spans, .. } => {
            let id = format!("p-{}", item.row_id());
            let (content, warning_prefix) = generated_warning_body(&item.role, content);
            let shifted_spans;
            let spans = if warning_prefix > 0 {
                shifted_spans = spans
                    .iter()
                    .filter_map(|span| {
                        let start = span.range.start.saturating_sub(warning_prefix);
                        let end = span.range.end.saturating_sub(warning_prefix);
                        (start < end).then(|| InlineSpan {
                            range: start..end,
                            ..span.clone()
                        })
                    })
                    .collect::<Vec<_>>();
                shifted_spans.as_slice()
            } else {
                spans.as_slice()
            };
            let mut paragraph = prose(div());
            let mentions = bot_mention_ranges(content, spans, &rc.mention_bots);
            if content.contains('\n')
                && (inside_bubble || spans.iter().any(|span| span.frame_link.is_some()))
                && needs_inline_chips_with(content, spans, &mentions)
            {
                // The chip renderer wraps words in a flex row, which otherwise
                // treats a soft newline like any other whitespace.
                let mut offset = 0;
                paragraph =
                    paragraph
                        .flex()
                        .flex_col()
                        .children(content.split('\n').enumerate().map(|(ix, line)| {
                            let end = offset + line.len();
                            let spans = spans
                                .iter()
                                .filter_map(|span| {
                                    let start = span.range.start.max(offset);
                                    let stop = span.range.end.min(end);
                                    (start < stop).then(|| InlineSpan {
                                        range: start - offset..stop - offset,
                                        style: span.style,
                                        link: span.link.clone(),
                                        frame_link: span.frame_link.clone(),
                                    })
                                })
                                .collect::<Vec<_>>();
                            offset = end + 1;
                            inline_text(format!("{id}-{ix}"), line, &spans, ix as u64,
                                item.ink(rc, 0), warning_prefix + end - line.len(), rc)
                        }));
            } else {
                paragraph = paragraph.child(inline_text(id, content, spans, 0, item.ink(rc, 0), warning_prefix, rc));
            }
            if warning_prefix > 0 {
                let warn_alpha = item.ink(rc, 0).and_then(|s| s.lead_alpha(rc.now));
                div()
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap(zpx(8.))
                    .child(
                        div()
                            .flex_none()
                            .pt(zpx(2.))
                            .text_color(warn_alpha.map_or(c(t.warning), |a| c(t.warning).opacity(a)))
                            .child(Icon::Alert.el(zpx(16.))),
                    )
                    .child(paragraph.flex_1().min_w_0())
            } else {
                paragraph
            }
        }
        TranscriptBlock::Quote { content, spans, .. } => {
            let quote_ink = item.ink(rc, 0);
            let border_color = quote_ink
                .and_then(|s| s.lead_alpha(rc.now))
                .map_or(c(t.border), |a| c(t.border).opacity(a));
            prose(div())
                .pl_3()
                .border_l_2()
                .border_color(border_color)
                .text_color(c(t.text_muted))
                .child(inline_text(
                    format!("q-{}", item.row_id()),
                    content,
                    spans,
                    0,
                    quote_ink,
                    0,
                    rc,
                ))
        }
        TranscriptBlock::Rule { .. } => {
            let p = item.card_progress(rc.now, rc.reduced);
            let line = div()
                .h(px(1.))
                .when_some(p, |d, p| {
                    d.w(gpui::relative(p))
                        .bg(c(t.border).opacity(0.35 + 0.65 * p))
                })
                .when(p.is_none(), |d| d.w_full().bg(c(t.border)));
            div().w_full().py_2().child(line)
        }
        TranscriptBlock::Table {
            align,
            header,
            rows,
            ..
        } => render_table(item, align, header, rows, rc, inside_bubble),
        TranscriptBlock::List { items, .. } => prose(div())
            .flex()
            .flex_col()
            .gap(zpx(6.))
            .children(items.iter().enumerate().map(|(ix, it)| {
                let line_ink = item.ink(rc, ix);
                let mark_alpha = line_ink.and_then(|s| s.lead_alpha(rc.now));
                let line_dy = line_ink.map_or(0., |s| 2.5 * (1. - s.settle(rc.now)));
                let marker = match it.task {
                    Some(checked) => div()
                        .flex_none()
                        .mt(zpx(5.))
                        .size(zpx(13.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(crate::style::r_sm())
                        .border_1()
                        .border_color(c(if checked { t.accent } else { t.text_faint }))
                        .when_some(mark_alpha, |d, a| d.opacity(a.powf(1.45)))
                        .when(checked, |d| {
                            d.bg(c(t.accent))
                                .text_color(c(t.text_on_accent))
                                .child(Icon::Check.el(zpx(9.)))
                        })
                        .into_any_element(),
                    None => div()
                        .flex_none()
                        .min_w(zpx(16.))
                        .text_color(c(t.text_muted))
                        .when_some(mark_alpha, |d, a| d.opacity(a.powf(1.15)))
                        .child(list_marker(&it.marker, it.depth))
                        .into_any_element(),
                };
                div()
                    .flex()
                    .flex_row()
                    .gap(zpx(6.))
                    .pl(zpx(4. + 20.0 * it.depth as f32))
                    .when(line_dy > 0.01, |d| d.relative().top(zpx(line_dy)))
                    .child(marker)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .when(it.task == Some(true), |d| d.text_color(c(t.text_muted)))
                            .child(inline_text(
                                format!("li-{}-{ix}", item.row_id()),
                                &it.text,
                                &it.spans,
                                ix as u64,
                                line_ink,
                                0,
                                rc,
                            )),
                    )
            })),
        TranscriptBlock::ToolGroup {
            tools, expanded, ..
        } if tools.len() == 1 && tools[0].is_receipt() => {
            render_receipt(item, &tools[0], *expanded, rc)
        }
        TranscriptBlock::ToolGroup {
            tools, overrides, ..
        } => {
            if let Some(card) = render_created_bot_card(item, tools, rc) {
                return card;
            }
            crate::trace_view::render_tool_group(item, tools, overrides, rc)
                .relative()
                .children(rc.probe.as_ref().and_then(|p| p(RowProbe::Tool)))
        }
        TranscriptBlock::Subagent {
            subagent_id,
            name,
            state,
            summary,
            ..
        } => crate::trace_view::render_subagent(item, subagent_id, name, state, summary, rc),
        TranscriptBlock::SubagentGroup {
            counts, expanded, ..
        } => crate::trace_view::render_subagent_group(item, *counts, *expanded, rc),
        TranscriptBlock::Reasoning {
            content, expanded, ..
        } => crate::trace_view::render_reasoning(item, content, *expanded, rc),
        TranscriptBlock::Plan {
            entries,
            live,
            expanded,
            ..
        } => crate::trace_view::render_plan(item, entries, *live, *expanded, rc),
        TranscriptBlock::TraceNotes {
            count, expanded, ..
        } => crate::trace_view::render_notes(item, *count, *expanded, rc),
        TranscriptBlock::TurnSummary {
            label,
            failed,
            expanded,
            live,
            ..
        } => crate::trace_view::render_turn_summary(item, label, *failed, *expanded, *live, rc),
        TranscriptBlock::ToolOutcomeSummary { label, .. } => div()
            .min_w_0()
            .t_small()
            .text_color(c(t.text_muted))
            .child(label.clone()),
        TranscriptBlock::Chart {
            chart, replaces, ..
        } => render_chart(item, chart, replaces, rc),
        TranscriptBlock::Rich { spec, .. } => rich::render(item, spec, rc),
        TranscriptBlock::DecisionBrief { brief, .. } => decision_brief::render(brief, item, rc),
        TranscriptBlock::Choices { choices, .. } => render_choices(item, choices, rc),
        TranscriptBlock::Tests { run, .. } => render_tests(item, run, rc),
        TranscriptBlock::Document { document, .. } => render_document(item, document, rc),
        TranscriptBlock::DesignFrames { tags, .. } => render_design_frames(item, tags, rc),
        TranscriptBlock::FileChanges { card, expanded, .. } => {
            render_file_changes(item, card, *expanded, rc)
        }
        TranscriptBlock::MrCard {
            card,
            message_id,
            part_id,
            ..
        } => render_mr_card(item, card, message_id, part_id, rc),
        TranscriptBlock::Steps { steps, .. } => render_steps(item, steps, rc),
        TranscriptBlock::Callout { callout, .. } => render_callout(item, callout, rc),
        TranscriptBlock::Compare { columns, .. } => render_compare(item, columns, rc),
        TranscriptBlock::PlanCard { plan, .. } => crate::plan::render(
            item,
            plan,
            rc.plan_cards.get(item.row_id()),
            rc.plan_running,
            rc.reduced,
            rc.on_action.clone(),
            rc.tokens,
        )
        .when(rc.dm_gutter.is_some(), |d| d.my(px(0.))),
        TranscriptBlock::Files { items, .. } => div()
            .w_full()
            .when(rc.dm_gutter.is_none(), |d| d.py_1())
            .flex()
            .flex_row()
            .flex_wrap()
            .gap_1p5()
            .children(
                items
                    .iter()
                    .enumerate()
                    .map(|(ix, file)| file_chip(item, ix, file, rc)),
            ),
        TranscriptBlock::Shots { paths, .. } if rc.bot_theme.is_some() => {
            // The owned 1:1 can be shown in the Team inbox or opened on its own.
            // Grouped tool screenshots and explicit answer images look alike.
            // Inline @teammate replies never use this context.
            render_dm_shot_gallery(item, paths, bubble_scale_w(rc, inside_bubble), rc)
        }
        TranscriptBlock::Shots { paths, .. } => {
            div()
                .w_full()
                .py_1()
                .flex()
                .flex_row()
                .items_center()
                .gap(zpx(SHOT_GAP))
                .children((0..paths.len().min(3)).map(|ix| {
                    shot(item, ix, paths, SHOT_SQ, ix == 2 && paths.len() > 3, rc)
                }))
        }
        TranscriptBlock::Images { items, .. } => div()
            .flex()
            .flex_row()
            .flex_wrap()
            // A single attachment shares the text's leading edge in a bubble.
            .when(!inside_bubble || items.len() != 1, |d| d.justify_end())
            .gap_1p5()
            .children(
                items
                    .iter()
                    .enumerate()
                    .map(|(ix, image)| thumbnail(item, ix, image, rc)),
            ),
    };

    let row = div().id(ElementId::Name(format!("row-{}", item.row_id()).into()));
    if inside_bubble {
        return row.min_w_0().child(content_elem);
    }

    // Messaging-app layout inside a Bot 1:1 DM, and for a bot's own rows in
    // a shared chat (`@Bot`). Other participants' rows keep the usual layout.
    let message_bot = (!role_is_user && rc.bot_theme.is_none())
        .then(|| rc.bot_messages.get(&item.message_id))
        .flatten();
    let bot = message_bot.or(rc.bot_theme.as_ref());
    if let Some(bot) = bot {
        let accent = c(bot.appearance.color.accent_rgba());
        // Only a bot's own message in a shared chat gets a name header; a
        // DM's single bot is already named by the chat.
        let mut bot_head_elem: Option<AnyElement> =
            (message_bot.is_some() && bot_head).then(|| {
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1p5()
                    .child(crate::teammate_avatar::render_bot_avatar(
                        &bot.id,
                        bot.appearance,
                        bot.avatar_path.as_deref(),
                        bot.is_creator,
                        crate::teammate_avatar::BotMood::Still,
                        16.,
                        rc.clock_epoch,
                        t,
                        rc.reduced,
                    ))
                    .child(
                        div()
                            .t_small()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(accent)
                            .child(bot.name.clone()),
                    )
                    .into_any_element()
            });
        let mut with_bot_head = move |content: AnyElement| -> AnyElement {
            match bot_head_elem.take() {
                Some(head) => div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(head)
                    .child(content)
                    .into_any_element(),
                None => content,
            }
        };
        if role_is_user {
            let direct = chat_row_mode(rc) == ChatRowMode::Direct;
            let bubble = crate::style::user_message_bubble(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .px_3p5()
                    .py_2()
                    .rounded(zpx(16.))
                    .rounded_br(zpx(4.)),
                t,
                t.surface,
            )
            // Override only the fill; keep Light paper's existing inset edge.
            .when_some(direct.then(|| teammate_outgoing_fill(t)).flatten(), |d, fill| {
                d.bg(c(fill))
            })
            .child(with_bot_head(content_elem.into_any_element()));
            return message_row_chrome(row, rc)
                .when(direct, |d| d.role(gpui::Role::Group).aria_label("You"))
                .w_full()
                .when(rc.dm_gutter.is_none(), |d| d.pt_2p5())
                .flex()
                .flex_col()
                .items_end()
                .child(bubble_actions(bubble, item, rc));
        }
        let is_trace_row = matches!(
            item.block,
            TranscriptBlock::ToolGroup { .. }
                | TranscriptBlock::TraceNotes { .. }
                | TranscriptBlock::TurnSummary { .. }
                | TranscriptBlock::Reasoning { .. }
                | TranscriptBlock::Plan { .. }
                | TranscriptBlock::Subagent { .. }
                | TranscriptBlock::SubagentGroup { .. }
                | TranscriptBlock::Files { .. }
        );
        if !role_is_error && !is_trace_row {
            // A DM prose group owns one bubble regardless of length. Attachments
            // keep their own surfaces and controls outside that bubble.
            let dm = rc.bot_theme.is_some();
            let bubble = !dm || matches!(item.block, TranscriptBlock::UserMessage { .. });
            return message_row_chrome(row, rc)
                .when(dm && bubble && chat_row_mode(rc) == ChatRowMode::Direct, |d| {
                    d.role(gpui::Role::Group).aria_label(bot.name.clone())
                })
                .w_full()
                .flex()
                .flex_col()
                .items_start()
                .child(
                    bubble_actions(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            // Rich attachments use the actual reading column,
                            // not the intrinsic width of their labels or controls.
                            .when(dm && !bubble, |d| d.w_full())
                            .when(bubble, |d| {
                                d.px_3p5()
                                    .py_2()
                                    .rounded(zpx(16.))
                                    .rounded_bl(zpx(4.))
                                    .bg(c(t.surface))
                                    .border_1()
                                    // Keep box geometry without a visible border stroke.
                                    .border_color(gpui::transparent_black())
                            })
                            .child(with_bot_head(content_elem.into_any_element())),
                        item,
                        rc,
                    ),
                );
        }
        if !role_is_error && is_trace_row {
            // Align creation cards and any remaining bot-DM attachments flush with bot bubbles.
            return message_row_chrome(row, rc)
                .w_full()
                .flex()
                .flex_col()
                .items_start()
                .child(
                    div()
                        .w_full()
                        .child(with_bot_head(content_elem.into_any_element())),
                );
        }
    }

    let content = div()
        .when(role_is_user, |s| {
            crate::style::user_message_bubble(
                s.min_w_0()
                    .overflow_hidden()
                    .px_3()
                    .py_2()
                    .rounded(crate::style::r_lg()),
                t,
                t.surface,
            )
        })
        .when(!role_is_user, |s| s.w_full())
        .when(role_is_error, |s| {
            s.px_3()
                .py_2()
                .rounded(crate::style::r_md())
                .border_l_2()
                .border_color(c(t.danger))
                .bg(c(t.surface))
                .text_color(c(t.danger))
        })
        .child(content_elem);
    let content = if role_is_user {
        bubble_actions(content, item, rc)
    } else {
        content.into_any_element()
    };
    message_row_chrome(row, rc)
        .w_full()
        .flex()
        .flex_col()
        .when(role_is_user, |s| s.items_end().pt_3())
        .when(!role_is_user, |s| s.items_start())
        .child(content)
}

/// Bot conversations hide trace details. A completed teammate card is content.
pub(crate) fn is_bot_hidden_trace_block(block: &TranscriptBlock) -> bool {
    match block {
        TranscriptBlock::TraceNotes { .. }
        | TranscriptBlock::TurnSummary { .. }
        | TranscriptBlock::Reasoning { .. }
        | TranscriptBlock::Plan { .. }
        | TranscriptBlock::Subagent { .. }
        | TranscriptBlock::SubagentGroup { .. }
        | TranscriptBlock::FileChanges { .. } => true,
        TranscriptBlock::ToolGroup { tools, .. } => !tools.iter().any(|t| {
            t.name == "create_bot" && t.state == "done" && !t.output_tail.trim().is_empty()
        }),
        TranscriptBlock::Interim(inner) => is_bot_hidden_trace_block(inner),
        _ => false,
    }
}

/// Whether `item` is a hidden bot trace row in either a Bot DM or a shared chat (`@Bot`).
pub(crate) fn is_hidden_bot_trace_row(item: &TranscriptRowItem, rc: &RowContext) -> bool {
    is_hidden_bot_trace_parts(
        &item.role,
        &item.block,
        rc.bot_theme.is_some(),
        rc.bot_messages.contains_key(&item.message_id),
    )
}

fn is_hidden_bot_trace_parts(
    role: &str,
    block: &TranscriptBlock,
    has_bot_theme: bool,
    is_bot_msg: bool,
) -> bool {
    role != "user" && (has_bot_theme || is_bot_msg) && is_bot_hidden_trace_block(block)
}

/// Interactive "Teammate added" card shown in Dr. Keelee’s chat after `create_bot` completes.
fn render_created_bot_card(
    item: &TranscriptRowItem,
    tools: &[ToolEntry],
    rc: &RowContext,
) -> Option<gpui::Stateful<gpui::Div>> {
    let creation = tools
        .iter()
        .find(|t| t.name == "create_bot" && t.state == "done")?;
    let output = creation.output_tail.trim();
    if output.is_empty() {
        return None;
    }
    let parsed: serde_json::Value = serde_json::from_str(output).ok()?;
    let bot_id = parsed["bot_id"].as_str()?.to_string();
    let name = parsed["name"].as_str().unwrap_or("New teammate").to_string();
    let tagline = parsed["tagline"].as_str().unwrap_or("").to_string();
    let anti_jobs: Vec<String> = parsed["anti_jobs"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .take(3)
                .collect()
        })
        .unwrap_or_default();

    let t = rc.tokens;
    let bot_entry = rc.mention_bots.iter().find(|b| b.id == bot_id);
    let appearance = bot_entry
        .map(|b| b.appearance)
        .unwrap_or_else(|| keel_proto::bots::BotAppearance {
            portrait: serde_json::from_value(parsed["portrait"].clone()).unwrap_or_default(),
            ..Default::default()
        });
    let avatar_path = rc.bot_avatars.get(&bot_id).map(std::path::PathBuf::as_path);
    let accent = c(appearance.color.accent_rgba());
    let (on_cust, on_open) = (rc.on_action.clone(), rc.on_action.clone());
    let (id_cust, id_open) = (bot_id.clone(), bot_id.clone());

    Some(
        div()
            .id(ElementId::Name(format!("row-{}", item.row_id()).into()))
            .w_full()
            .pl(zpx(52.))
            .pr_4()
            .py_1()
            .child(
                div()
                    .w(zpx(420.))
                    .max_w(relative(0.92))
                    .p_3p5()
                    .rounded(zpx(16.))
                    .bg(c(t.floating))
                    .border_1()
                    .border_color(accent.opacity(0.36))
                    .shadow(crate::style::elevation_control(t))
                    .flex()
                    .flex_col()
                    .gap_2p5()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_3()
                            .child(crate::teammate_avatar::render_bot_avatar(
                                &bot_id,
                                appearance,
                                avatar_path,
                                false,
                                crate::teammate_avatar::BotMood::Idle,
                                64.,
                                rc.clock_epoch,
                                t,
                                rc.reduced,
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap_0p5()
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap_1p5()
                                            .child(
                                                div()
                                                    .text_size(zpx(14.))
                                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                                    .text_color(c(t.text))
                                                    .child(name.clone()),
                                            )
                                            .child(
                                                div()
                                                    .px_1p5()
                                                    .py(zpx(1.))
                                                    .rounded_full()
                                                    .bg(accent.opacity(0.16))
                                                    .t_caption()
                                                    .font_weight(gpui::FontWeight::MEDIUM)
                                                    .text_color(accent)
                                                    .child("Teammate added"),
                                            ),
                                    )
                                    .when(!tagline.is_empty(), |d| {
                                        d.child(
                                            div()
                                                .t_small()
                                                .text_color(c(t.text_muted))
                                                .child(tagline),
                                        )
                                    }),
                            ),
                    )
                    .when(!anti_jobs.is_empty(), |d| {
                        d.child(div().flex().flex_row().flex_wrap().gap_1().children(
                            anti_jobs.into_iter().map(|rule| {
                                div()
                                    .px_2()
                                    .py(zpx(2.))
                                    .rounded(crate::style::r_sm())
                                    .bg(c(t.surface))
                                    .border_1()
                                    .border_color(c(t.border).opacity(0.65))
                                    .t_caption()
                                    .text_color(c(t.text_muted))
                                    .child(format!("no: {rule}"))
                            }),
                        ))
                    })
                    .child(
                        div()
                            .pt_1()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .id(ElementId::Name(format!("created-cust-{bot_id}").into()))
                                    .h(zpx(28.))
                                    .px_3()
                                    .rounded(crate::style::r_md())
                                    .bg(accent)
                                    .text_color(gpui::white())
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_1p5()
                                    .cursor_pointer()
                                    .t_small()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .hover(|s| s.opacity(0.92))
                                    .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                                    .child(Icon::SparkleFilled.el(zpx(12.)))
                                    .child("Customize look")
                                    .on_click(move |_, _, cx| {
                                        on_cust(
                                            RowAction::CustomizeBot {
                                                bot_id: id_cust.clone(),
                                            },
                                            cx,
                                        );
                                    }),
                            )
                            .child(
                                div()
                                    .id(ElementId::Name(format!("created-open-{bot_id}").into()))
                                    .h(zpx(28.))
                                    .px_3()
                                    .rounded(crate::style::r_md())
                                    .bg(c(t.surface))
                                    .border_1()
                                    .border_color(c(t.border))
                                    .text_color(c(t.text))
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_1p5()
                                    .cursor_pointer()
                                    .t_small()
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .hover_fade(c(t.hover), Some(c(t.selected)))
                                    .child(Icon::Comment.el(zpx(12.)))
                                    .child(format!("Message {name}"))
                                    .on_click(move |_, _, cx| {
                                        on_open(
                                            RowAction::OpenBot {
                                                bot_id: id_open.clone(),
                                            },
                                            cx,
                                        );
                                    }),
                            ),
                    ),
            ),
    )
}

/// Bullets by depth (• ◦ ▪); numbers stay as written.
fn list_marker(marker: &str, depth: usize) -> String {
    if marker != "•" {
        return marker.to_string();
    }
    match depth {
        0 => "•",
        1 => "◦",
        _ => "▪",
    }
    .to_string()
}

/// Extracts host domain from a URL string (stripping protocol and www).
fn url_host(url: &str) -> String {
    let clean = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    let host = clean.split('/').next().unwrap_or(clean);
    let host = host.split('?').next().unwrap_or(host);
    let host = host.split('#').next().unwrap_or(host);
    let host = host.strip_prefix("www.").unwrap_or(host);
    if host.is_empty() {
        url.to_string()
    } else {
        host.to_string()
    }
}

static FAVICON_CACHE_DIR: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

fn favicon_cache_dir() -> std::path::PathBuf {
    FAVICON_CACHE_DIR
        .get_or_init(|| {
            let dir = std::env::temp_dir().join("keel-favicons");
            let _ = std::fs::create_dir_all(&dir);
            dir
        })
        .clone()
}

fn host_favicon_path(host: &str) -> std::path::PathBuf {
    let safe_host: String = host
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '.' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    favicon_cache_dir().join(format!("{safe_host}.png"))
}

static FAVICON_FETCHES: std::sync::OnceLock<std::sync::RwLock<std::collections::HashSet<String>>> =
    std::sync::OnceLock::new();

/// Maps host -> cached local path once known present on disk, avoiding repeat `stat` calls during renders.
static FAVICON_READY: std::sync::OnceLock<
    std::sync::RwLock<HashMap<String, Option<std::path::PathBuf>>>,
> = std::sync::OnceLock::new();

fn favicon_ready_cache() -> &'static std::sync::RwLock<HashMap<String, Option<std::path::PathBuf>>>
{
    FAVICON_READY.get_or_init(|| std::sync::RwLock::new(HashMap::new()))
}

fn cached_favicon_path(host: &str) -> Option<std::path::PathBuf> {
    if let Ok(read) = favicon_ready_cache().read()
        && let Some(entry) = read.get(host)
    {
        return entry.clone();
    }
    let path = host_favicon_path(host);
    let ready = path.exists().then_some(path);
    if let Ok(mut write) = favicon_ready_cache().write() {
        write.insert(host.to_string(), ready.clone());
    }
    ready
}

fn start_favicon_fetch(host: &str) {
    if host.is_empty()
        || host == "localhost"
        || host.starts_with("127.")
        || host.starts_with("0.0.")
        || host.ends_with(".local")
    {
        return;
    }

    if cached_favicon_path(host).is_some() {
        return;
    }

    let fetches =
        FAVICON_FETCHES.get_or_init(|| std::sync::RwLock::new(std::collections::HashSet::new()));
    {
        let mut set = match fetches.write() {
            Ok(s) => s,
            Err(_) => return,
        };
        if set.contains(host) {
            return;
        }
        set.insert(host.to_string());
    }

    let dest = host_favicon_path(host);
    let host_owned = host.to_string();
    std::thread::spawn(move || {
        if let Some(img) = download_favicon_image(&host_owned) {
            let tmp = dest.with_extension(format!("tmp.{}", uuid::Uuid::new_v4()));
            if img.save_with_format(&tmp, image::ImageFormat::Png).is_ok()
                && std::fs::rename(&tmp, &dest).is_ok()
                && let Ok(mut write) = favicon_ready_cache().write()
            {
                write.insert(host_owned, Some(dest));
            }
        }
    });
}

fn fetch_url_bytes(url: &str) -> Option<Vec<u8>> {
    use std::io::Read as _;
    let resp = ureq::get(url)
        .timeout(std::time::Duration::from_secs(4))
        .set(
            "User-Agent",
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36",
        )
        .set(
            "Accept",
            "image/avif,image/webp,image/apng,image/svg+xml,image/*,*/*;q=0.8",
        )
        .call()
        .ok()?;
    if resp.status() < 200 || resp.status() >= 300 {
        return None;
    }
    let mut reader = resp.into_reader().take(5 * 1024 * 1024);
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes).ok()?;
    if bytes.is_empty() {
        return None;
    }
    Some(bytes)
}

fn decode_image_bytes(bytes: &[u8]) -> Option<image::DynamicImage> {
    if let Ok(img) = image::load_from_memory(bytes) {
        let (w, h) = (img.width(), img.height());
        if w > 0 && h > 0 {
            let resized = if w > 64 || h > 64 {
                img.resize(64, 64, image::imageops::FilterType::Lanczos3)
            } else {
                img
            };
            return Some(resized);
        }
    }

    // If it's an SVG icon, rasterize with resvg
    if let Ok(svg_str) = std::str::from_utf8(bytes) {
        if svg_str.contains("<svg") {
            let options = resvg::usvg::Options::default();
            if let Ok(tree) = resvg::usvg::Tree::from_str(svg_str, &options) {
                let mut pixmap = resvg::tiny_skia::Pixmap::new(64, 64)?;
                let sx = 64.0 / tree.size().width();
                let sy = 64.0 / tree.size().height();
                let scale = sx.min(sy);
                let transform = resvg::tiny_skia::Transform::from_scale(scale, scale);
                resvg::render(&tree, transform, &mut pixmap.as_mut());
                let rgba = image::RgbaImage::from_raw(64, 64, pixmap.take())?;
                return Some(image::DynamicImage::ImageRgba8(rgba));
            }
        }
    }

    None
}

fn download_favicon_image(host: &str) -> Option<image::DynamicImage> {
    // 1. Direct favicon.ico from the site itself (follows redirects like gitlab.dot.co.id's custom dot-gitlab.png)
    let ico_url = format!("https://{host}/favicon.ico");
    if let Some(bytes) = fetch_url_bytes(&ico_url) {
        if let Some(img) = decode_image_bytes(&bytes) {
            return Some(img);
        }
    }

    // 2. Fallback to DuckDuckGo icon service
    let ddg_url = format!("https://icons.duckduckgo.com/ip3/{host}.ico");
    if let Some(bytes) = fetch_url_bytes(&ddg_url) {
        if let Some(img) = decode_image_bytes(&bytes) {
            return Some(img);
        }
    }

    // 3. Fallback to Google favicon service
    let g_url = format!(
        "https://t3.gstatic.com/faviconV2?client=SOCIAL&type=FAVICON&fallback_opts=TYPE,SIZE,URL&url=https://{host}&size=64"
    );
    if let Some(bytes) = fetch_url_bytes(&g_url) {
        if let Some(img) = decode_image_bytes(&bytes) {
            return Some(img);
        }
    }

    None
}

/// Renders a site's real favicon using the domain, with a crisp fallback icon while downloading or offline.
fn favicon_badge(host: &str, size_px: f32, t: Tokens) -> AnyElement {
    let fallback_icon = if host.contains("gitlab") {
        Icon::GitLab
    } else {
        Icon::Globe
    };

    if host == "localhost"
        || host.starts_with("127.")
        || host.starts_with("0.0.")
        || host.ends_with(".local")
        || host.is_empty()
    {
        return div()
            .size(zpx(size_px))
            .flex()
            .items_center()
            .justify_center()
            .text_color(c(t.info))
            .child(fallback_icon.el(zpx(size_px - 2.)))
            .into_any_element();
    }

    if let Some(path) = cached_favicon_path(host) {
        return gpui::img(path)
            .size(zpx(size_px))
            .rounded(px(2.))
            .flex_none()
            .into_any_element();
    }

    start_favicon_fetch(host);

    div()
        .size(zpx(size_px))
        .flex()
        .items_center()
        .justify_center()
        .text_color(c(t.info))
        .child(fallback_icon.el(zpx(size_px - 2.)))
        .into_any_element()
}

static PREVIEW_CACHE: std::sync::OnceLock<std::sync::RwLock<HashMap<String, String>>> =
    std::sync::OnceLock::new();

fn get_cached_preview(url: &str) -> Option<String> {
    PREVIEW_CACHE.get()?.read().ok()?.get(url).cloned()
}

fn cache_preview(url: String, title: String) {
    let cache = PREVIEW_CACHE.get_or_init(|| std::sync::RwLock::new(HashMap::new()));
    if let Ok(mut lock) = cache.write() {
        lock.insert(url, title);
    }
}

static PREVIEW_FETCHES: std::sync::OnceLock<std::sync::RwLock<std::collections::HashSet<String>>> =
    std::sync::OnceLock::new();

fn fetch_preview_title(url: String) {
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return;
    }
    let fetches =
        PREVIEW_FETCHES.get_or_init(|| std::sync::RwLock::new(std::collections::HashSet::new()));
    {
        let mut set = match fetches.write() {
            Ok(s) => s,
            Err(_) => return,
        };
        if set.contains(&url) {
            return;
        }
        set.insert(url.clone());
    }

    std::thread::spawn(move || {
        use std::io::Read as _;
        if let Ok(resp) = ureq::get(&url)
            .timeout(std::time::Duration::from_secs(3))
            .set(
                "User-Agent",
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)",
            )
            .call()
        {
            let mut reader = resp.into_reader().take(64 * 1024);
            let mut body = String::new();
            if reader.read_to_string(&mut body).is_ok() {
                if let Some(title) = extract_html_title(&body) {
                    cache_preview(url, title);
                }
            }
        }
    });
}

fn extract_html_title(html: &str) -> Option<String> {
    if let Some(og_pos) = html
        .find("property=\"og:title\"")
        .or_else(|| html.find("property='og:title'"))
        .or_else(|| html.find("name=\"twitter:title\""))
    {
        let window = &html[og_pos.saturating_sub(100)..html.len().min(og_pos + 300)];
        if let Some(content_pos) = window.find("content=\"") {
            let rest = &window[content_pos + 9..];
            if let Some(end) = rest.find('"') {
                let title = rest[..end].trim();
                if !title.is_empty() {
                    return Some(clean_html_entities(title));
                }
            }
        }
    }

    let lower = html.to_lowercase();
    let start_tag = lower.find("<title>")?;
    let start = start_tag + 7;
    let end = lower[start..].find("</title>")? + start;
    let title = html[start..end].trim();
    if !title.is_empty() {
        Some(clean_html_entities(title))
    } else {
        None
    }
}

fn clean_html_entities(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&#x27;", "'")
        .replace("&nbsp;", " ")
        .trim()
        .to_string()
}

struct UrlPreviewInfo {
    host: String,
    category: Option<String>,
    title: Option<String>,
    subtitle: Option<String>,
}

fn parse_url_preview(url: &str, anchor_title: Option<&str>) -> UrlPreviewInfo {
    let host = url_host(url);
    let clean = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);

    let path = clean.split_once('/').map(|(_, p)| p).unwrap_or("");
    let path_no_query = path
        .split('?')
        .next()
        .unwrap_or(path)
        .split('#')
        .next()
        .unwrap_or(path);
    let parts: Vec<&str> = path_no_query.split('/').filter(|s| !s.is_empty()).collect();

    // GitLab or GitHub MR/PR/Issues
    if host.contains("gitlab") || host.contains("github") {
        if let Some(pos) = parts
            .iter()
            .position(|&p| p == "merge_requests" || p == "pull" || p == "issues")
        {
            let (kind, badge_name) = match parts[pos] {
                "merge_requests" => ("Merge Request", "MR"),
                "pull" => ("Pull Request", "PR"),
                "issues" => ("Issue", "Issue"),
                _ => ("Resource", "Resource"),
            };
            let number = parts.get(pos + 1).map(|id| format!("{badge_name} #{id}"));
            let repo = if pos >= 2 && parts[pos - 1] == "-" {
                parts[..pos - 1].join("/")
            } else if pos >= 2 {
                parts[..pos].join("/")
            } else {
                host.clone()
            };

            let title = match anchor_title {
                Some(t) if !t.is_empty() && t != url && !t.starts_with("http") => {
                    Some(t.to_string())
                }
                _ => number.clone(),
            };

            return UrlPreviewInfo {
                host,
                category: number.or_else(|| Some(kind.to_string())),
                title,
                subtitle: Some(repo),
            };
        }
    }

    // Meaningful slug from path if not a known git service
    let title = match anchor_title {
        Some(t) if !t.is_empty() && t != url && !t.starts_with("http") => Some(t.to_string()),
        _ => {
            if let Some(slug) = parts.last() {
                if slug.len() > 3 && slug.contains('-') {
                    let formatted: String = slug
                        .split('-')
                        .filter(|w| !w.is_empty() && !w.chars().all(|c| c.is_ascii_digit()))
                        .map(|w| {
                            let mut chars = w.chars();
                            match chars.next() {
                                None => String::new(),
                                Some(first) => {
                                    first.to_uppercase().collect::<String>() + chars.as_str()
                                }
                            }
                        })
                        .collect::<Vec<_>>()
                        .join(" ");
                    if !formatted.is_empty() {
                        Some(formatted)
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                None
            }
        }
    };

    let subtitle = if !parts.is_empty() && parts.len() <= 3 {
        Some(parts.join(" › "))
    } else {
        None
    };

    UrlPreviewInfo {
        host,
        category: None,
        title,
        subtitle,
    }
}

/// Formats the chip label: keeps clean anchor text, or formats long URLs nicely.
fn url_chip_label(label: &str, url: &str) -> String {
    let _ = url;
    let trimmed = label.trim();
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        let clean = trimmed
            .strip_prefix("https://")
            .or_else(|| trimmed.strip_prefix("http://"))
            .unwrap_or(trimmed);
        let clean = clean.strip_prefix("www.").unwrap_or(clean);
        if clean.len() > 32 {
            let host = clean.split('/').next().unwrap_or(clean);
            if clean.len() > host.len() + 12 {
                format!("{host}/…")
            } else {
                clean.to_string()
            }
        } else {
            clean.to_string()
        }
    } else {
        trimmed.to_string()
    }
}

/// The link tooltip's entrance: [`URL_TIP_IN`] ms on `ease_out_strong`,
/// fading while it drops [`URL_TIP_RISE`] px from the pill. gpui divs can't
/// scale, so there is no scale from 0.96 (and no transform origin).
const URL_TIP_IN: f32 = 160.;
/// The exit is quicker than the entrance.
const URL_TIP_OUT: f32 = 100.;
const URL_TIP_RISE: f32 = 4.;
/// Clear space above and below the card: gpui seats a tooltip 1 px from the
/// pointer, which would put it over the pill's own text.
const URL_TIP_GAP: f32 = 10.;

/// What a link card shows, kept whole so the exit can redraw it after gpui
/// has dropped the tooltip.
#[derive(Clone)]
struct UrlCard {
    t: Tokens,
    host: String,
    url: String,
    title: Option<String>,
    /// A merge or pull request's number and repo; absent for plain links.
    meta: Option<String>,
}

/// A card that is leaving: gpui drops a tooltip the moment the pointer
/// goes, so the window paints this copy fading out over [`URL_TIP_OUT`].
struct UrlGhost {
    card: UrlCard,
    /// Top-left of the card at rest (its entrance offset removed).
    origin: gpui::Point<gpui::Pixels>,
    width: gpui::Pixels,
    from_opacity: f32,
    from_dy: f32,
    since: Instant,
}

thread_local! {
    static URL_GHOSTS: std::cell::RefCell<Vec<UrlGhost>> = const { std::cell::RefCell::new(Vec::new()) };
    static URL_PRESS: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
}

/// A press on a link: its tooltip leaves at once, with no exit.
fn note_url_press() {
    URL_PRESS.with(|p| p.set(Some(Instant::now())));
}

/// The leaving link card, if one plays now. Ask once per frame from the
/// window root; it requests frames only while the fade runs.
pub(crate) fn url_tip_ghosts(window: &gpui::Window) -> Option<AnyElement> {
    let now = Instant::now();
    URL_GHOSTS.with(|g| {
        let mut g = g.borrow_mut();
        g.retain(|x| now.saturating_duration_since(x.since).as_secs_f32() * 1000. < URL_TIP_OUT);
        let x = g.last()?;
        window.request_animation_frame();
        let k = crate::motion::ease_out(
            now.saturating_duration_since(x.since).as_secs_f32() * 1000. / URL_TIP_OUT,
        );
        let opacity = x.from_opacity * (1. - k);
        // Back toward the pill, the way it came.
        let dy = x.from_dy + (-URL_TIP_RISE - x.from_dy) * k;
        Some(
            gpui::deferred(
                gpui::anchored()
                    .position(gpui::point(x.origin.x, x.origin.y + zpx(dy)))
                    .child(url_card(&x.card).w(x.width).opacity(opacity)),
            )
            .with_priority(2)
            .into_any_element(),
        )
    })
}

/// The card: favicon and domain, the page title, the full URL. No
/// dividers; spacing and three text tones carry the hierarchy.
fn url_card(card: &UrlCard) -> gpui::Div {
    let t = card.t;
    div()
        .relative()
        .flex()
        .flex_col()
        .gap(zpx(4.))
        .p(zpx(12.))
        .min_w(zpx(220.))
        .max_w(zpx(320.))
        .floating_surface(t)
        .shadow(vec![gpui::BoxShadow {
            color: c(t.shadow),
            offset: gpui::point(px(0.), zpx(4.)),
            blur_radius: zpx(14.),
            spread_radius: zpx(-2.),
            inset: false,
        }])
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(zpx(8.))
                .mb(zpx(4.))
                .child(
                    div()
                        .flex_none()
                        .size(zpx(20.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(crate::style::r_sm())
                        .bg(c(t.hover))
                        .child(favicon_badge(&card.host, 14., t)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .t_small()
                        .text_color(c(t.text_muted))
                        .child(card.host.clone()),
                )
                // The whole pill opens the link; this only says so.
                .child(
                    div()
                        .flex_none()
                        .text_color(c(t.text_faint))
                        .child(Icon::External.el(zpx(11.))),
                ),
        )
        .when_some(card.title.clone(), |d, title| {
            d.child(
                div()
                    .t_body()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(c(t.text))
                    .line_clamp(2)
                    .child(title),
            )
        })
        .when_some(card.meta.clone(), |d, meta| {
            d.child(
                div()
                    .t_caption()
                    .text_color(c(t.text_muted))
                    .truncate()
                    .child(meta),
            )
        })
        .child(
            div()
                .t_caption()
                .text_color(c(t.text_faint))
                .truncate()
                .child(card.url.clone()),
        )
}

/// A floating popover tooltip with favicon, domain, title and URL.
struct UrlTip {
    url: String,
    title: Option<String>,
    tokens: Tokens,
    entrance: crate::view::tooltip::Entrance,
    /// The card as last painted, for the exit.
    card: Option<UrlCard>,
    bounds: std::rc::Rc<std::cell::Cell<Option<gpui::Bounds<gpui::Pixels>>>>,
    shown_dy: f32,
}

impl UrlTip {
    fn new(url: &str, title: Option<String>, tokens: Tokens, cx: &mut Context<Self>) -> Self {
        fetch_preview_title(url.to_string());
        let host = url_host(url);
        start_favicon_fetch(&host);
        // A new card takes over from one still leaving: two never overlap.
        URL_GHOSTS.with(|g| g.borrow_mut().clear());
        cx.on_release(|this, cx| this.leave(cx)).detach();

        let url_key = url.to_string();
        let path = host_favicon_path(&host);
        let need_poll = get_cached_preview(url).is_none() || !path.exists();
        if need_poll {
            cx.spawn(async move |this, cx| {
                for _ in 0..10 {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(200))
                        .await;
                    let has_title = get_cached_preview(&url_key).is_some();
                    let has_icon = path.exists();
                    if has_title && has_icon {
                        let _ = this.update(cx, |_, cx| cx.notify());
                        return;
                    }
                }
                let _ = this.update(cx, |_, cx| cx.notify());
            })
            .detach();
        }

        Self {
            url: url.to_string(),
            title,
            tokens,
            entrance: crate::view::tooltip::Entrance::new(),
            card: None,
            bounds: Default::default(),
            shown_dy: 0.,
        }
    }

    /// gpui is dropping this tooltip: hand its card to the window root to
    /// fade out. Not for reduced motion or a click (those cut at once), nor
    /// for a card that never painted.
    fn leave(&mut self, cx: &mut gpui::App) {
        let now = Instant::now();
        let pressed = URL_PRESS.with(|p| p.get())
            .is_some_and(|at| now.saturating_duration_since(at) < std::time::Duration::from_millis(250));
        if pressed || crate::view::tooltip::reduced() {
            return;
        }
        let (Some(card), Some(b)) = (self.card.take(), self.bounds.get()) else {
            return;
        };
        let (from_opacity, from_dy, _) = self.entrance.look_with(
            now,
            URL_TIP_IN,
            URL_TIP_RISE,
            crate::motion::ease_out_strong,
        );
        URL_GHOSTS.with(|g| {
            g.borrow_mut().push(UrlGhost {
                card,
                origin: gpui::point(b.origin.x, b.origin.y - zpx(self.shown_dy)),
                width: b.size.width,
                from_opacity,
                from_dy,
                since: now,
            })
        });
        cx.refresh_windows();
    }
}

impl Render for UrlTip {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let t = self.tokens;
        let (opacity, dy, moving) = self.entrance.look_with(
            Instant::now(),
            URL_TIP_IN,
            URL_TIP_RISE,
            crate::motion::ease_out_strong,
        );
        if moving {
            window.request_animation_frame();
        }
        let preview = parse_url_preview(&self.url, self.title.as_deref());
        let cached = get_cached_preview(&self.url);

        let title = cached
            .or(preview.title)
            .or_else(|| self.title.clone())
            .filter(|title| !title.is_empty() && *title != preview.host && *title != self.url);
        // A path breadcrumb only repeats the URL; a merge request's number
        // and repo don't.
        let meta = preview.category.map(|cat| match preview.subtitle {
            Some(repo) => format!("{cat} · {repo}"),
            None => cat,
        });
        let card = UrlCard {
            t,
            host: preview.host,
            url: self.url.clone(),
            title,
            meta,
        };
        self.card = Some(card.clone());
        self.shown_dy = dy;
        let rec = self.bounds.clone();
        div().py(zpx(URL_TIP_GAP)).child(
            url_card(&card)
                .top(zpx(dy))
                .opacity(opacity)
                .child(
                    gpui::canvas(move |b, _, _| rec.set(Some(b)), |_, _, _, _| {})
                        .absolute()
                        .inset_0(),
                ),
        )
    }
}

/// A short `[n]` label: the same marker as an inline citation, not a favicon chip.
fn is_marker_label(label: &str) -> bool {
    let label = label.trim();
    let Some(inner) = label.strip_prefix('[').and_then(|s| s.strip_suffix(']')) else {
        return false;
    };
    (1..=3).contains(&inner.len()) && inner.bytes().all(|b| b.is_ascii_digit())
}

/// Horizontal padding inside an inline `[n]` marker.
const MARKER_PAD_X: f32 = 3.5;
/// How far attached punctuation is pulled toward the marker. Less than
/// [`MARKER_PAD_X`], so the period sits just outside the badge, not over the fill.
const MARKER_PUNCT_PULL: f32 = 2.0;

/// Square `[n]` marker shared by inline badges and the sources list.
/// Callers add hover, click, and the inline superscript offset.
fn citation_marker(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    t: Tokens,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id.into())
        .flex_none()
        .h(zpx(13.))
        .px(zpx(MARKER_PAD_X))
        .flex()
        .items_center()
        .justify_center()
        .rounded(crate::style::r_sm())
        .border_1()
        .tabular_figures()
        .text_size(zpx(9.5))
        .line_height(zpx(12.))
        .font_weight(gpui::FontWeight::NORMAL)
        .bg(c(t.surface).opacity(0.85))
        .border_color(c(t.border).opacity(0.6))
        .text_color(c(t.text_muted))
        .child(label.into())
}

/// Superscript-sized marker. Callers add the hover and click.
fn marker_chip(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    t: Tokens,
) -> gpui::Stateful<gpui::Div> {
    // A few pixels above the baseline, so it reads as a superscript.
    citation_marker(id, label, t).relative().top(zpx(-3.))
}

/// A sleek clickable link chip with favicon icon, text, and rich URL tooltip.
/// A short `[n]` label uses the citation marker instead of the favicon chip.
fn link_chip(
    id: &str,
    text: &str,
    url: &str,
    t: Tokens,
    on_action: OnRowAction,
) -> gpui::Stateful<gpui::Div> {
    if is_marker_label(text) {
        return compact_link_chip(id, text, url, t, on_action);
    }
    let url_click = url.to_string();
    let tip_url = url.to_string();
    let tip_text = text.to_string();
    let host = url_host(url);

    div()
        .id(ElementId::Name(format!("link-chip-{id}").into()))
        .h(zpx(22.))
        .px(zpx(8.))
        .flex()
        .flex_row()
        .items_center()
        .gap(zpx(5.))
        .rounded(crate::style::r_sm())
        .border_1()
        .border_color(c(t.border))
        .bg(c(t.code))
        .text_color(c(t.text))
        .text_size(zpx(12.))
        .line_height(zpx(16.))
        .font_weight(gpui::FontWeight::MEDIUM)
        .cursor_pointer()
        .hover(|s| {
            s.border_color(c(t.info).opacity(0.55))
                .text_color(c(t.text))
        })
        .hover_fade(c(t.hover), Some(c(t.selected)))
        .child(favicon_badge(&host, 13., t))
        .child(
            div()
                .flex_none()
                .whitespace_nowrap()
                .child(text.to_string()),
        )
        .child(
            div()
                .flex_none()
                .text_color(c(t.text_faint).opacity(0.7))
                .child(Icon::External.el(zpx(9.))),
        )
        .on_mouse_down(gpui::MouseButton::Left, |_, _, _| note_url_press())
        .keel_tooltip(move |_, cx| {
            cx.new(|cx| {
                UrlTip::new(
                    &tip_url,
                    (!tip_text.is_empty()).then(|| tip_text.clone()),
                    t,
                    cx,
                )
            })
            .into()
        })
        .on_click(move |_, _, cx| {
            on_action(link_action(&url_click), cx);
        })
}

/// `[n]`(url) as a superscript marker: no favicon, no external icon. The
/// tooltip and click are the same as the full chip.
fn compact_link_chip(
    id: &str,
    text: &str,
    url: &str,
    t: Tokens,
    on_action: OnRowAction,
) -> gpui::Stateful<gpui::Div> {
    let url_click = url.to_string();
    let tip_url = url.to_string();
    let tip_text = text.trim().to_string();
    marker_chip(
        ElementId::Name(format!("link-chip-{id}").into()),
        tip_text.clone(),
        t,
    )
    .cursor_pointer()
    .hover(|s| s.text_color(c(t.text)).border_color(c(t.border)))
    .hover_fade(c(t.hover), Some(c(t.selected)))
    .on_mouse_down(gpui::MouseButton::Left, |_, _, _| note_url_press())
    .keel_tooltip(move |_, cx| {
        cx.new(|cx| {
            UrlTip::new(
                &tip_url,
                (!tip_text.is_empty()).then(|| tip_text.clone()),
                t,
                cx,
            )
        })
        .into()
    })
    .on_click(move |_, _, cx| {
        on_action(link_action(&url_click), cx);
    })
}

fn link_action(url: &str) -> RowAction {
    match crate::files::document_link_path(url) {
        Some(path) => RowAction::OpenFile {
            path: path.to_string_lossy().into_owned(),
        },
        None => RowAction::OpenUrl { url: url.into() },
    }
}

fn split_trailing_punct(word: &str) -> (&str, &str) {
    let trimmed = word.trim_end_matches(['.', ':', ';', '!', '?', ',']);
    (trimmed, &word[trimmed.len()..])
}

/// Leading punctuation after optional whitespace, and the rest of the string.
/// Used to hang a period or comma on the preceding badge so `[4].` has no gap.
fn leading_punctuation(s: &str) -> Option<(&str, &str)> {
    let trimmed = s.trim_start();
    let n = trimmed
        .chars()
        .take_while(|&ch| matches!(ch, ',' | '.' | ':' | ';' | '!' | '?' | ')'))
        .map(char::len_utf8)
        .sum::<usize>();
    (n > 0).then_some((&trimmed[..n], &trimmed[n..]))
}

/// Hang `punct` on the last flex item. `pull` tucks punctuation closer to a
/// compact `[n]` marker; full-height chips keep `0.` so punctuation sits
/// cleanly outside the chip's right border.
fn attach_punctuation(
    elements: &mut Vec<AnyElement>,
    punct: &str,
    pull: f32,
    t: Tokens,
    runs: &FlowRuns,
    alpha: Option<f32>,
) {
    let Some(prev) = elements.pop() else {
        return;
    };
    let ink = alpha.map_or(crate::style::body_ink(t), |a| {
        crate::style::body_ink(t).opacity(a)
    });
    elements.push(
        div()
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .child(prev)
            .child(
                div()
                    .flex_none()
                    .when(pull != 0., |d| d.ml(zpx(-pull)))
                    .text_color(ink)
                    .child(flow_text(punct.to_string(), false, runs)),
            )
            .into_any_element(),
    );
}

/// GitHub-style line references in prose. Tree entries remain literal filenames.
fn file_line_anchor(path: &str) -> Option<(&str, u32)> {
    let (base, anchor) = path.rsplit_once("#L")?;
    if base.is_empty() || base.contains(['#', '?']) || base.contains("://") {
        return None;
    }
    let number = |s: &str| {
        if !s.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        s.parse::<u32>().ok().filter(|n| *n > 0)
    };
    let (start, end) = anchor.split_once("-L").map_or((anchor, None), |(a, b)| (a, Some(b)));
    let line = number(start)?;
    if let Some(end) = end && number(end)? < line {
        return None;
    }
    Some((base, line))
}

pub(crate) fn looks_like_file_path(s: &str, is_code: bool) -> Option<String> {
    const EXTENSIONS: &[&str] = &[
        "go",
        "rs",
        "ts",
        "tsx",
        "js",
        "jsx",
        "py",
        "md",
        "json",
        "toml",
        "yaml",
        "yml",
        "html",
        "htm",
        "css",
        "scss",
        "sh",
        "bash",
        "zsh",
        "c",
        "h",
        "cpp",
        "hpp",
        "cc",
        "sql",
        "proto",
        "txt",
        "lock",
        "svg",
        "png",
        "jpg",
        "jpeg",
        "gif",
        "webp",
        "xml",
        "csv",
        "tsv",
        "env",
        "log",
        "java",
        "kt",
        "swift",
        "rb",
        "php",
        "vue",
        "svelte",
        "lua",
        "graphql",
        "gql",
        "tf",
        "dockerfile",
        "makefile",
    ];
    const SPECIAL_FILES: &[&str] = &[
        "makefile",
        "dockerfile",
        "gemfile",
        "procfile",
        "license",
        "licence",
    ];
    const SYSTEM_ROOTS: &[&str] = &[
        "/Users/",
        "/home/",
        "/private/",
        "/tmp/",
        "/var/",
        "/opt/",
        "/usr/",
        "/Applications/",
        "/Volumes/",
    ];

    let s = s.trim();
    if s.is_empty() || s.contains("://") || s.starts_with("http") {
        return None;
    }
    if let Some((base, _)) = file_line_anchor(s) {
        return looks_like_file_path(base, is_code).map(|_| s.to_string());
    }
    // Web endpoints, query params, route parameters, or fragments are not files
    if s.contains('?') || s.contains('#') || s.contains('{') || s.contains('}') {
        return None;
    }

    let s = s.trim_matches(|c: char| {
        matches!(
            c,
            '`' | '"' | '\'' | '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>' | ',' | ';'
        )
    });
    let trimmed = s.trim_end_matches(['.', ':', ';', '!', '?', ',']);
    if trimmed.is_empty() {
        return None;
    }

    // Paths starting with `/` are web endpoints (e.g. `/llms.txt`, `/robots.txt`, `/api/users`),
    // unless they are absolute filesystem paths starting with a known system root.
    if trimmed.starts_with('/') && !SYSTEM_ROOTS.iter().any(|root| trimmed.starts_with(root)) {
        return None;
    }

    if !trimmed.contains(['/', '.'])
        && !SPECIAL_FILES
            .iter()
            .any(|f| trimmed.eq_ignore_ascii_case(f))
    {
        return None;
    }

    let mut part_count = 0usize;
    let mut filename = "";
    for part in trimmed.split('/').filter(|p| !p.is_empty()) {
        part_count += 1;
        filename = part;
    }
    if part_count == 0 {
        return None;
    }

    if SPECIAL_FILES
        .iter()
        .any(|f| filename.eq_ignore_ascii_case(f))
    {
        return Some(trimmed.to_string());
    }
    if filename.starts_with('.') && filename.len() > 1 && !filename.starts_with("..") {
        return Some(trimmed.to_string());
    }

    if let Some((stem, ext)) = filename.rsplit_once('.') {
        if stem.is_empty()
            || ext.chars().all(|c| c.is_ascii_digit())
            || stem.chars().all(|c| c.is_ascii_digit())
        {
            return None;
        }
        if part_count > 1 {
            if (1..=8).contains(&ext.len()) && ext.chars().all(|c| c.is_ascii_alphanumeric()) {
                return Some(trimmed.to_string());
            }
        } else if is_code || EXTENSIONS.iter().any(|e| ext.eq_ignore_ascii_case(e)) {
            if EXTENSIONS.iter().any(|e| ext.eq_ignore_ascii_case(e)) {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

struct FileTip {
    icon: Icon,
    title: String,
    hint: String,
    tokens: Tokens,
    entrance: crate::view::tooltip::Entrance,
}

impl Render for FileTip {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let t = self.tokens;
        let body = crate::view::tooltip::surface(t)
            .max_w(zpx(320.))
            .flex()
            .flex_row()
            .items_center()
            .gap(zpx(6.))
            .px(zpx(10.))
            .py(zpx(6.))
            .child(
                div()
                    .flex_none()
                    .text_color(c(t.accent))
                    .child(self.icon.el(zpx(13.))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis_middle()
                            .t_small()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(c(t.text))
                            .child(self.title.clone()),
                    )
                    .child(
                        div()
                            .t_caption()
                            .text_color(c(t.text_muted))
                            .child(self.hint.clone()),
                    ),
            );
        crate::view::tooltip::enter(body, &self.entrance, window)
    }
}

/// An interactive file chip rendered inline in response prose.
/// `max_w` caps the chip so a long path ellipsizes inside a bubble or prose column.
fn file_inline_chip(
    id: &str,
    path: &str,
    t: Tokens,
    max_w: gpui::Pixels,
    on_action: OnRowAction,
    runs: &FlowRuns,
) -> gpui::Stateful<gpui::Div> {
    let (path, line) = file_line_anchor(path).map_or((path, None), |(p, n)| (p, Some(n)));
    let basename = std::path::Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(path);
    let display_path = match line {
        Some(n) => format!("{basename}:{n}"),
        None => basename.to_string(),
    };
    let file_kind = crate::files::FileKind::of(std::path::Path::new(path));
    let is_image = matches!(file_kind, FileKind::Image | FileKind::Svg);
    let icon = file_kind.icon();
    let click_path = path.to_string();
    let tip_title = if is_image {
        basename
    } else {
        path
    }
    .to_string();
    let tip_hint = if is_image {
        "Click to enlarge"
    } else {
        "Click to open file"
    };

    div()
        .id(ElementId::Name(format!("fchip-{id}").into()))
        .flex_none()
        .max_w(max_w)
        .min_w_0()
        .h(zpx(19.))
        .px(zpx(5.))
        .flex()
        .flex_row()
        .items_center()
        .gap(zpx(3.5))
        .rounded(crate::style::r_sm())
        .bg(c(t.text).opacity(0.048))
        .overflow_hidden()
        .cursor_pointer()
        .hover(|s| s.text_color(c(t.text)))
        .hover_fade(c(t.hover), Some(c(t.selected)))
        .child(
            div()
                .flex_none()
                .text_color(c(t.text_muted))
                .child(icon.el(zpx(10.5))),
        )
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis_middle()
                .font_family(crate::style::SANS)
                .text_size(zpx(12.))
                .line_height(zpx(15.))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(c(t.text))
                .child(flow_text(display_path, true, runs)),
        )
        .keel_tooltip(move |_, cx| {
            cx.new(|_| FileTip {
                entrance: crate::view::tooltip::Entrance::new(),
                icon,
                title: tip_title.clone(),
                hint: tip_hint.into(),
                tokens: t,
            })
            .into()
        })
        .on_click(move |_, _, cx| {
            let action = if is_image {
                RowAction::OpenImage {
                    path: click_path.clone(),
                }
            } else if line.is_some() {
                RowAction::OpenFileAt { path: click_path.clone(), line }
            } else {
                RowAction::OpenFile {
                    path: click_path.clone(),
                }
            };
            on_action(action, cx);
        })
}

/// Bot mentions to draw as chips in `text`: `@Name` outside code spans and
/// link labels, and never inside a URL. Ranges include the `@`.
fn bot_mention_ranges<'a>(
    text: &str,
    spans: &[InlineSpan],
    bots: &'a [Bot],
) -> Vec<(Range<usize>, &'a Bot)> {
    if bots.is_empty() || !text.contains('@') {
        return Vec::new();
    }
    keel_proto::bots::mentioned_bots(text, bots)
        .into_iter()
        .filter(|(range, _)| {
            !spans.iter().any(|span| {
                (span.style.code || span.link.is_some() || span.frame_link.is_some())
                    && span.range.start < range.end
                    && range.start < span.range.end
            }) && !mention_inside_url(text, range.start)
        })
        .collect()
}

/// `@Name` after `https://x/` is a path segment, not an address.
fn mention_inside_url(text: &str, at: usize) -> bool {
    let token_start = text[..at].rfind(char::is_whitespace).map_or(0, |ix| ix + 1);
    text[token_start..at].contains("://")
}

/// Whether a paragraph needs the chip layout (links, frame tags, file paths,
/// or bot mentions). Path-like tokens inside a multi-word code span do not count:
/// inline code stays one text run unless the whole span is a file path.
#[cfg(test)]
fn needs_inline_chips(text: &str, spans: &[InlineSpan]) -> bool {
    needs_inline_chips_with(text, spans, &[])
}

fn needs_inline_chips_with(
    text: &str,
    spans: &[InlineSpan],
    mentions: &[(Range<usize>, &Bot)],
) -> bool {
    if !mentions.is_empty() {
        return true;
    }
    if spans
        .iter()
        .any(|s| s.link.is_some() || s.frame_link.is_some())
    {
        return true;
    }
    if spans
        .iter()
        .any(|s| s.style.code && looks_like_file_path(&text[s.range.clone()], true).is_some())
    {
        return true;
    }
    let mut cursor = 0;
    for span in spans {
        if span.range.start > cursor {
            let plain = &text[cursor..span.range.start];
            if plain
                .split_whitespace()
                .any(|w| looks_like_file_path(w, false).is_some())
            {
                return true;
            }
        }
        cursor = span.range.end;
    }
    if cursor < text.len() {
        let plain = &text[cursor..];
        if plain
            .split_whitespace()
            .any(|w| looks_like_file_path(w, false).is_some())
        {
            return true;
        }
    }
    false
}

/// A typed `@Name` as an inline pill: the bot's mini portrait and its name in
/// the bot's accent. The name is a flow run, so Cmd-C keeps the mention in the
/// sentence; the avatar is decoration and is not copied.
fn bot_mention_chip(
    id: &str,
    bot: &Bot,
    t: Tokens,
    max_w: gpui::Pixels,
    rc: &RowContext,
    runs: &FlowRuns,
) -> AnyElement {
    let name = flow_text(format!("@{}", bot.name.trim()), true, runs);
    bot_chip(
        id,
        bot,
        t,
        max_w,
        rc.bot_avatars.get(&bot.id).map(std::path::PathBuf::as_path),
        rc.clock_epoch,
        rc.reduced,
        name,
    )
    .into_any_element()
}

/// The pill itself: tinted by the bot's accent, its mini portrait (or custom
/// avatar) first, then `name`. The transcript fills `name` with a selectable
/// flow run; the composer's inline mention passes plain text, so a mention
/// looks the same typed as it does sent.
pub(crate) fn bot_chip(
    id: &str,
    bot: &Bot,
    t: Tokens,
    max_w: gpui::Pixels,
    avatar_path: Option<&std::path::Path>,
    clock_epoch: std::time::Instant,
    reduced: bool,
    name: impl IntoElement,
) -> gpui::Stateful<gpui::Div> {
    let accent = c(bot.appearance.color.accent_rgba());
    div()
        .id(ElementId::Name(format!("bot-mention-{id}").into()))
        .flex_none()
        .h(zpx(20.))
        .max_w(max_w)
        .pl(zpx(2.))
        .pr(zpx(6.))
        .flex()
        .flex_row()
        .items_center()
        .gap(zpx(3.))
        .rounded(crate::style::r_sm())
        .bg(accent.opacity(0.10))
        .border_1()
        .border_color(accent.opacity(0.28))
        .child(crate::teammate_avatar::render_bot_avatar(
            &bot.id,
            bot.appearance,
            avatar_path,
            bot.is_creator(),
            crate::teammate_avatar::BotMood::Still,
            15.,
            clock_epoch,
            t,
            reduced,
        ))
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(zpx(13.))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(accent)
                .child(name),
        )
}

/// Pixel cap for an inline file chip. `bubble_max_w` is already window
/// pixels (`px`); `prose_max_w` is design pixels (`zpx`). Hard-capped like
/// the block file chip so a shrink-to-fit bubble cannot grow past the path.
fn inline_chip_max_w(rc: &RowContext) -> gpui::Pixels {
    const CHIP_CHROME: f32 = 32.;
    const HARD_CAP: f32 = 340.;
    let from_prose = ((rc.prose_max_w - CHIP_CHROME).max(120.)) * crate::style::zoom();
    let from_bubble = rc
        .bubble_max_w
        .map(|w| (w - CHIP_CHROME).max(120.))
        .unwrap_or(from_prose);
    px(from_bubble
        .min(from_prose)
        .min(HARD_CAP * crate::style::zoom()))
}

/// Inline code matches the sentence: slightly smaller mono, normal weight,
/// crisp readability (APCA Lc -84 in dark mode). StyledText skips backgrounds
/// because HighlightStyle paints full line-height slabs; SelectableFlow renders
/// a compact rounded tint pill instead.
const INLINE_CODE_PX: f32 = 12.5;

fn inline_code_color(t: Tokens) -> Hsla {
    crate::style::inline_code_ink(t)
}

fn inline_highlight(style: &crate::markdown::InlineStyle, t: Tokens) -> gpui::HighlightStyle {
    gpui::HighlightStyle {
        // Code stays at the body's weight. Bold still leads; code does not.
        font_weight: if style.code {
            None
        } else {
            style.bold.then_some(gpui::FontWeight::SEMIBOLD)
        },
        font_style: style.italic.then_some(gpui::FontStyle::Italic),
        strikethrough: style.strike.then(|| gpui::StrikethroughStyle {
            thickness: px(1.),
            color: None,
        }),
        color: if style.code {
            Some(inline_code_color(t))
        } else if style.bold {
            Some(c(t.text))
        } else {
            None
        },
        ..Default::default()
    }
}

/// Spans are local to this slice. Animated ranges use the block's byte offsets.
/// Code ranges switch to `MONO`. HighlightStyle cannot change family, so the
/// family override is a second pass on the same ranges. gpui only applies an
/// override when the whole run sits inside it, and highlights are what split
/// the runs, so every code span is also a highlight.
fn styled_prose(
    text: &str,
    spans: &[InlineSpan],
    paint_origin: usize,
    t: Tokens,
    ink: Option<stream::InkSlice<'_>>,
    now: std::time::Instant,
) -> gpui::StyledText {
    let end = text.len();
    let mut highlights = Vec::new();
    let mut families = Vec::new();
    for span in spans {
        let start = span.range.start;
        let stop = span.range.end.min(end);
        if start >= stop || span.link.is_some() {
            continue;
        }
        let local = start..stop;
        highlights.push((local.clone(), inline_highlight(&span.style, t)));
        if span.style.code {
            families.push((local, gpui::SharedString::from(MONO)));
        }
    }
    let mut styled = gpui::StyledText::new(text.to_string());
    if let Some(ink) = ink {
        styled = styled.with_highlights(gpui::combine_highlights(
            highlights, ink.highlights(now, paint_origin, text.len()),
        ));
    } else if !highlights.is_empty() {
        styled = styled.with_highlights(highlights);
    }
    if !families.is_empty() {
        styled = styled.with_font_family_overrides(families);
    }
    styled
}

/// Merge style fragments of a native link back into one activation range.
fn frame_text_ranges(spans: &[InlineSpan]) -> Vec<(Range<usize>, FrameTag)> {
    let mut ranges: Vec<(Range<usize>, FrameTag)> = Vec::new();
    for span in spans {
        let Some(tag) = &span.frame_link else { continue };
        if let Some((range, last_tag)) = ranges.last_mut()
            && range.end == span.range.start
            && last_tag == tag
        {
            range.end = span.range.end;
        } else {
            ranges.push((span.range.clone(), tag.clone()));
        }
    }
    ranges
}

fn design_frame_icon(frame: &keel_proto::design_frames::FrameRef) -> Icon {
    use keel_proto::design_frames::FrameNodeKind;
    match frame.layer_kind {
        Some(FrameNodeKind::Frame) if frame.is_nested() => Icon::ProjectLayers,
        Some(FrameNodeKind::Rect) => Icon::Rectangle,
        Some(FrameNodeKind::Text) => Icon::FileText,
        Some(FrameNodeKind::Image) => Icon::Image,
        _ => Icon::LayoutTemplate,
    }
}

fn design_frame_tip(tag: &FrameTag, t: Tokens, cx: &mut gpui::App) -> gpui::AnyView {
    cx.new(|_| FileTip {
        entrance: crate::view::tooltip::Entrance::new(),
        icon: design_frame_icon(tag.reference()),
        title: tag.title(),
        hint: format!("Open in Design Frames · {}", tag.coordinates()),
        tokens: t,
    }).into()
}

fn is_frame_activation(event: &gpui::ClickEvent, window: &mut Window, cx: &mut gpui::App) -> bool {
    match event {
        gpui::ClickEvent::Mouse(mouse) => {
            let delta = mouse.up.position - mouse.down.position;
            mouse.down.click_count == 1
                && !event.modifiers().modified()
                && f32::from(delta.x).abs().max(f32::from(delta.y).abs()) <= 3.
                && !gpui_base::TextSelection::has_selection(window, cx)
        }
        gpui::ClickEvent::Keyboard(_) => true,
        gpui::ClickEvent::Touch(touch) => touch.tap_count == 1 && !touch.long_press,
    }
}

/// Shared inline and fallback treatment. The layout glyph is decoration, not
/// part of the selectable reply. The entire chip is one native link target.
fn design_frame_chip(
    id: String,
    tag: &FrameTag,
    label: impl IntoElement,
    max_w: Pixels,
    rc: &RowContext,
) -> gpui::Stateful<gpui::Div> {
    let t = rc.tokens;
    let blue = c(t.info);
    let frame = tag.reference().clone();
    let hover_frame = frame.clone();
    let icon = design_frame_icon(&frame);
    let tip = tag.clone();
    let title = tag.title();
    let on_action = rc.on_action.clone();
    let on_hover_action = rc.on_action.clone();
    div()
        .id(ElementId::Name(id.into()))
        .role(gpui::Role::Link)
        .focusable()
        .tab_stop(true)
        .aria_label(format!("Open in Design Frames: {title}"))
        .aria_description(tag.coordinates())
        .flex_none()
        .h(zpx(21.))
        .max_w(max_w)
        .min_w_0()
        .px(zpx(5.))
        .flex()
        .flex_row()
        .items_center()
        .gap(zpx(4.))
        .rounded(crate::style::r_sm())
        .border_1()
        .border_color(blue.opacity(0.22))
        .bg(blue.opacity(0.10))
        .text_color(blue)
        .cursor_pointer()
        .focus_visible(|s| s.border_color(c(t.focus)))
        .hover(|s| s.bg(blue.opacity(0.16)).border_color(blue.opacity(0.38)))
        .keel_tooltip(move |_, cx| design_frame_tip(&tip, t, cx))
        .on_hover(move |hovered, _, cx| {
            on_hover_action(
                RowAction::HoverDesignFrame {
                    frame: (*hovered).then(|| hover_frame.clone()),
                },
                cx,
            );
        })
        .on_click(move |event, window, cx| {
            if is_frame_activation(event, window, cx) {
                on_action(RowAction::OpenDesignFrame { frame: frame.clone() }, cx);
            }
        })
        .child(div().flex_none().child(icon.el(zpx(12.))))
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_size(zpx(13.))
                .line_height(zpx(18.))
                .font_weight(gpui::FontWeight::MEDIUM)
                .child(label),
        )
}

/// Closing punctuation belongs beside the tag, but outside its interactive
/// boundary. The pair should wrap atomically, even in a narrow main chat.
/// Only adjacent marks count; carry a tight suffix such as `’s` or `—new`
/// with the punctuation so selecting or wrapping a sentence doesn't split it.
fn frame_attached_suffix(text: &str) -> &str {
    const CLOSING: &str = ",.:;!?)]}］\"'”’»›…—–，。！？：；）】》」』、";
    if text.starts_with(|ch| CLOSING.contains(ch)) {
        &text[..text.find(char::is_whitespace).unwrap_or(text.len())]
    } else {
        ""
    }
}

/// Text with its inline styles: bold, italic, strikethrough, inline code,
/// links, and clickable file chips.
fn inline_text(
    id: String,
    text: &str,
    spans: &[InlineSpan],
    order: u64,
    ink: Option<stream::InkSlice<'_>>,
    origin: usize,
    rc: &RowContext,
) -> AnyElement {
    let t = rc.tokens;
    let chip_max = inline_chip_max_w(rc);
    let mentions = bot_mention_ranges(text, spans, &rc.mention_bots);
    let frames = frame_text_ranges(spans);

    if !needs_inline_chips_with(text, spans, &mentions) {
        let key = format!("sel-{id}");
        if spans.is_empty() && ink.is_none() {
            return selectable(
                key,
                text,
                order,
                rc,
                |s| s.into_any_element(),
                gpui::StyledText::new(text.to_string()),
            );
        }
        let styled = styled_prose(text, spans, origin, t, ink, rc.now);
        return selectable(key, text, order, rc, |s| s.into_any_element(), styled);
    }

    // A citation, link, or frame tag breaks the paragraph into words. GPUI's Display
    // is Flex, Block, or Grid: a StyledText run is one flex item, and once it
    // wraps its box is as wide as the measure, so a marker after the run starts
    // on the next line instead of in the leftover space of the last one.
    // HighlightStyle cannot shrink a run or shift its baseline, so the marker
    // cannot live inside the text either. Words keep the marker in the sentence.
    let mut slices: Vec<(Range<usize>, crate::markdown::InlineStyle, Option<String>, Option<&FrameTag>)> = Vec::new();
    let mut cursor = 0;
    for span in spans {
        if span.range.start < cursor {
            continue; // a mixed-style fragment inside an emitted frame link
        }
        if span.range.start > cursor {
            slices.push((
                cursor..span.range.start,
                crate::markdown::InlineStyle::default(),
                None,
                None,
            ));
        }
        if let Some((range, frame)) = frames.iter().find(|(range, _)| range.start == span.range.start) {
            slices.push((range.clone(), span.style, None, Some(frame)));
            cursor = range.end;
        } else {
            slices.push((span.range.clone(), span.style, span.link.clone(), None));
            cursor = span.range.end;
        }
    }
    if cursor < text.len() {
        slices.push((
            cursor..text.len(),
            crate::markdown::InlineStyle::default(),
            None,
            None,
        ));
    }

    // Split the styled slices again at bot mentions, so each `@Name` paints
    // as one chip and the words around it keep their markdown styling.
    let mut pieces: Vec<(
        Range<usize>,
        crate::markdown::InlineStyle,
        Option<String>,
        Option<&Bot>,
        Option<&FrameTag>,
    )> = Vec::new();
    for (range, style, link, frame) in slices {
        if let Some(frame) = frame {
            pieces.push((range, style, None, None, Some(frame)));
            continue;
        }
        if range.start >= range.end {
            continue;
        }
        let mut cursor = range.start;
        for (mention, bot) in mentions
            .iter()
            .filter(|(mention, _)| mention.start >= range.start && mention.end <= range.end)
        {
            if mention.start > cursor {
                pieces.push((cursor..mention.start, style, link.clone(), None, None));
            }
            pieces.push((mention.clone(), style, None, Some(*bot), None));
            cursor = mention.end;
        }
        if cursor < range.end {
            pieces.push((cursor..range.end, style, link, None, None));
        }
    }

    let runs: FlowRuns = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let mut elements: Vec<AnyElement> = Vec::new();
    let mut item_ix = 0;
    let mut hug_next = false;
    let mut prev_is_marker = false;
    let mut frame_end = None;
    for (mut range, style, link, bot, frame) in pieces {
        let follows_frame = frame_end.take() == Some(range.start);
        let range_alpha = |r: &Range<usize>| -> Option<f32> {
            ink.and_then(|s| s.alpha_for(rc.now, origin + r.start, r.len()))
        };
        if let Some(frame) = frame {
            let label = &text[range.clone()];
            let space_before = text[..range.start].ends_with(char::is_whitespace);
            let max_w = zpx((rc.column_w.min(rc.prose_max_w) - 24.).clamp(1., 260.));
            let chip_alpha = range_alpha(&range);
            let chip = design_frame_chip(
                format!("frame-flow-{id}-{item_ix}"),
                frame,
                flow_text(label.to_owned(), space_before, &runs),
                max_w,
                rc,
            )
            .when_some(chip_alpha, |d, a| {
                d.opacity(a).relative().top(zpx(1.5 * (1. - a)))
            });
            if !space_before && let Some(before) = elements.pop() {
                // Keep an immediately preceding opening quote/bracket with
                // its referenced name instead of leaving it on the last line.
                elements.push(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .child(before)
                        .child(chip)
                        .into_any_element(),
                );
            } else {
                elements.push(chip.into_any_element());
            }
            item_ix += 1;
            frame_end = Some(range.end);
            hug_next = false;
            prev_is_marker = false;
            continue;
        }
        if follows_frame && link.is_none() && bot.is_none() && !style.code {
            let punct = frame_attached_suffix(&text[range.clone()]);
            if !punct.is_empty() {
                let p_alpha =
                    ink.and_then(|s| s.alpha_for(rc.now, origin + range.start, punct.len()));
                attach_punctuation(&mut elements, punct, 0., t, &runs, p_alpha);
                range.start += punct.len();
                if range.is_empty() {
                    continue;
                }
            }
        }
        if let Some(bot) = bot {
            let chip_alpha = range_alpha(&range);
            let el = bot_mention_chip(&format!("{id}-{item_ix}"), bot, t, chip_max, rc, &runs);
            elements.push(if let Some(a) = chip_alpha {
                div()
                    .flex_none()
                    .opacity(a)
                    .relative()
                    .top(zpx(1.5 * (1. - a)))
                    .child(el)
                    .into_any_element()
            } else {
                el
            });
            item_ix += 1;
            hug_next = true;
            prev_is_marker = false;
            continue;
        }
        if let Some(url) = link {
            let chip_alpha = range_alpha(&range);
            let label = &text[range];
            if url.starts_with("file://") || looks_like_file_path(&url, true).is_some() {
                let file_path = url.strip_prefix("file://").unwrap_or(&url);
                elements.push(
                    file_inline_chip(
                        &format!("{id}-{item_ix}"),
                        file_path,
                        t,
                        chip_max,
                        rc.on_action.clone(),
                        &runs,
                    )
                    .when(hug_next, |d| d.ml(zpx(-3.2)))
                    .when_some(chip_alpha, |d, a| {
                        d.opacity(a).relative().top(zpx(1.5 * (1. - a)))
                    })
                    .into_any_element(),
                );
                item_ix += 1;
                hug_next = true;
                prev_is_marker = false;
                continue;
            }
            let host = url_host(&url);
            start_favicon_fetch(&host);
            fetch_preview_title(url.clone());
            let display_label = url_chip_label(label, &url);
            let is_marker = is_marker_label(&display_label);
            elements.push(
                link_chip(
                    &format!("{id}-{item_ix}"),
                    &display_label,
                    &url,
                    t,
                    rc.on_action.clone(),
                )
                .when(hug_next && !is_marker, |d| d.ml(zpx(-3.2)))
                .when_some(chip_alpha, |d, a| {
                    d.opacity(a).relative().top(zpx(1.5 * (1. - a)))
                })
                .into_any_element(),
            );
            item_ix += 1;
            hug_next = true;
            prev_is_marker = is_marker;
        } else {
            let slice_start = range.start;
            let slice_end = range.end;
            let slice_str = &text[range];
            if style.code {
                if let Some(file_path) = looks_like_file_path(slice_str.trim(), true) {
                    let chip_alpha =
                        ink.and_then(|s| s.alpha_for(rc.now, origin + slice_start, slice_end - slice_start));
                    elements.push(
                        file_inline_chip(
                            &format!("{id}-{item_ix}"),
                            &file_path,
                            t,
                            chip_max,
                            rc.on_action.clone(),
                            &runs,
                        )
                        .when(hug_next, |d| d.ml(zpx(-3.2)))
                        .when_some(chip_alpha, |d, a| {
                            d.opacity(a).relative().top(zpx(1.5 * (1. - a)))
                        })
                        .into_any_element(),
                    );
                    item_ix += 1;
                    hug_next = true;
                    prev_is_marker = false;
                    continue;
                }
                // Compact rounded tonal pill inside SelectableFlow (no full line-height slab).
                let mut first_in_code = true;
                let mut code_cursor = slice_start;
                for code_word in slice_str.split_whitespace() {
                    let pull =
                        first_in_code && hug_next && !slice_str.starts_with(char::is_whitespace);
                    first_in_code = false;
                    let rel = text[code_cursor..slice_end].find(code_word).unwrap_or(0);
                    let word_start = code_cursor + rel;
                    code_cursor = word_start + code_word.len();
                    let pill_alpha = ink
                        .and_then(|ink| ink.fade_for(rc.now, origin + word_start, code_word.len()))
                        .map_or(1., |fade| (1. - fade).clamp(0., 1.));
                    let code_el = if let Some(ink) = ink {
                        let styled = gpui::StyledText::new(code_word.to_string())
                            .with_highlights(ink.highlights(
                                rc.now,
                                origin + word_start,
                                code_word.len(),
                            ));
                        flow_styled_text(styled, code_word, !pull, &runs)
                    } else {
                        flow_text(code_word.to_string(), !pull, &runs)
                    };
                    elements.push(
                        div()
                            .flex_none()
                            .when(pull, |d| d.ml(zpx(-3.2)))
                            .when(pill_alpha < 0.999, |d| {
                                d.relative().top(zpx(1.2 * (1. - pill_alpha)))
                            })
                            .px(zpx(4.))
                            .py(zpx(1.))
                            .rounded(crate::style::r_sm())
                            .bg(c(t.text).opacity(0.065 * pill_alpha))
                            .text_color(inline_code_color(t))
                            .font_family(MONO)
                            .text_size(zpx(INLINE_CODE_PX))
                            .line_height(zpx(15.))
                            .font_weight(gpui::FontWeight::NORMAL)
                            .child(code_el)
                            .into_any_element(),
                    );
                    item_ix += 1;
                }
                hug_next = !slice_str.ends_with(char::is_whitespace);
                prev_is_marker = false;
                continue;
            }

            let push_plain_word = |word_str: &str,
                                   elements: &mut Vec<AnyElement>,
                                   item_ix: &mut usize,
                                   hug_next: &mut bool,
                                   prev_is_marker: &mut bool| {
                let word_byte_start =
                    origin + (word_str.as_ptr() as usize - text.as_ptr() as usize);
                let mut word: std::borrow::Cow<'_, str> = std::borrow::Cow::Borrowed(word_str);
                if *hug_next {
                    if let Some((punct, rest)) = leading_punctuation(&word) {
                        let pull = if *prev_is_marker {
                            MARKER_PUNCT_PULL
                        } else {
                            0.
                        };
                        let p_alpha =
                            ink.and_then(|s| s.alpha_for(rc.now, word_byte_start, punct.len()));
                        attach_punctuation(elements, punct, pull, t, &runs, p_alpha);
                        *prev_is_marker = false;
                        if rest.is_empty() {
                            *hug_next = false;
                            return;
                        }
                        word = std::borrow::Cow::Owned(rest.to_string());
                    }
                }
                let word_start = word_byte_start + word_str.len() - word.len();
                let is_bullet = word == "·" || word == "•" || word == "◦" || word == "▪";
                let is_punct = word == ","
                    || word == "."
                    || word == ":"
                    || word == ";"
                    || word == "!"
                    || word == "?"
                    || word == ")";
                let (trimmed_word, trailing_punct) = split_trailing_punct(&word);
                if let Some(file_path) = looks_like_file_path(trimmed_word, false) {
                    let chip_alpha =
                        ink.and_then(|s| s.alpha_for(rc.now, word_start, trimmed_word.len()));
                    elements.push(
                        file_inline_chip(
                            &format!("{id}-{item_ix}"),
                            &file_path,
                            t,
                            chip_max,
                            rc.on_action.clone(),
                            &runs,
                        )
                        .when_some(chip_alpha, |d, a| {
                            d.opacity(a).relative().top(zpx(1.5 * (1. - a)))
                        })
                        .into_any_element(),
                    );
                    *item_ix += 1;
                    if !trailing_punct.is_empty() {
                        let p_alpha = ink.and_then(|s| {
                            s.alpha_for(rc.now, word_start + trimmed_word.len(), trailing_punct.len())
                        });
                        attach_punctuation(elements, trailing_punct, 0., t, &runs, p_alpha);
                    }
                } else if is_bullet {
                    let b_alpha = ink.and_then(|s| s.alpha_for(rc.now, word_start, word.len()));
                    elements.push(
                        div()
                            .flex_none()
                            .px(zpx(1.))
                            .text_color(c(t.text_faint))
                            .when_some(b_alpha, |d, a| d.opacity(a))
                            .child(flow_text(word.into_owned(), true, &runs))
                            .into_any_element(),
                    );
                    *item_ix += 1;
                } else {
                    let el = div()
                        .flex_none()
                        .when(is_punct, |d| d.ml(zpx(-3.2)))
                        .when(style.bold, |d| {
                            d.font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(c(t.text))
                        })
                        .when(!style.bold, |d| d.text_color(crate::style::body_ink(t)))
                        .when(style.italic, |d| d.italic())
                        .when(style.strike, |d| d.line_through())
                        .child(if let Some(ink) = ink {
                            let styled = gpui::StyledText::new(word.to_string())
                                .with_highlights(ink.highlights(rc.now, word_start, word.len()));
                            flow_styled_text(styled, &word, !is_punct, &runs)
                        } else {
                            flow_text(word.into_owned(), !is_punct, &runs)
                        });
                    elements.push(el.into_any_element());
                    *item_ix += 1;
                }
                *hug_next = false;
                *prev_is_marker = false;
            };

            for word_str in slice_str.split_whitespace() {
                push_plain_word(
                    word_str,
                    &mut elements,
                    &mut item_ix,
                    &mut hug_next,
                    &mut prev_is_marker,
                );
            }
            hug_next = !slice_str.is_empty() && !slice_str.ends_with(char::is_whitespace);
        }
    }

    let flow = div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_row()
        .flex_wrap()
        // gpui-fast leaf text nodes report no font baseline to Taffy, so
        // items_baseline() aligns to box bottom (for text) vs icon bottom (for
        // flex chips) and drops chips ~6px below the line. items_center()
        // centers chips cleanly within the line-height box.
        .items_center()
        .gap_x(zpx(3.2))
        .gap_y(zpx(0.))
        .children(elements);

    SelectableFlow {
        key: format!("sel-{id}").into(),
        runs,
        child: flow.into_any_element(),
        order: rc.order + order,
        color: c(rc.tokens.selection),
    }
    .into_any_element()
}

/// Text that joins the window's drag selection (Cmd-C copies it). `wrap`
/// builds the painted element around `styled`, e.g. to keep links clickable.
/// `order` ranks it within its row.
// ponytail: rows scrolled out of the list drop out of a selection; register
// content keys (`resolve_content_key_with`) if long cross-screen drags matter.
fn selectable(
    key: String,
    text: &str,
    order: u64,
    rc: &RowContext,
    wrap: impl FnOnce(gpui::StyledText) -> AnyElement,
    styled: gpui::StyledText,
) -> AnyElement {
    Selectable {
        key: key.into(),
        text: text.to_string().into(),
        layout: styled.layout().clone(),
        child: wrap(styled),
        order: rc.order + order,
        color: c(rc.tokens.selection),
    }
    .into_any_element()
}

struct Selectable {
    key: SharedString,
    text: SharedString,
    layout: gpui::TextLayout,
    child: AnyElement,
    order: u64,
    color: Hsla,
}

impl IntoElement for Selectable {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl gpui::Element for Selectable {
    type RequestLayoutState = ();
    type PrepaintState = (gpui_base::TextSelectionHandle, gpui::Hitbox);

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> (gpui::LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: gpui::Bounds<Pixels>,
        _: &mut (),
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> (gpui_base::TextSelectionHandle, gpui::Hitbox) {
        self.child.prepaint(window, cx);
        let handle = window
            .use_keyed_state(ElementId::Name(self.key.clone()), cx, |window, cx| {
                let handle = gpui_base::TextSelectionHandle::new("", cx);
                let sub = handle.refresh_window_on_change(window, cx);
                (handle, sub)
            })
            .read(cx)
            .0
            .clone();
        let hitbox = window.insert_hitbox(bounds, gpui::HitboxBehavior::Normal);
        handle.register(
            gpui_base::TextSelectionRegistration::new(hitbox.clone(), bounds)
                .with_document_order(self.order)
                .with_text_bounds(vec![bounds])
                .with_rendered_element(&handle, window, cx),
            window,
            cx,
        );
        (handle, hitbox)
    }

    fn paint(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: gpui::Bounds<Pixels>,
        _: &mut (),
        (handle, hitbox): &mut (gpui_base::TextSelectionHandle, gpui::Hitbox),
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) {
        window.set_cursor_style(gpui::CursorStyle::IBeam, hitbox);
        // Text first, the (translucent) selection over it: under it, inline
        // code's own background covered the selection, leaving holes.
        self.child.paint(window, cx);
        let run = gpui_base::TextSelectionRun::new(self.text.clone(), self.layout.clone(), bounds);
        let range = handle
            .update_runs(&[run], cx)
            .ranges()
            .first()
            .cloned()
            .flatten();
        if let Some(range) = range {
            paint_selection_range(&self.layout, bounds, range, self.color, window);
        }
    }
}

fn paint_selection_range(
    layout: &gpui::TextLayout,
    bounds: gpui::Bounds<Pixels>,
    range: Range<usize>,
    color: Hsla,
    window: &mut Window,
) {
    let (Some(start), Some(end)) = (
        layout.position_for_index(range.start),
        layout.position_for_index(range.end),
    ) else {
        return;
    };
    let lh = layout.line_height();
    let quad = |a: gpui::Point<Pixels>, b: gpui::Point<Pixels>| {
        gpui::fill(gpui::Bounds::from_corners(a, b), color)
    };
    if start.y == end.y {
        window.paint_quad(quad(start, gpui::point(end.x, end.y + lh)));
    } else {
        window.paint_quad(quad(start, gpui::point(bounds.right(), start.y + lh)));
        if end.y > start.y + lh {
            window.paint_quad(quad(
                gpui::point(bounds.left(), start.y + lh),
                gpui::point(bounds.right(), end.y),
            ));
        }
        window.paint_quad(quad(
            gpui::point(bounds.left(), end.y),
            gpui::point(end.x, end.y + lh),
        ));
    }
}

struct FlowRunSlot {
    text: SharedString,
    layout: gpui::TextLayout,
    bounds: std::cell::Cell<gpui::Bounds<Pixels>>,
    sep_before: &'static str,
    fill_gap: bool,
}

type FlowRuns = std::rc::Rc<std::cell::RefCell<Vec<std::rc::Rc<FlowRunSlot>>>>;

fn flow_text(text: String, space_before: bool, runs: &FlowRuns) -> AnyElement {
    let styled = gpui::StyledText::new(text.clone());
    flow_styled_text(styled, &text, space_before, runs)
}

fn flow_styled_text(
    styled: gpui::StyledText,
    text: &str,
    space_before: bool,
    runs: &FlowRuns,
) -> AnyElement {
    flow_styled_run(styled, text, if space_before { " " } else { "" }, true, runs)
}

fn flow_styled_run(
    styled: gpui::StyledText,
    text: &str,
    sep_before: &'static str,
    fill_gap: bool,
    runs: &FlowRuns,
) -> AnyElement {
    let layout = styled.layout().clone();
    let slot = std::rc::Rc::new(FlowRunSlot {
        text: text.to_owned().into(),
        layout,
        bounds: std::cell::Cell::new(gpui::Bounds::default()),
        sep_before,
        fill_gap,
    });
    runs.borrow_mut().push(slot.clone());
    FlowWord {
        slot,
        child: styled.into_any_element(),
    }
    .into_any_element()
}

struct FlowWord {
    slot: std::rc::Rc<FlowRunSlot>,
    child: AnyElement,
}

impl IntoElement for FlowWord {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl gpui::Element for FlowWord {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> (gpui::LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: gpui::Bounds<Pixels>,
        _: &mut (),
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) {
        self.slot.bounds.set(bounds);
        self.child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        _: gpui::Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) {
        self.child.paint(window, cx);
    }
}

struct SelectableFlow {
    key: SharedString,
    runs: FlowRuns,
    child: AnyElement,
    order: u64,
    color: Hsla,
}

impl IntoElement for SelectableFlow {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl gpui::Element for SelectableFlow {
    type RequestLayoutState = ();
    type PrepaintState = (
        gpui_base::TextSelectionHandle,
        std::rc::Rc<std::cell::RefCell<String>>,
        gpui::Hitbox,
    );

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> (gpui::LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: gpui::Bounds<Pixels>,
        _: &mut (),
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> Self::PrepaintState {
        let hitbox = window.insert_hitbox(bounds, gpui::HitboxBehavior::Normal);
        self.child.prepaint(window, cx);
        let (handle, copy_buf) = {
            let state =
                window.use_keyed_state(ElementId::Name(self.key.clone()), cx, |window, cx| {
                    let handle = gpui_base::TextSelectionHandle::new("", cx);
                    let copy_buf = std::rc::Rc::new(std::cell::RefCell::new(String::new()));
                    let buf = copy_buf.clone();
                    handle.copy_with(move |_| buf.borrow().clone(), cx);
                    let sub = handle.refresh_window_on_change(window, cx);
                    (handle, copy_buf, sub)
                });
            let st = state.read(cx);
            (st.0.clone(), st.1.clone())
        };
        handle.register(
            gpui_base::TextSelectionRegistration::new(hitbox.clone(), bounds)
                .with_document_order(self.order)
                .with_text_bounds(vec![bounds])
                .with_rendered_element(&handle, window, cx),
            window,
            cx,
        );
        (handle, copy_buf, hitbox)
    }

    fn paint(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        _: gpui::Bounds<Pixels>,
        _: &mut (),
        (handle, copy_buf, hitbox): &mut Self::PrepaintState,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) {
        window.set_cursor_style(gpui::CursorStyle::IBeam, hitbox);
        self.child.paint(window, cx);
        let slots = self.runs.borrow();
        let sel_runs: Vec<gpui_base::TextSelectionRun> = slots
            .iter()
            .enumerate()
            .map(|(ix, slot)| {
                gpui_base::TextSelectionRun::new(
                    slot.text.clone(),
                    slot.layout.clone(),
                    slot.bounds.get(),
                )
                .with_document_order(ix as u64)
            })
            .collect();
        let projection = handle.update_runs(&sel_runs, cx);
        let mut copied = String::new();
        let mut prev_tail: Option<(Pixels, Pixels, Pixels)> = None;
        for (slot, range) in slots.iter().zip(projection.ranges().iter()) {
            let Some(range) = range.clone() else {
                prev_tail = None;
                continue;
            };
            if !copied.is_empty() && !slot.sep_before.is_empty() {
                copied.push_str(slot.sep_before);
            }
            copied.push_str(&slot.text[range.clone()]);
            let b = slot.bounds.get();
            let lh = slot.layout.line_height();
            if slot.fill_gap
                && let Some((prev_right, prev_top, prev_bottom)) = prev_tail
                && range.start == 0
                && (b.top() - prev_top).abs() < lh * 0.5
                && b.left() > prev_right
            {
                let gap_top = prev_top.min(b.top());
                let gap_bottom = prev_bottom.max(b.top() + lh);
                window.paint_quad(gpui::fill(
                    gpui::Bounds::from_corners(
                        gpui::point(prev_right, gap_top),
                        gpui::point(b.left(), gap_bottom),
                    ),
                    self.color,
                ));
            }
            paint_selection_range(&slot.layout, b, range.clone(), self.color, window);
            prev_tail = (range.end == slot.text.len()).then(|| {
                let end_pos = slot
                    .layout
                    .position_for_index(range.end)
                    .unwrap_or_else(|| gpui::point(b.right(), b.top()));
                (end_pos.x, end_pos.y, end_pos.y + lh)
            });
        }
        *copy_buf.borrow_mut() = copied;
    }
}

/// A table remains one Markdown block for parsing and export. Give GPUI
/// bounded pieces to measure, with one width calculation and scroll offset.
#[derive(Clone, Debug)]
struct TablePart {
    first: bool,
    last: bool,
    weights: std::rc::Rc<[f32]>,
    scroll: gpui::ScrollHandle,
}

impl PartialEq for TablePart {
    fn eq(&self, other: &Self) -> bool {
        self.first == other.first && self.last == other.last && self.weights == other.weights
    }
}

fn table_weights(header: &[Inline], rows: &[Vec<Inline>]) -> std::rc::Rc<[f32]> {
    let cols = header
        .len()
        .max(rows.iter().map(Vec::len).max().unwrap_or(0))
        .max(1);
    let weights: Vec<f32> = (0..cols)
        .map(|col| {
            let longest = header
                .get(col)
                .into_iter()
                .chain(rows.iter().filter_map(|r| r.get(col)))
                .map(|cell| cell.text.chars().count())
                .max()
                .unwrap_or(0);
            longest.clamp(4, 48) as f32
        })
        .collect();
    weights.into()
}

fn partition_tables(
    blocks: Vec<TranscriptBlock>,
    previous: &[TranscriptRowItem],
    message: &str,
) -> Vec<(TranscriptBlock, Option<TablePart>)> {
    // Keep the row count even so zebra striping continues across seams.
    const CHUNK: usize = 8;
    let mut out = Vec::with_capacity(blocks.len());
    for block in blocks {
        if !matches!(&block, TranscriptBlock::Table { rows, .. } if rows.len() > CHUNK) {
            out.push((block, None));
            continue;
        }
        let TranscriptBlock::Table {
            id,
            header,
            align,
            rows,
        } = block
        else {
            unreachable!()
        };
        let weights = table_weights(&header, &rows);
        let scroll = previous
            .iter()
            .take_while(|row| row.message_id == message)
            .find(|row| row.row_id() == id)
            .and_then(|row| row.table_part.as_ref())
            .map(|part| part.scroll.clone())
            .unwrap_or_else(gpui::ScrollHandle::new);
        let mut remaining = rows.into_iter();
        let mut offset = 0;
        while remaining.len() > 0 {
            let first = offset == 0;
            let rows = remaining.by_ref().take(CHUNK).collect();
            let part = TablePart {
                first,
                last: remaining.len() == 0,
                weights: weights.clone(),
                scroll: scroll.clone(),
            };
            out.push((
                TranscriptBlock::Table {
                    id: if first {
                        id.clone()
                    } else {
                        format!("{id}~table-{offset}")
                    },
                    align: align.clone(),
                    header: header.clone(),
                    rows,
                },
                Some(part),
            ));
            offset += CHUNK;
        }
    }
    out
}

/// Exact X offsets of internal column dividers matching Taffy's flex-grow
/// distribution with `flex_basis = 0`, `min_width = min_col`.
fn table_col_dividers(total_w: f32, weights: &[f32], min_col: f32) -> Vec<f32> {
    let cols = weights.len();
    if cols <= 1 || total_w <= 0. {
        return Vec::new();
    }
    let mut fixed = vec![false; cols];
    let mut remaining_w = total_w;
    loop {
        let weight_sum: f32 = weights
            .iter()
            .zip(&fixed)
            .filter_map(|(w, is_fixed)| (!is_fixed).then_some(*w))
            .sum();
        if weight_sum <= 0. {
            break;
        }
        let mut clamped_any = false;
        for (i, w) in weights.iter().enumerate() {
            if !fixed[i] && remaining_w * (*w / weight_sum) < min_col {
                fixed[i] = true;
                remaining_w -= min_col;
                clamped_any = true;
            }
        }
        if !clamped_any {
            break;
        }
    }
    let weight_sum: f32 = weights
        .iter()
        .zip(&fixed)
        .filter_map(|(w, is_fixed)| (!is_fixed).then_some(*w))
        .sum();
    let mut x = 0.;
    let mut dividers = Vec::with_capacity(cols - 1);
    for i in 0..cols - 1 {
        let w = if fixed[i] || weight_sum <= 0. {
            min_col
        } else {
            remaining_w.max(0.) * (weights[i] / weight_sum)
        };
        x += w;
        dividers.push(x);
    }
    dividers
}

fn render_table(
    item: &TranscriptRowItem,
    align: &[ColumnAlign],
    header: &[Inline],
    rows: &[Vec<Inline>],
    rc: &RowContext,
    inside_bubble: bool,
) -> gpui::Div {
    let t = rc.tokens;
    let part = item.table_part.as_ref();
    let first = part.is_none_or(|p| p.first);
    let last = part.is_none_or(|p| p.last);
    let weights = part
        .map(|p| p.weights.clone())
        .unwrap_or_else(|| table_weights(header, rows));
    let cols = weights.len();
    const MIN_COL: f32 = 72.;
    let min_col_px = f32::from(zpx(MIN_COL));
    let min_total_w = min_col_px * cols as f32;
    let avail_w = if inside_bubble {
        rc.bubble_max_w.unwrap_or(rc.column_w)
    } else {
        rc.column_w
    };
    let needs_scroll = min_total_w + 4. > avail_w;
    let show_header = header.iter().any(|cell| !cell.text.is_empty());
    let empty = Inline::default();
    let runs: FlowRuns = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let mut has_flow_cells = false;
    let mut row_el = |key: &str, order: u64, cells: &[Inline], head: bool, zebra: bool, last: bool| {
        div()
            .w_full()
            .flex()
            .flex_row()
            .when(!last, |d| d.border_b_1().border_color(c(t.border)))
            .when(head, |d| {
                d.bg(c(t.surface))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(c(t.text))
            })
            .when(zebra, |d| d.bg(c(t.hover)))
            .children((0..cols).map(|col| {
                let cell = cells.get(col).unwrap_or(&empty);
                let mentions = if cell.spans.is_empty() {
                    Vec::new()
                } else {
                    bot_mention_ranges(&cell.text, &cell.spans, &rc.mention_bots)
                };
                let cell_child = if !needs_inline_chips_with(&cell.text, &cell.spans, &mentions) {
                    has_flow_cells = true;
                    let sep = if col == 0 { "\n" } else { "\t" };
                    let styled = if cell.spans.is_empty() {
                        gpui::StyledText::new(cell.text.clone())
                    } else {
                        styled_prose(&cell.text, &cell.spans, 0, t, None, rc.now)
                    };
                    flow_styled_run(styled, &cell.text, sep, false, &runs)
                } else {
                    inline_text(
                        format!("td-{}-{key}-{col}", item.row_id()),
                        &cell.text,
                        &cell.spans,
                        order + col as u64,
                        None,
                        0,
                        rc,
                    )
                };
                // Columns share the row's width by their longest cell (no
                // fixed fractions plus padding that add up past the edge);
                // long text wraps inside its column.
                let mut column = div().flex_basis(zpx(0.)).min_w(zpx(MIN_COL));
                column.style().flex_grow = Some(weights[col]);
                column
                    .px_2p5()
                    .py(zpx(5.))
                    .when(align.get(col) == Some(&ColumnAlign::Center), |d| {
                        d.text_center()
                    })
                    .when(align.get(col) == Some(&ColumnAlign::Right), |d| {
                        d.text_right()
                    })
                    .child(cell_child)
            }))
    };
    let mut grid = div()
        .relative()
        .w_full()
        .when(needs_scroll, |d| d.min_w(px(min_total_w)))
        .flex()
        .flex_col()
        .text_size(zpx(13.))
        .line_height(zpx(19.))
        .text_color(c(t.text));
    if first && show_header {
        grid = grid.child(row_el("h", 0, header, true, false, rows.is_empty()));
    }
    grid = grid.children(rows.iter().enumerate().map(|(ix, r)| {
        let p = item.table_row_progress(rc.now, rc.reduced, ix);
        row_el(
            &ix.to_string(),
            ((ix + 1) * cols) as u64,
            r,
            false,
            ix % 2 == 1,
            last && ix + 1 == rows.len(),
        )
        .when_some(p, |d, p| {
            d.opacity(0.12 + 0.88 * p)
                .relative()
                .top(zpx(3. * (1. - p)))
        })
    }));
    if cols > 1 {
        let div_weights = weights.clone();
        let line_color = c(t.border);
        let line_w = px(1.);
        grid = grid.child(
            gpui::canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    let total_w = f32::from(bounds.size.width);
                    for dx in table_col_dividers(total_w, &div_weights, min_col_px) {
                        window.paint_quad(gpui::fill(
                            gpui::Bounds::new(
                                gpui::point(bounds.origin.x + px(dx - 1.), bounds.origin.y),
                                gpui::size(line_w, bounds.size.height),
                            ),
                            line_color,
                        ));
                    }
                },
            )
            .absolute()
            .inset_0(),
        );
    }
    let body: AnyElement = if has_flow_cells {
        SelectableFlow {
            key: format!("sel-table-{}", item.row_id()).into(),
            runs,
            child: grid.into_any_element(),
            order: rc.order,
            color: c(t.selection),
        }
        .into_any_element()
    } else {
        grid.into_any_element()
    };
    let content: AnyElement = if needs_scroll {
        let mut scroller = div()
            .id(ElementId::Name(format!("table-{}", item.row_id()).into()))
            .w_full()
            .overflow_x_scroll()
            .when_some(part, |d, part| d.track_scroll(&part.scroll))
            .child(body);
        // A vertical wheel over the table scrolls the transcript, not the table.
        scroller.style().restrict_scroll_to_axis = Some(true);
        scroller.into_any_element()
    } else {
        body
    };
    div()
        .w_full()
        .when(inside_bubble, |d| d.min_w_0())
        .when(first, |d| {
            d.rounded_t(crate::style::r_md())
                .border_t_1()
                .when(rc.dm_gutter.is_none() || inside_bubble, |d| d.mt_1())
        })
        .when(last, |d| {
            d.rounded_b(crate::style::r_md())
                .border_b_1()
                .when(rc.dm_gutter.is_none() || inside_bubble, |d| d.mb_1())
        })
        .border_x_1()
        .border_color(c(t.border))
        .overflow_hidden()
        .child(content)
}

/// Transcript thumbnail size (Zeron's 112×80).
const THUMB_W: f32 = 112.;
const THUMB_H: f32 = 80.;

/// One image in a user bubble: the file when it is on this device, a named
/// placeholder otherwise. Click opens the lightbox.
fn thumbnail(
    item: &TranscriptRowItem,
    ix: usize,
    image: &ImageRef,
    rc: &RowContext,
) -> gpui::Stateful<gpui::Div> {
    let t = rc.tokens;
    let frame = div()
        .id(ElementId::Name(
            format!("thumb-{}-{ix}", item.row_id()).into(),
        ))
        .w(zpx(THUMB_W))
        .h(zpx(THUMB_H))
        .flex_none()
        .rounded(crate::style::r_md())
        .overflow_hidden()
        .border_1()
        .border_color(c(t.border))
        .bg(c(t.surface));
    let placeholder = {
        let name = image.name.clone();
        move || {
            div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_1()
                .text_color(c(t.text_faint))
                .child(Icon::Image.el(zpx(18.)))
                .child(
                    div()
                        .t_caption()
                        .max_w(zpx(THUMB_W - 12.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(name.clone()),
                )
                .into_any_element()
        }
    };
    match image.path.clone() {
        Some(path) => {
            let on_action = rc.on_action.clone();
            let open = path.clone();
            frame
                .cursor_pointer()
                .hover(|s| s.border_color(c(t.focus)))
                .active(|s| s.border_color(c(t.focus)).opacity(0.85))
                .on_click(move |_, _, cx| {
                    on_action(RowAction::OpenImage { path: open.clone() }, cx)
                })
                .child(
                    gpui::img(crate::thumbs::source(
                        path,
                        THUMB_W * crate::style::zoom(),
                        THUMB_H * crate::style::zoom(),
                        true,
                    ))
                    .size_full()
                    .object_fit(gpui::ObjectFit::Cover)
                    .with_fallback(placeholder),
                )
        }
        None => frame.child(placeholder()),
    }
}

/// Teammate 1:1s show up to three clear images and a separate overflow tile.
const SHOT_SQ: f32 = 92.;
const SHOT_GAP: f32 = 8.;
const DM_SHOT_MIN: f32 = 64.;
const DM_SHOT_PREVIEW_LIMIT: usize = 3;

#[derive(Debug, PartialEq)]
struct DmShotStrip {
    previews: usize,
    columns: usize,
    side: f32,
    remaining: usize,
}

impl DmShotStrip {
    fn overflow_index(&self) -> Option<usize> {
        (self.remaining > 0).then_some(self.previews)
    }
}

fn dm_shot_strip(width: f32, count: usize) -> DmShotStrip {
    let previews = count.min(DM_SHOT_PREVIEW_LIMIT);
    let remaining = count - previews;
    let tiles = previews + usize::from(remaining > 0);
    let width = width.max(1.);
    let fit = ((width + SHOT_GAP) / (DM_SHOT_MIN + SHOT_GAP)) as usize;
    let columns = fit.clamp(1, tiles.max(1));
    // Round down before zooming so fractional column widths don't clip a tile.
    let side = ((width - (columns - 1) as f32 * SHOT_GAP) / columns as f32)
        .floor()
        .min(SHOT_SQ);
    DmShotStrip { previews, columns, side, remaining }
}

fn render_dm_shot_gallery(
    item: &TranscriptRowItem,
    paths: &[String],
    column_w: f32,
    rc: &RowContext,
) -> gpui::Div {
    let layout = dm_shot_strip(column_w, paths.len());
    let overflow_index = layout.overflow_index();
    let tiles = layout.previews + usize::from(overflow_index.is_some());
    let rows = (0..tiles).step_by(layout.columns).map(|start| {
        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_row()
            .gap(zpx(SHOT_GAP))
            .children((start..(start + layout.columns).min(tiles)).map(|ix| {
                if Some(ix) == overflow_index {
                    dm_shot_overflow(item, paths, ix, layout.remaining, layout.side, rc)
                } else {
                    shot(item, ix, paths, layout.side, false, rc)
                }
            }))
    });
    div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(zpx(SHOT_GAP))
        .children(rows)
}

fn dm_shot_overflow(
    item: &TranscriptRowItem,
    paths: &[String],
    first_hidden: usize,
    remaining: usize,
    side: f32,
    rc: &RowContext,
) -> gpui::Stateful<gpui::Div> {
    let t = rc.tokens;
    let gallery = paths.to_vec();
    let action = rc.on_action.clone();
    let label = if remaining == 1 {
        "View 1 more image".to_owned()
    } else {
        format!("View {remaining} more images")
    };
    div()
        .id(ElementId::Name(format!("shot-more-{}", item.row_id()).into()))
        .role(gpui::Role::Button)
        .focusable()
        .tab_stop(true)
        .aria_label(label)
        .size(zpx(side))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(crate::style::r_lg())
        .border_1()
        .border_color(c(t.border))
        .bg(c(t.surface))
        .text_size(zpx(16.))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(c(t.text_muted))
        .cursor_pointer()
        .hover(|d| d.bg(c(t.hover)).text_color(c(t.text)))
        .focus_visible(|d| d.border_color(c(t.focus)))
        .active(|d| d.opacity(crate::style::PRESS_OPACITY))
        .child(format!("+{remaining}"))
        .on_click(move |_, _, cx| {
            action(RowAction::OpenImageGallery { paths: gallery.clone(), index: first_hidden }, cx);
        })
}

/// One square thumbnail in a [`TranscriptBlock::Shots`] gallery row. Clicking
/// opens the full-window image modal with the full `paths` list.
fn shot(
    item: &TranscriptRowItem,
    ix: usize,
    paths: &[String],
    side: f32,
    legacy_scrim: bool,
    rc: &RowContext,
) -> gpui::Stateful<gpui::Div> {
    let t = rc.tokens;
    let path = &paths[ix];
    let on_action = rc.on_action.clone();
    let gallery = paths.to_vec();
    let name = std::path::Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string());
    let tip_title = name.clone();
    let tip_hint = if legacy_scrim {
        format!("Click to view all {} images", paths.len())
    } else {
        "Click to enlarge".into()
    };
    let hover_color = c(t.hover);
    div()
        .id(ElementId::Name(
            format!("shot-{}-{ix}", item.row_id()).into(),
        ))
        .relative()
        .size(zpx(side))
        .flex_none()
        .rounded(crate::style::r_lg())
        .overflow_hidden()
        .border_1()
        .border_color(c(t.border))
        .bg(c(t.surface))
        .cursor_pointer()
        .hover(|s| s.border_color(c(t.focus)))
        .active(|s| s.border_color(c(t.focus)).opacity(0.86))
        .when(rc.bot_theme.is_some(), |d| {
            d.role(gpui::Role::Button)
                .focusable()
                .tab_stop(true)
                .aria_label(format!("Open image: {name}"))
                .focus_visible(|s| s.border_color(c(t.focus)))
        })
        .keel_tooltip(move |_, cx| {
            cx.new(|_| FileTip {
                entrance: crate::view::tooltip::Entrance::new(),
                icon: Icon::Image,
                title: tip_title.clone(),
                hint: tip_hint.clone(),
                tokens: t,
            })
            .into()
        })
        .on_click(move |_, _, cx| {
            on_action(
                RowAction::OpenImageGallery {
                    paths: gallery.clone(),
                    index: ix,
                },
                cx,
            )
        })
        .child(
            // Downscaled once, off the main thread, not the full bitmap.
            gpui::img(crate::thumbs::source(
                path,
                side * crate::style::zoom(),
                side * crate::style::zoom(),
                true,
            ))
            .size_full()
            .object_fit(gpui::ObjectFit::Cover)
            .with_fallback(move || {
                div()
                    .size_full()
                    .px_1p5()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_1()
                    .text_color(c(t.text_faint))
                    .child(Icon::Image.el(zpx(18.)))
                    .child(
                        div()
                            .t_caption()
                            .max_w_full()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(name.clone()),
                    )
                    .into_any_element()
            }),
        )
        .child(
            div()
                .absolute()
                .inset_0()
                .bg(hover_color.opacity(0.))
                .hover(|s| s.bg(hover_color.opacity(0.08))),
        )
        .when(legacy_scrim, |d| {
            d.child(
                div()
                    .absolute()
                    .inset_0()
                    .bg(gpui::black().opacity(0.58))
                    .hover(|s| s.bg(gpui::black().opacity(0.46)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .text_size(zpx(18.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(gpui::white())
                            .child("3+"),
                    ),
            )
        })
}

const FILE_CHIP_H: f32 = 32.;

/// A file the turn produced: a small preview (images) or type icon, the
/// name, and its extension. Click previews it in the browser pane when the
/// pane can show it, else opens it with the system app.
fn file_chip(
    item: &TranscriptRowItem,
    ix: usize,
    file: &FileRef,
    rc: &RowContext,
) -> gpui::Stateful<gpui::Div> {
    let t = rc.tokens;
    let kind = file.kind();
    let ext = std::path::Path::new(&file.name)
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_uppercase())
        .unwrap_or_else(|| "FILE".into());
    let badge = div()
        .size(zpx(20.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(crate::style::r_sm())
        .overflow_hidden()
        .bg(c(crate::style::with_alpha(t.accent, 0x24)))
        .text_color(c(t.accent));
    let badge = match kind {
        FileKind::Image | FileKind::Svg => {
            let icon = kind.icon();
            badge.child(
                gpui::img(std::path::PathBuf::from(&file.path))
                    .size_full()
                    .object_fit(gpui::ObjectFit::Cover)
                    .with_fallback(move || icon.el(zpx(12.)).into_any_element()),
            )
        }
        _ => badge.child(kind.icon().el(zpx(12.))),
    };
    let on_action = rc.on_action.clone();
    let path = file.path.clone();
    div()
        .id(ElementId::Name(
            format!("file-{}-{ix}", item.row_id()).into(),
        ))
        .h(zpx(FILE_CHIP_H))
        .max_w(zpx(340.))
        .pl(zpx(6.))
        .pr_2p5()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .rounded(crate::style::r_md())
        .border_1()
        .border_color(c(t.border))
        .bg(c(t.surface))
        .cursor_pointer()
        .hover(|s| s.border_color(c(t.focus)))
        .hover_fade(c(t.hover), Some(c(t.selected)))
        .active(|s| s.border_color(c(t.focus)).opacity(0.85))
        .on_click(move |_, _, cx| on_action(RowAction::OpenFile { path: path.clone() }, cx))
        .child(badge)
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .t_small()
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(c(t.text))
                .child(file.name.clone()),
        )
        .child(
            div()
                .flex_none()
                .t_caption()
                .text_color(c(t.text_faint))
                .child(ext),
        )
        .child(
            div().flex_none().text_color(c(t.text_faint)).child(
                (if kind.previewable() {
                    Icon::Globe
                } else if matches!(kind, FileKind::PowerPoint | FileKind::Document) {
                    Icon::PanelRight
                } else {
                    Icon::External
                })
                .el(zpx(11.)),
            ),
        )
}

/// One of Keel's browser tools as the chat shows it: "Taking screenshot"
/// while it runs, "Took screenshot" after, and its icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BrowserStep {
    pub doing: &'static str,
    pub done: &'static str,
    pub icon: Icon,
}

/// `mcp__keel_browser__browser_screenshot` (or a bare `browser_screenshot`)
/// as a [`BrowserStep`]; `None` for any other tool.
pub fn browser_step(name: &str) -> Option<BrowserStep> {
    let base = crate::browser_trace::tool_base(name)?;
    let icon = crate::browser_trace::icon(crate::browser_trace::op_of(&base));
    let step = |doing, done, _icon: Icon| Some(BrowserStep { doing, done, icon });
    match base.trim_start_matches("browser_") {
        "open_pane" => step("Opening browser", "Opened browser", Icon::Monitor),
        "navigate" => step("Opening page", "Opened page", Icon::Globe),
        "screenshot" => step("Taking screenshot", "Took screenshot", Icon::Camera),
        "snapshot" => step("Reading page", "Read page", Icon::Eye),
        "click" => step("Clicking", "Clicked", Icon::PointerClick),
        "type" => step("Typing", "Typed", Icon::Keyboard),
        "scroll" => step("Scrolling", "Scrolled", Icon::Mouse),
        "request" => step("Asking you", "Asked you", Icon::Comment),
        "complete" => step("Finishing up", "Finished in browser", Icon::Check),
        _ => step("Using browser", "Used browser", Icon::Globe),
    }
}

/// A tool's name as the chat shows it: browser steps by what they did.
fn tool_label(tool: &ToolEntry) -> &str {
    match browser_step(&tool.name) {
        Some(step) if tool.state == "running" => step.doing,
        Some(step) => step.done,
        None => &tool.name,
    }
}

/// "Running bash" / "Ran bash" / "Ran 3 tools", and the distinct tool names in order.
pub fn tool_group_labels(tools: &[ToolEntry]) -> (String, Vec<&str>) {
    let title = match tools.iter().rev().find(|tool| tool.state == "running") {
        Some(tool) if browser_step(&tool.name).is_some() => tool_label(tool).to_string(),
        Some(tool) => format!("Running {}", tool.name),
        None if tools.len() == 1 => browser_step(&tools[0].name)
            .map_or_else(|| format!("Ran {}", tools[0].name), |s| s.done.to_string()),
        None => format!("Ran {} tools", tools.len()),
    };
    let mut names: Vec<&str> = Vec::new();
    for tool in tools {
        let label = browser_step(&tool.name).map_or(tool.name.as_str(), |s| s.done);
        if !names.contains(&label) {
            names.push(label);
        }
    }
    (title, names)
}

/// Collapsed: one line, "Ran 3 tools" with names, or the tool now running.
/// Expanded: each call with its status and first line of output.
/// Horizontal padding inside a folded row's (tools, thinking) clickable
/// header. The row is shifted left by the same amount so its content
/// shares the left edge of assistant text and the inline loader.
const FOLD_INSET: f32 = 8.;

/// Expanded receipt: its arguments block (and answer), read-only.
fn receipt_body_height(tool: &ToolEntry) -> f32 {
    let Some(receipt) = keel_proto::Receipt::from_summary(&tool.summary) else {
        return 0.0;
    };
    let args = receipt.tool.map(|t| t.args).unwrap_or_default();
    let lines =
        crate::approval::arg_lines(&args, 72) + receipt.answer.map_or(0, |a| a.lines().count());
    if lines == 0 {
        0.0
    } else {
        lines as f32 * 22.0 + 28.0
    }
}

/// A settled question: `✓ Allowed · Navigate browser · example.com`, styled
/// like a tool row. Clicking shows what was asked, read-only.
fn render_receipt(
    item: &TranscriptRowItem,
    tool: &ToolEntry,
    expanded: bool,
    rc: &RowContext,
) -> gpui::Div {
    let t = rc.tokens;
    let receipt = keel_proto::Receipt::from_summary(&tool.summary);
    let line = receipt
        .as_ref()
        .map(crate::approval::receipt_line)
        .unwrap_or(crate::approval::ReceiptLine {
            mark: crate::approval::Mark::None,
            verb: "Question settled".to_string(),
            title: None,
            arg: None,
        });
    let args = receipt
        .as_ref()
        .and_then(|r| r.tool.as_ref())
        .map(|t| t.args.clone())
        .unwrap_or_default();
    let answer = receipt
        .as_ref()
        .and_then(|r| r.answer.clone())
        .filter(|a| !a.trim().is_empty());
    let has_body = !args.is_empty() || answer.is_some();
    let on_action = rc.on_action.clone();
    let row_id = item.row_id().to_string();
    let header = div()
        .id(ElementId::Name(format!("receipt-{}", item.row_id()).into()))
        .h(zpx(28.))
        .px(zpx(FOLD_INSET))
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .rounded(crate::style::r_md())
        .when(has_body, |d| d.hover_fade(c(t.hover), None))
        .child(crate::view::receipt_line_el(&line, t))
        .when(has_body, |d| {
            d.role(gpui::Role::Button)
                .focusable()
                .tab_stop(true)
                .aria_label(if expanded {
                    "Collapse receipt details"
                } else {
                    "Expand receipt details"
                })
                .cursor_pointer()
                .on_click(move |_, _, cx| {
                    on_action(
                        RowAction::Toggle {
                            row_id: row_id.clone(),
                        },
                        cx,
                    )
                })
                .child(chevron(expanded, item.row_id(), rc))
        });
    let body = div()
        .ml(zpx(FOLD_INSET))
        .py_1()
        .flex()
        .flex_col()
        .gap_1()
        .when(!args.is_empty(), |d| {
            d.child(crate::view::receipt_args_el(&args, t))
        })
        .children(answer.map(|a| {
            div()
                .t_small()
                .text_color(c(t.text_muted))
                .whitespace_normal()
                .child(a)
        }));
    let height = tool_receipt_height(tool);
    div()
        .w_full()
        .ml(zpx(-FOLD_INSET))
        .flex()
        .flex_col()
        .child(header)
        .children(fold_body(body, item.row_id(), expanded, height, rc))
}

fn tool_receipt_height(tool: &ToolEntry) -> f32 {
    receipt_body_height(tool)
}

/// How long after a toggle a folded row is still animating.
const FOLD_WINDOW: std::time::Duration = std::time::Duration::from_millis(260);

/// The toggle number when `row_id` was opened or closed just now.
fn recent_toggle(row_id: &str, rc: &RowContext) -> Option<u64> {
    rc.toggles
        .get(row_id)
        .filter(|stamp| !rc.reduced && stamp.at.elapsed() < FOLD_WINDOW)
        .map(|stamp| stamp.generation)
}

/// Right when folded, down when open; turns between the two after a toggle.
fn chevron(expanded: bool, row_id: &str, rc: &RowContext) -> gpui::Div {
    use gpui::AnimationExt as _;
    let turned = |icon: crate::icons::IconSvg, open: f32| {
        icon.with_transformation(gpui::Transformation::rotate(gpui::radians(
            -std::f32::consts::FRAC_PI_2 * (1. - open),
        )))
    };
    let icon = Icon::ChevronDown.el(zpx(12.));
    let icon = match recent_toggle(row_id, rc) {
        Some(n) => icon
            .with_animation(
                ElementId::Name(format!("chevron-{row_id}-{n}").into()),
                gpui::Animation::new(crate::motion::BASE).with_easing(crate::motion::ease_out),
                move |icon, delta| turned(icon, if expanded { delta } else { 1. - delta }),
            )
            .into_any_element(),
        None => turned(icon, if expanded { 1. } else { 0. }).into_any_element(),
    };
    div()
        .flex_none()
        .text_color(c(rc.tokens.text_faint))
        .child(icon)
}

/// A folded row's body. Opening grows it from nothing to about `height` px
/// while it fades in (200 ms, decelerating); closing shrinks and fades it out
/// (160 ms, accelerating), after which it is gone. `height` is an estimate:
/// once open, the body takes its real height.
fn fold_body(
    body: gpui::Div,
    row_id: &str,
    expanded: bool,
    height: f32,
    rc: &RowContext,
) -> Option<AnyElement> {
    use gpui::AnimationExt as _;
    let Some(n) = recent_toggle(row_id, rc) else {
        return expanded.then(|| body.into_any_element());
    };
    let (duration, easing): (_, fn(f32) -> f32) = if expanded {
        (crate::motion::SLOW, crate::motion::ease_out)
    } else {
        (crate::motion::BASE, crate::motion::ease_in_out)
    };
    let height = height.max(24.);
    Some(
        div()
            .overflow_hidden()
            .child(body)
            .with_animation(
                ElementId::Name(format!("fold-{row_id}-{n}").into()),
                gpui::Animation::new(duration).with_easing(easing),
                move |el, delta| {
                    if expanded && delta >= 1. {
                        return el;
                    }
                    let shown = if expanded { delta } else { 1. - delta };
                    el.max_h(px(height * shown)).opacity(shown)
                },
            )
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markdown::MessageBlockState;

    #[test]
    fn teammate_outgoing_fill_keeps_both_text_roles_readable_and_custom_theme_intact() {
        for (theme, expected) in [(Tokens::light(), 0xE4E8EDFF), (Tokens::dark(), 0x303843FF)] {
            let fill = teammate_outgoing_fill(theme).unwrap();
            assert_eq!(fill, expected);
            assert_ne!(fill, theme.surface);
            for ink in [theme.text, theme.text_muted] {
                assert!(keel_theme::contrast(ink, fill) >= 4.5);
            }
        }
        let custom = Tokens { surface: 0x20282DFF, ..Tokens::dark() };
        assert_eq!(teammate_outgoing_fill(custom), None);
    }

    fn para(id: &str, content: &str) -> TranscriptBlock {
        TranscriptBlock::Paragraph {
            id: id.to_string(),
            content: content.to_string(),
            spans: Vec::new(),
        }
    }

    /// A transcript that opened a while ago, so live rows may animate.
    fn live_transcript() -> TranscriptState {
        let mut transcript = TranscriptState::new(false);
        transcript.opened_at = std::time::Instant::now() - std::time::Duration::from_secs(5);
        transcript
    }

    fn mention_bot(id: &str, name: &str) -> Bot {
        Bot {
            id: id.to_string(),
            builtin: false,
            name: name.to_string(),
            tagline: String::new(),
            system_prompt: String::new(),
            anti_jobs: Vec::new(),
            chat_id: None,
            appearance: keel_proto::bots::BotAppearance::default(),
            avatar: None,
            created_at: 0,
        }
    }

    #[test]
    fn bot_mentions_become_chips_only_in_prose() {
        let scalpel = mention_bot("scalpel", "Scalpel");
        let bots = [scalpel];
        let text = "`@Scalpel` then @Scalpel";
        let spans = vec![InlineSpan {
            range: 0..10,
            style: crate::markdown::InlineStyle {
                code: true,
                ..Default::default()
            },
            link: None,
            frame_link: None,
        }];
        let mentions = bot_mention_ranges(text, &spans, &bots);
        assert_eq!(mentions.len(), 1);
        assert_eq!(mentions[0].0, 16..24);
        assert_eq!(&text[mentions[0].0.clone()], "@Scalpel");
        assert!(needs_inline_chips_with(text, &spans, &mentions));

        assert!(bot_mention_ranges("`@Scalpel`", &spans[..1], &bots).is_empty());
        assert!(bot_mention_ranges("see https://x.com/@Scalpel", &[], &bots).is_empty());
        let linked = [InlineSpan {
            range: 0..8,
            style: Default::default(),
            link: Some("https://example.com".into()),
            frame_link: None,
        }];
        assert!(bot_mention_ranges("@Scalpel", &linked, &bots).is_empty());
    }

    #[test]
    fn a_bot_message_draws_one_header_across_trace_and_answer_rows() {
        assert!(bot_head_for(None, None, "m1", "assistant"));
        assert!(!bot_head_for(
            Some("m1"),
            Some("assistant"),
            "m1",
            "assistant"
        ));
        assert!(bot_head_for(
            Some("m0"),
            Some("assistant"),
            "m1",
            "assistant"
        ));
        assert!(bot_head_for(Some("m1"), Some("user"), "m1", "assistant"));
    }

    #[test]
    fn sent_reply_includes_body_text_and_limits_excerpt() {
        let text = "> Replying to Scout\n>\n> ## Recent news\n> More details\n\nElaborate.";
        assert_eq!(
            compact_reply_quote(text),
            Some(("Scout", "Recent news More details".into()))
        );
        let short = "> Replying to Scout\n>\n> **Short quote**\n\nThanks.";
        assert_eq!(
            compact_reply_quote(short),
            Some(("Scout", "Short quote".into()))
        );
        let long = format!("> Replying to Scout\n>\n> {}\n\nThanks.", "界".repeat(241));
        assert_eq!(
            compact_reply_quote(&long),
            Some(("Scout", format!("{}…", "界".repeat(240))))
        );
        assert_eq!(compact_reply_quote("> An ordinary quote"), None);
    }

    #[test]
    fn shared_chat_bot_hides_trace_and_interim_rows_while_keeping_main_agent_traces() {
        let summary = TranscriptBlock::TurnSummary {
            id: "m1#worked".into(),
            label: "1 step completed · View trace".into(),
            failed: false,
            expanded: false,
            live: false,
        };
        let reasoning = TranscriptBlock::Reasoning {
            id: "m1#reasoning".into(),
            content: "The user is greeting or pinging @Scalpel.".into(),
            expanded: false,
        };
        let interim_reasoning = TranscriptBlock::Interim(Box::new(reasoning.clone()));
        let reply = TranscriptBlock::UserMessage {
            id: "m1#bot-bubble-0".into(),
            text: String::new(),
            blocks: vec![para("m1#0", "Yo. What do you want cut?")],
        };

        // Shared chat (`has_bot_theme = false`) with a tagged bot message (`is_bot_msg = true`):
        assert!(is_hidden_bot_trace_parts(
            "assistant",
            &summary,
            false,
            true
        ));
        assert!(is_hidden_bot_trace_parts(
            "assistant",
            &reasoning,
            false,
            true
        ));
        assert!(is_hidden_bot_trace_parts(
            "assistant",
            &interim_reasoning,
            false,
            true
        ));
        assert!(!is_hidden_bot_trace_parts("assistant", &reply, false, true));
        assert!(!is_hidden_bot_trace_parts("user", &summary, false, true));

        // Main agent turn in the same shared chat (`is_bot_msg = false`) keeps its traces visible:
        assert!(!is_hidden_bot_trace_parts(
            "assistant",
            &summary,
            false,
            false
        ));
        assert!(!is_hidden_bot_trace_parts(
            "assistant",
            &reasoning,
            false,
            false
        ));
    }

    #[test]
    fn generated_warning_consumes_only_one_exact_typed_marker() {
        let marker_bytes = "⚠ ".len();
        assert_eq!(generated_warning_body("error", "⚠ Failed"), ("Failed", marker_bytes));
        assert_eq!(generated_warning_body("error", "⚠ ⚠ Original\nreason"), ("⚠ Original\nreason", marker_bytes));
        assert_eq!(generated_warning_body("error", "⚠without delimiter"), ("⚠without delimiter", 0));
        assert_eq!(generated_warning_body("error", "Plain reason"), ("Plain reason", 0));
        assert_eq!(generated_warning_body("user", "⚠ User text"), ("⚠ User text", 0));
        assert_eq!(generated_warning_body("assistant", "⚠ Assistant text"), ("⚠ Assistant text", 0));
    }

    #[test]
    fn resume_failure_row_identifies_error_with_actions() {
        let item = TranscriptRowItem::new(
            "err1",
            "error",
            para("err1#0", "⚠ Couldn't resume this session"),
        );
        assert_eq!(item.role, "error");
        let is_resume_error = item.role == "error"
            && match &item.block {
                TranscriptBlock::Paragraph { content, .. } => {
                    content.contains("Couldn't resume this session")
                }
                _ => false,
            };
        assert!(
            is_resume_error,
            "resume error must be detected for custom card rendering"
        );
    }

    #[test]
    fn cached_tool_motion_follows_live_updates_and_completion() {
        let mut state = TranscriptState::new(false);
        for (status, ended_ms, active) in [
            ("done", Some(0), false),
            ("running", None, true),
            ("done", Some(10_000), true),
        ] {
            let tool = ToolEntry {
                tool_id: "read".into(),
                state: status.into(),
                ended_ms,
                ..Default::default()
            };
            let block = TranscriptBlock::ToolGroup {
                id: "a#tools".into(),
                tools: vec![tool],
                expanded: true,
                overrides: vec![("a#tools~read".into(), true)],
            };
            state.upsert_message("a", "assistant", vec![block]);
            assert_eq!(state.row_motion.traces_active(&state.items, 10_000), active);
        }
        assert!(!state.row_motion.traces_active(&state.items, 20_000));
        assert!(state.row_motion.traces_active(&state.items, 10_001));
    }

    #[test]
    fn motion_skips_settled_history_and_resets_on_changes() {
        let mut state = TranscriptState::new(false);
        let now = std::time::Instant::now();
        let row = TranscriptRowItem::new("a", "assistant", para("a#0", "old"));
        state.set_rows(vec![row.clone(); 4096]);
        let old = state.row_motion.clone();
        assert!(!old.active(&state.items, now, 1000));
        assert_eq!((old.traces.get(), old.transitions.get()), (0, 0));

        let mut entering = row.clone();
        entering.enter = Some(now + std::time::Duration::from_millis(40));
        state.append_row(entering);
        assert!(state.row_motion.active(&state.items, now, 1000));
        assert!(!state.row_motion.active(
            &state.items,
            now + std::time::Duration::from_secs(2),
            3000
        ));
        assert_eq!(old.transitions.get(), 0);

        let mut live = row;
        live.block = TranscriptBlock::TurnSummary {
            id: "a#worked".into(),
            label: "Working".into(),
            failed: false,
            expanded: false,
            live: true,
        };
        state.set_rows(vec![live]);
        assert!(state.row_motion.traces_active(&state.items, 3100));
        assert!(state.row_motion.traces_active(&state.items, 4100));
        state.clear();
        assert!(!state.row_motion.traces_active(&state.items, 4200));
    }

    #[test]
    fn history_and_a_fresh_open_render_rows_without_motion() {
        let mut idle = live_transcript();
        idle.upsert_message("a", "assistant", vec![para("a#0", "old")]);
        assert!(
            idle.items[0].enter.is_none(),
            "an idle chat's rows don't animate"
        );
        let mut opening = TranscriptState::new(false);
        opening.animate_new = true;
        opening.upsert_message("a", "assistant", vec![para("a#0", "loaded")]);
        assert!(
            opening.items[0].enter.is_none(),
            "rows right after open are the load, not live"
        );
        let mut reduced = TranscriptState::new(true);
        reduced.opened_at = std::time::Instant::now() - std::time::Duration::from_secs(5);
        reduced.animate_new = true;
        reduced.upsert_message("a", "assistant", vec![para("a#0", "x")]);
        assert!(reduced.items[0].enter.is_none(), "reduced motion");
    }

    #[test]
    fn live_rows_enter_once_and_keep_their_identity() {
        let mut transcript = live_transcript();
        transcript.animate_new = true;
        transcript.upsert_message("a", "assistant", vec![para("a#0", "one")]);
        let first = transcript.items[0].enter.expect("a live row enters");
        // Content updates keep the stamp: the entrance never replays.
        transcript.upsert_message("a", "assistant", vec![para("a#0", "one two")]);
        assert_eq!(transcript.items[0].enter, Some(first));
        // A burst staggers 30 ms apart, three steps at most.
        transcript.upsert_message(
            "a",
            "assistant",
            vec![
                para("a#0", "one two"),
                para("a#1", "b"),
                para("a#2", "c"),
                para("a#3", "d"),
                para("a#4", "e"),
            ],
        );
        let stamps: Vec<_> = transcript.items.iter().map(|r| r.enter.unwrap()).collect();
        assert_eq!(stamps[0], first);
        let gap = |i: usize| stamps[i].saturating_duration_since(stamps[1]);
        assert_eq!(gap(2), crate::motion::ROW_STAGGER);
        assert_eq!(gap(4), gap(3), "stagger is capped");
        // The live→saved swap redelivers the same ids: nothing new enters.
        transcript.animate_new = false;
        let before: Vec<_> = transcript.items.iter().map(|r| r.enter).collect();
        transcript.upsert_message(
            "a",
            "assistant",
            vec![
                para("a#0", "one two"),
                para("a#1", "b"),
                para("a#2", "c"),
                para("a#3", "d"),
                para("a#4", "e"),
            ],
        );
        assert_eq!(
            transcript.items.iter().map(|r| r.enter).collect::<Vec<_>>(),
            before
        );
    }

    #[test]
    fn removed_live_rows_fade_out_then_are_reaped() {
        let mut transcript = live_transcript();
        transcript.animate_new = true;
        transcript.upsert_message(
            "a",
            "assistant",
            vec![para("a#0", "keep"), para("a#1", "go")],
        );
        transcript.upsert_message("a", "assistant", vec![para("a#0", "keep")]);
        assert_eq!(
            transcript.items.len(),
            2,
            "the dropped row stays as a ghost"
        );
        assert!(transcript.items[1].leaving.is_some());
        assert_eq!(message_text(&transcript.items, 1).as_deref(), Some("keep"));
        let now = std::time::Instant::now();
        assert!(transcript.reap(now), "still moving");
        assert_eq!(transcript.items.len(), 2);
        transcript.reap(now + crate::motion::ROW_EXIT + std::time::Duration::from_millis(400));
        assert_eq!(transcript.items.len(), 1);
        assert_eq!(transcript.items[0].row_id(), "a#0");
        // A row that returns before it's reaped is drawn anew, beside the ghost.
        transcript.upsert_message(
            "a",
            "assistant",
            vec![para("a#0", "keep"), para("a#1", "go")],
        );
        transcript.upsert_message("a", "assistant", vec![para("a#0", "keep")]);
        transcript.upsert_message(
            "a",
            "assistant",
            vec![para("a#0", "keep"), para("a#1", "back")],
        );
        let live: Vec<_> = transcript
            .items
            .iter()
            .filter(|r| r.leaving.is_none())
            .map(|r| r.row_id().to_string())
            .collect();
        assert_eq!(live, vec!["a#0", "a#1"]);
    }

    #[test]
    fn sidebar_reading_position_tracks_identity_after_reload() {
        let mut transcript = TranscriptState::new(true);
        transcript.upsert_message("a", "user", vec![para("a1", "first")]);
        transcript.upsert_message("b", "assistant", vec![para("b1", "second")]);
        transcript.scroll_to_row(1);
        let anchor = transcript.hold_inline_disclosure().unwrap();
        transcript.clear();
        transcript.upsert_message("b", "assistant", vec![para("b1", "second")]);
        assert!(transcript.restore_reading_position(anchor));
        assert_eq!(transcript.list_state.logical_scroll_top().item_ix, 0);
        assert!(!transcript.stick_to_bottom);
        let anchor = transcript.hold_inline_disclosure().unwrap();
        transcript.clear();
        assert!(!transcript.restore_reading_position(anchor));
        assert!(transcript.stick_to_bottom);
    }

    #[test]
    fn user_points_are_the_first_row_of_each_user_message() {
        let mut transcript = TranscriptState::new(true);
        transcript.upsert_message(
            "a",
            "user",
            vec![para("a1", "fix the login"), para("a2", "please")],
        );
        transcript.upsert_message("b", "assistant", vec![para("b1", "done")]);
        transcript.upsert_message("c", "user", vec![para("c1", "  now\nadd a test  ")]);
        assert_eq!(
            transcript.user_points(),
            vec![
                (0, "fix the login".to_string()),
                (3, "now add a test".to_string())
            ]
        );
        transcript.scroll_to_row(3);
        assert!(!transcript.stick_to_bottom);
        assert_eq!(transcript.list_state.logical_scroll_top().item_ix, 3);
        transcript.scroll_to_row(99);
        assert_eq!(transcript.list_state.logical_scroll_top().item_ix, 3);
    }

    #[test]
    fn image_refs_parse_with_and_without_local_paths() {
        let view = serde_json::json!({"attachments": [
            {"id": "x", "name": "shot.png", "mime": "image/png", "path": "/data/attachments/x"},
            {"id": "y", "name": "remote.png", "mime": "image/png", "path": null}
        ]});
        let refs = ImageRef::parse_list(&view);
        assert_eq!(
            refs[0],
            ImageRef {
                name: "shot.png".into(),
                path: Some("/data/attachments/x".into())
            }
        );
        assert_eq!(refs[1].path, None);
        assert!(ImageRef::parse_list(&serde_json::json!({})).is_empty());
    }

    #[test]
    fn tool_group_labels_and_parse() {
        let view = serde_json::json!({"tools": [
            {"tool_id": "1", "name": "bash", "state": "done", "summary": "ok"},
            {"tool_id": "2", "name": "read", "state": "error", "summary": "no such file"},
            {"tool_id": "3", "name": "bash", "state": "running", "summary": ""}
        ]});
        let tools = ToolEntry::parse_list(&view);
        assert_eq!(tools.len(), 3);
        assert_eq!(tools[1].state, "error");
        assert_eq!(
            tool_group_labels(&tools),
            ("Running bash".to_string(), vec!["bash", "read"])
        );
        assert_eq!(tool_group_labels(&tools[..1]).0, "Ran bash");
        assert_eq!(tool_group_labels(&tools[..2]).0, "Ran 2 tools");
        assert!(ToolEntry::parse_list(&serde_json::json!({"text": "x"})).is_empty());
    }

    #[test]
    fn browser_tools_read_as_steps_not_mcp_names() {
        let tool = |name: &str, state: &str| ToolEntry {
            tool_id: name.into(),
            name: name.into(),
            state: state.into(),
            summary: String::new(),
            ..Default::default()
        };
        let shot = browser_step("mcp__keel_browser__browser_screenshot").unwrap();
        assert_eq!(
            (shot.doing, shot.done, shot.icon),
            ("Taking screenshot", "Took screenshot", Icon::Camera)
        );
        assert_eq!(
            browser_step("mcp__keel-browser__navigate").unwrap().done,
            "Opened page"
        );
        assert_eq!(
            browser_step("browser_open_pane").unwrap().doing,
            "Opening browser"
        );
        assert_eq!(browser_step("mcp__github__create_issue"), None);
        assert_eq!(browser_step("Bash"), None);

        let run = [
            tool("mcp__keel_browser__browser_navigate", "done"),
            tool("mcp__keel_browser__browser_click", "done"),
            tool("mcp__keel_browser__browser_click", "done"),
            tool("mcp__keel_browser__browser_screenshot", "running"),
        ];
        assert_eq!(tool_group_labels(&run).0, "Taking screenshot");

        let mixed = [
            tool("Bash", "done"),
            tool("mcp__keel_browser__browser_screenshot", "done"),
        ];
        assert_eq!(
            tool_group_labels(&mixed),
            ("Ran 2 tools".to_string(), vec!["Bash", "Took screenshot"])
        );
        assert_eq!(tool_group_labels(&mixed[1..]).0, "Took screenshot");
    }

    #[test]
    fn near_bottom_wheel_down_does_not_switch_the_list_to_tail() {
        let mut transcript = TranscriptState::new(false);
        transcript.handle_scroll(px(200.0), zpx(10.0));
        transcript.set_stick(transcript.stick_to_bottom);
        assert!(!transcript.list_state.is_following_tail());
        // Scrolling down to 30 px above the bottom: the user's position stands.
        transcript.handle_scroll(px(30.0), zpx(-12.0));
        transcript.set_stick(transcript.stick_to_bottom);
        assert!(!transcript.stick_to_bottom);
        assert!(
            !transcript.list_state.is_following_tail(),
            "Tail would snap to the end"
        );
    }

    #[test]
    fn wheel_up_with_nothing_to_scroll_stays_sticky() {
        let mut transcript = TranscriptState::new(false);
        transcript.upsert_message("m", "assistant", vec![para("m#0", "short")]);
        transcript.on_wheel(zpx(40.));
        assert!(transcript.stick_to_bottom);
    }

    #[test]
    fn rows_keep_their_age_when_a_token_updates_them() {
        let mut transcript = TranscriptState::new(false);
        transcript.upsert_message("m", "assistant", vec![para("m#0", "a")]);
        let born = transcript.items[0].born;
        std::thread::sleep(std::time::Duration::from_millis(5));
        transcript.upsert_message("m", "assistant", vec![para("m#0", "ab")]);
        assert_eq!(transcript.items[0].born, born);
        transcript.upsert_message("m", "assistant", vec![para("m#0", "ab"), para("m#1", "c")]);
        assert!(transcript.items[1].born > born);
    }

    #[test]
    fn three_token_deltas_remeasures_one_row() {
        let mut transcript = TranscriptState::new(false);
        let mut msg = MessageBlockState::new("msg_turn".into());
        msg.append_delta("Intro paragraph.\n\nStart");
        transcript.upsert_message("msg_turn", "assistant", msg.all_blocks());
        assert_eq!(transcript.items.len(), 2);
        let initial = transcript.measure_count;

        for delta in [" word1", " word2", " word3"] {
            msg.append_delta(delta);
            transcript.upsert_message("msg_turn", "assistant", msg.all_blocks());
            assert_eq!(transcript.last_measured_row.as_deref(), Some("msg_turn#1"));
        }

        // Exactly one row (the tail) remeasured per delta; the first row untouched.
        assert_eq!(transcript.items.len(), 2);
        assert_eq!(transcript.measure_count, initial + 3);
        assert_eq!(
            transcript.items[1].block,
            para("msg_turn#1", "Start word1 word2 word3")
        );
    }

    /// A reopened chat publishes rows as they are ready: the tool-only turn
    /// first, the user message (after its parse) second. Chat order wins.
    #[test]
    fn late_message_slots_in_before_later_ones() {
        let mut transcript = TranscriptState::new(false);
        let later = |ids: &[&str]| ids.iter().map(|id| id.to_string()).collect::<Vec<_>>();
        transcript.upsert_message_before(
            "a1",
            "assistant",
            vec![para("a1#0", "tools")],
            &later(&["u2", "a2"]),
        );
        transcript.upsert_message_before("a2", "assistant", vec![para("a2#0", "more")], &[]);
        transcript.upsert_message_before(
            "u1",
            "user",
            vec![para("u1#0", "summon"), para("u1#1", "it")],
            &later(&["a1", "u2", "a2"]),
        );
        transcript.upsert_message_before(
            "u2",
            "user",
            vec![para("u2#0", "issue?")],
            &later(&["a2"]),
        );
        let order: Vec<_> = transcript
            .items
            .iter()
            .map(|r| r.row_id().to_string())
            .collect();
        assert_eq!(order, ["u1#0", "u1#1", "a1#0", "u2#0", "a2#0"]);
    }

    #[test]
    fn live_and_persisted_rows_for_same_message_merge() {
        let mut transcript = TranscriptState::new(false);
        transcript.upsert_message("u1", "user", vec![para("u1#0", "hi")]);
        // Live streaming rows for the assistant message.
        transcript.upsert_message("m1", "assistant", vec![para("m1#0", "Hel")]);
        // Persisted message (MirrorDiff) with the same id and full text.
        transcript.upsert_message(
            "m1",
            "assistant",
            vec![para("m1#0", "Hello"), para("m1#1", "World")],
        );
        // Re-delivery of the persisted user message is a no-op.
        let before = transcript.measure_count;
        transcript.upsert_message("u1", "user", vec![para("u1#0", "hi")]);
        assert_eq!(transcript.measure_count, before);

        let ids: Vec<_> = transcript
            .items
            .iter()
            .map(|r| r.row_id().to_string())
            .collect();
        assert_eq!(ids, vec!["u1#0", "m1#0", "m1#1"]);
        assert_eq!(transcript.list_state.item_count(), 3);

        // Shrinking removes surplus rows.
        transcript.upsert_message("m1", "assistant", vec![para("m1#0", "Hello")]);
        assert_eq!(transcript.items.len(), 2);
        assert_eq!(transcript.list_state.item_count(), 2);
    }

    #[test]
    fn code_block_height_memoized_and_independent_of_highlight() {
        let mut transcript = TranscriptState::new(false);
        let block = TranscriptBlock::Code {
            id: "m_code#0".to_string(),
            language: Some("rust".to_string()),
            content: "fn test() {\n    1 + 1;\n}".to_string(),
            line_count: 3,
            spans: Vec::new(),
            closed: true,
            run: None,
        };
        let width = zpx(600.0);
        let h1 = transcript.compute_block_height(&block, width);
        // Header 28 + 2×10 padding + 3×18 lines + border 2, plus 8 margin.
        assert_eq!(h1, zpx(112.0));
        let h2 = transcript
            .height_memo
            .get("m_code#0", block.content_len(), width);
        assert_eq!(h2, Some(h1));
    }

    #[test]
    fn bubble_inner_col_drops_the_bubble_pad() {
        assert!((bubble_inner_col(200., 1.) - 172.).abs() < 0.01);
        assert!((bubble_inner_col(200., 2.) - 86.).abs() < 0.01);
    }

    #[test]
    fn mermaid_in_a_bubble_shrinks_to_the_card_instead_of_clipping() {
        let source = concat!(
            "flowchart LR\n",
            "A[Approved action] --> B[Complete]\n",
            "B --> C[Human checks the result]\n",
            "C --> D[Human approval]\n",
        );
        let Some(size) = crate::mermaid::size(source) else {
            return; // merman unavailable in this environment
        };
        let col = 220.;
        let avail = col - crate::mermaid::PAD * 2.;
        let floor = crate::mermaid::inline_scale(size, col);
        assert!(
            size.0 * floor > avail + 1.,
            "precondition: MIN_TEXT_SCALE would overflow the card"
        );
        let (_, fitted, s) = mermaid_inline_layout(source, col, true);
        assert!(
            fitted.0 * s <= avail + 0.5,
            "tight fit must stay inside the card (got {} in {avail})",
            fitted.0 * s
        );
    }

    #[test]
    fn tall_mermaid_preview_has_no_footer_height() {
        let mut source = String::from("sequenceDiagram\nparticipant A\nparticipant B\n");
        for step in 0..40 {
            source.push_str(&format!("A->>B: Step {step}\n"));
        }
        let width = px(600.);
        let col = f32::from(width) - 2.;
        let layout = crate::mermaid::maybe_swap_direction(&source, col);
        let size = crate::mermaid::size(&layout).unwrap();
        let max_h = crate::mermaid::MAX_INLINE_H;
        assert!(size.1 * crate::mermaid::inline_scale(size, col) > max_h);
        assert_eq!(
            diagram_height(&Some("mermaid".into()), &source, true, width),
            Some(px(36. + max_h + crate::mermaid::PAD * 2.))
        );
    }

    #[test]
    fn tool_group_height_accounts_for_errors_and_overrides() {
        let mut normal_tool = crate::markdown::ToolEntry::default();
        normal_tool.tool_id = "t1".into();
        normal_tool.state = "done".into();
        normal_tool.output_tail = "some normal output".into();

        let h_collapsed = tool_group_height("group", &[normal_tool.clone()], &[]);
        assert_eq!(h_collapsed, crate::trace_view::LINE_H * 1.0 + 4.0);

        let mut error_tool = crate::markdown::ToolEntry::default();
        error_tool.tool_id = "t2".into();
        error_tool.state = "error".into();
        error_tool.output_tail = "Error: module not found\n  at line 10\n  at line 20".into();

        let h_error = tool_group_height("group", &[error_tool.clone()], &[]);
        // Base line height + body height
        assert!(h_error > h_collapsed + 50.0);

        // When user overrides to collapsed (=0), it returns base height
        let h_overridden_closed = tool_group_height(
            "group",
            &[error_tool.clone()],
            &[("group~t2".into(), false)],
        );
        assert_eq!(h_overridden_closed, crate::trace_view::LINE_H * 1.0 + 4.0);
    }

    #[test]
    fn scroll_interrupt_and_re_engage_only_at_the_bottom() {
        let mut transcript = TranscriptState::new(false);
        assert!(transcript.stick_to_bottom);

        transcript.handle_scroll(zpx(150.0), zpx(20.0));
        assert!(!transcript.stick_to_bottom);

        transcript.handle_scroll(zpx(100.0), zpx(-10.0));
        assert!(!transcript.stick_to_bottom);

        transcript.handle_scroll(zpx(65.0), zpx(-10.0));
        assert!(!transcript.stick_to_bottom);

        // A zero-delta event near the bottom (trackpad gesture end) is not a re-engage.
        transcript.handle_scroll(zpx(10.0), zpx(0.0));
        assert!(!transcript.stick_to_bottom);

        // Near the bottom is not the bottom: no follow, so no snap down.
        transcript.handle_scroll(px(35.0), zpx(-10.0));
        assert!(!transcript.stick_to_bottom);
        transcript.handle_scroll(px(3.0), zpx(-10.0));
        assert!(!transcript.stick_to_bottom);

        transcript.handle_scroll(px(2.0), zpx(-10.0));
        assert!(transcript.stick_to_bottom);
        transcript.handle_scroll(px(20.0), zpx(10.0));
        transcript.handle_scroll(px(0.0), zpx(-10.0));
        assert!(transcript.stick_to_bottom);

        transcript.stick_to_bottom = false;
        transcript.on_own_send();
        assert!(transcript.stick_to_bottom);
    }

    #[test]
    fn narration_folding_behind_the_step_line_leaves_at_once() {
        let mut transcript = live_transcript();
        transcript.animate_new = true;
        transcript.upsert_message(
            "a",
            "assistant",
            vec![para("a#0", "I'll look up the news.")],
        );
        let summary = TranscriptBlock::TurnSummary {
            id: "a#worked".into(),
            label: "Searching".into(),
            failed: false,
            expanded: false,
            live: true,
        };
        transcript.upsert_message("a", "assistant", vec![summary]);
        assert_eq!(transcript.items.len(), 1, "no ghost of the narration");
        assert!(transcript.items.iter().all(|r| r.leaving.is_none()));
    }

    #[test]
    fn narration_already_exiting_is_removed_when_the_trace_appears() {
        let mut transcript = live_transcript();
        transcript.animate_new = true;
        transcript.upsert_message(
            "a",
            "assistant",
            vec![para("a#0", "I'll look up the news.")],
        );
        transcript.upsert_message("a", "assistant", vec![]);
        assert!(transcript.items[0].leaving.is_some());
        transcript.upsert_message(
            "a",
            "assistant",
            vec![TranscriptBlock::TurnSummary {
                id: "a#worked".into(),
                label: "Searching".into(),
                failed: false,
                expanded: false,
                live: true,
            }],
        );
        assert_eq!(
            transcript.items.len(),
            1,
            "even an existing exit ghost must not paint"
        );
        assert_eq!(transcript.items[0].row_id(), "a#worked");
    }

    #[test]
    fn narration_in_the_fold_is_as_tall_as_its_prose() {
        let mut transcript = TranscriptState::new(false);
        let text = "Found the design docs and wiki pages.\nReading those next.";
        let plain = transcript.compute_block_height(&para("a#0", text), px(600.));
        let note = TranscriptBlock::Interim(Box::new(para("a#0", text)));
        assert_eq!(note.id(), "a#0");
        assert_eq!(transcript.compute_block_height(&note, px(600.)), plain);
        assert_eq!(
            plain,
            px(2. * f32::from(TranscriptState::prose_line_height()) + PROSE_HEIGHT_FUDGE)
        );
        // Copy gives the answer, not the trace's narration.
        assert_eq!(block_markdown(&note), None);
    }

    #[test]
    fn dm_groups_consecutive_bubbles_and_keeps_reply_actions() {
        let bubble = |message: &str, id: &str, role: &str| {
            TranscriptRowItem::new(message, role, TranscriptBlock::UserMessage {
                id: id.to_owned(),
                text: String::new(),
                blocks: vec![para("one", "First"), para("two", "Second")],
            })
        };
        for role in ["user", "assistant"] {
            let a = bubble("m1", "a", role);
            let b = bubble("m1", "b", role);
            let next_reply = bubble("m2", "a", role);
            assert_eq!(chat_row_gap(None, &a, ChatRowMode::Direct), 0.);
            assert_eq!(chat_row_gap(Some(&a), &b, ChatRowMode::Direct), 4.);
            assert_eq!(
                chat_row_gap(Some(&a), &next_reply, ChatRowMode::Direct),
                if role == "user" { 4. } else { 12. },
            );
            assert_eq!(chat_row_gap(Some(&a), &b, ChatRowMode::TeamInbox), 2.);
            assert_eq!(chat_row_gap(Some(&a), &b, ChatRowMode::Main), row_gap(Some(&a), &b));
            assert!(block_has_markdown(&a.block));
            assert_eq!(block_markdown(&a.block).as_deref(), Some("First\n\nSecond"));
        }
        let a = bubble("m1", "a", "user");
        let b = bubble("m2", "b", "assistant");
        assert_eq!(chat_row_gap(Some(&a), &b, ChatRowMode::Direct), 16.);
        assert_eq!(chat_row_gap(Some(&b), &a, ChatRowMode::Direct), 16.);
        assert_eq!(chat_row_gap(Some(&a), &b, ChatRowMode::TeamInbox), 12.);
        assert_eq!(chat_row_gap(Some(&b), &a, ChatRowMode::TeamInbox), 12.);
    }

    #[test]
    fn dm_spaces_a_reply_by_evidence_and_visible_turn_boundaries() {
        let row = |msg: &str, block| TranscriptRowItem::new(msg, "assistant", block);
        let prose = row("m", TranscriptBlock::UserMessage {
            id: "prose".into(),
            text: String::new(),
            blocks: vec![para("p", "The scene and its source are ready.")],
        });
        let scene = row("m", TranscriptBlock::Rich {
            id: "scene".into(),
            spec: std::sync::Arc::new(serde_json::json!({"component":"model"})),
        });
        let shots = |id: &str, msg: &str| row(msg, TranscriptBlock::Shots {
            id: id.to_owned(),
            paths: vec!["sample.png".into()],
        });
        let gallery = shots("gallery", "m");
        let work = shots("m#tools-dm-previews", "m");
        let historical_work = shots("other#tools-dm-previews", "other");
        assert_eq!(chat_row_gap(Some(&prose), &scene, ChatRowMode::Direct), 8.);
        assert_eq!(chat_row_gap(Some(&scene), &prose, ChatRowMode::Direct), 8.);
        assert_eq!(chat_row_gap(Some(&scene), &gallery, ChatRowMode::Direct), 12.);
        assert_eq!(chat_row_gap(Some(&gallery), &work, ChatRowMode::Direct), 8.);
        assert_eq!(chat_row_gap(Some(&scene), &historical_work, ChatRowMode::Direct), 12.);
        assert_eq!(chat_row_gap(Some(&scene), &gallery, ChatRowMode::TeamInbox), 6.);
        assert_eq!(chat_row_gap(Some(&scene), &gallery, ChatRowMode::Main), row_gap(Some(&scene), &gallery));
    }

    #[test]
    fn dm_gallery_keeps_three_clear_previews_and_opens_first_hidden_image() {
        for width in [130., 208., 279., 280., 380., 728.] {
            let eight = dm_shot_strip(width, 8);
            assert_eq!(eight.previews, 3);
            assert_eq!(eight.remaining, 5);
            assert_eq!(eight.overflow_index(), Some(3));
            let four = dm_shot_strip(width, 4);
            assert_eq!(four.previews, 3);
            assert_eq!(four.remaining, 1);
            assert_eq!(four.overflow_index(), Some(3));
            for count in 0..=3 {
                let short = dm_shot_strip(width, count);
                assert_eq!(short.previews, count);
                assert_eq!(short.remaining, 0);
                assert_eq!(short.overflow_index(), None);
            }
        }
    }

    #[test]
    fn dm_gallery_wraps_instead_of_dropping_previews_or_clipping_tiles() {
        assert_eq!(dm_shot_strip(380., 8).columns, 4);
        assert_eq!(dm_shot_strip(380., 8).side, 89.);
        assert_eq!(dm_shot_strip(280., 8).columns, 4);
        assert_eq!(dm_shot_strip(279., 8).columns, 3);
        assert_eq!(dm_shot_strip(208., 8).columns, 3);
        assert_eq!(dm_shot_strip(207., 8).columns, 2);
        assert_eq!(dm_shot_strip(135., 8).columns, 1);
        for width in 1..=760 {
            for count in 1..=16 {
                let layout = dm_shot_strip(width as f32, count);
                assert_eq!(layout.previews + layout.remaining, count);
                let tiles = layout.previews + usize::from(layout.overflow_index().is_some());
                assert!(layout.columns <= tiles && tiles <= 4);
                let rendered = layout.columns as f32 * layout.side
                    + (layout.columns - 1) as f32 * SHOT_GAP;
                assert!(rendered <= width as f32);
                assert!(layout.side <= SHOT_SQ && layout.side > 0.);
                if width >= DM_SHOT_MIN as usize {
                    assert!(layout.side >= DM_SHOT_MIN);
                }
            }
        }
    }

    #[test]
    fn rows_are_spaced_by_what_they_follow() {
        let row =
            |m: &str, role: &str, block: TranscriptBlock| TranscriptRowItem::new(m, role, block);
        let h = |level: u8| TranscriptBlock::Heading {
            id: "h".into(),
            level,
            content: "Where things stand".into(),
            spans: Vec::new(),
        };
        let tools = || TranscriptBlock::ToolGroup {
            id: "t".into(),
            tools: Vec::new(),
            expanded: false,
            overrides: Vec::new(),
        };
        let p1 = row("a", "assistant", para("a#0", "one"));
        let p2 = row("a", "assistant", para("a#1", "two"));
        let h2 = row("a", "assistant", h(2));
        let tg = row("a", "assistant", tools());
        let tg2 = row("a", "assistant", tools());
        // Chat-native spacing: paragraphs 13 px apart; headings keep more room above than below.
        assert_eq!(row_gap(Some(&p1), &p2), 13.);
        assert_eq!(row_gap(Some(&p1), &h2), 22.);
        assert_eq!(row_gap(Some(&h2), &p2), 8.);
        assert!(row_gap(Some(&p1), &h2) > row_gap(Some(&h2), &p2) * 2.);
        let frames = row(
            "a",
            "assistant",
            TranscriptBlock::DesignFrames {
                id: "a#ui-design-frames".into(),
                tags: Vec::new(),
            },
        );
        assert_eq!(row_gap(Some(&p2), &frames), 4.);
        // Lists take the same air as paragraphs against the surrounding prose.
        let list = row(
            "a",
            "assistant",
            TranscriptBlock::List {
                id: "l".into(),
                items: vec![crate::markdown::ListItem {
                    marker: "•".into(),
                    depth: 0,
                    text: "item".into(),
                    spans: Vec::new(),
                    task: None,
                }],
            },
        );
        assert_eq!(row_gap(Some(&p1), &list), 13.);
        assert_eq!(row_gap(Some(&list), &p2), 13.);
        // Code and tables sit further from prose than one paragraph from the next.
        let code = row(
            "a",
            "assistant",
            TranscriptBlock::Code {
                id: "c".into(),
                language: None,
                content: "x".into(),
                line_count: 1,
                spans: Vec::new(),
                closed: true,
                run: None,
            },
        );
        assert_eq!(row_gap(Some(&p1), &code), 16.);
        assert_eq!(row_gap(Some(&code), &p2), 16.);
        // Text never butts against trace lines; trace lines stay tight together.
        assert!(row_gap(Some(&p1), &tg) >= 14.);
        assert!(row_gap(Some(&tg), &p2) >= 14.);
        assert_eq!(row_gap(Some(&tg), &tg2), 2.);
        // Narration inside an open fold sits among the trace lines, closer
        // than paragraphs; the answer after the trace still gets its room.
        let note = row(
            "a",
            "assistant",
            TranscriptBlock::Interim(Box::new(para("a#2", "next"))),
        );
        assert_eq!(row_gap(Some(&tg), &note), 6.);
        assert_eq!(row_gap(Some(&note), &tg2), 6.);
        assert!(row_gap(Some(&note), &p2) >= 14.);
        // A new message's text after another's reads as a new block.
        let next = row("b", "assistant", para("b#0", "three"));
        assert!(row_gap(Some(&p2), &next) > row_gap(Some(&p1), &p2));
        assert_eq!(row_gap(Some(&p2), &next), 18.);
        assert_eq!(list_marker("•", 1), "◦");
        assert_eq!(list_marker("3.", 1), "3.");
    }

    #[test]
    fn clear_drops_rows_and_resets_stickiness() {
        let mut transcript = TranscriptState::new(false);
        transcript.upsert_message("m", "assistant", vec![para("m#0", "x")]);
        transcript.stick_to_bottom = false;
        transcript.clear();
        assert!(transcript.items.is_empty());
        assert_eq!(transcript.list_state.item_count(), 0);
        assert!(transcript.stick_to_bottom);
    }

    #[test]
    fn message_text_joins_a_message_on_its_last_row() {
        let rows = vec![
            TranscriptRowItem::new("u", "user", para("u#0", "hi")),
            TranscriptRowItem::new(
                "a",
                "assistant",
                TranscriptBlock::Heading {
                    id: "a#0".into(),
                    level: 2,
                    content: "Plan".into(),
                    spans: Vec::new(),
                },
            ),
            TranscriptRowItem::new(
                "a",
                "assistant",
                TranscriptBlock::ToolGroup {
                    id: "a#1".into(),
                    tools: Vec::new(),
                    expanded: false,
                    overrides: Vec::new(),
                },
            ),
            TranscriptRowItem::new("a", "assistant", para("a#2", "done")),
        ];
        assert_eq!(message_text(&rows, 0).as_deref(), Some("hi"));
        assert_eq!(message_text(&rows, 1), None);
        assert_eq!(message_text(&rows, 3).as_deref(), Some("## Plan\n\ndone"));
    }

    #[test]
    fn url_host_extracts_clean_domain() {
        assert_eq!(url_host("https://apnews.com/article/123"), "apnews.com");
        assert_eq!(url_host("https://www.bbc.co.uk/news"), "bbc.co.uk");
        assert_eq!(url_host("http://localhost:3000/app"), "localhost:3000");
        assert_eq!(
            url_host("https://github.com/rust-lang/rust?tab=readme"),
            "github.com"
        );
    }

    #[test]
    fn url_chip_label_preserves_anchor_or_formats_url() {
        assert_eq!(url_chip_label("AP", "https://apnews.com"), "AP");
        assert_eq!(url_chip_label("BBC News", "https://bbc.com"), "BBC News");
        assert_eq!(
            url_chip_label(
                "https://example.com/very/long/nested/path/to/resource",
                "https://example.com"
            ),
            "example.com/…"
        );
    }

    #[test]
    fn host_favicon_path_creates_valid_file_path() {
        let path = host_favicon_path("gitlab.dot.co.id");
        assert!(path.ends_with("gitlab.dot.co.id.png"));
    }

    #[test]
    fn download_favicon_image_retrieves_site_icon() {
        let img = download_favicon_image("gitlab.dot.co.id");
        assert!(img.is_some());
        let img = img.unwrap();
        assert!(img.width() <= 64 && img.height() <= 64);
        assert!(img.width() > 0 && img.height() > 0);

        start_favicon_fetch("gitlab.dot.co.id");
        let path = host_favicon_path("gitlab.dot.co.id");
        for _ in 0..30 {
            if path.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(path.exists());
    }

    #[test]
    fn file_line_anchors_keep_the_label_and_target_the_editor() {
        assert_eq!(file_line_anchor("index.html#L6"), Some(("index.html", 6)));
        assert_eq!(file_line_anchor("src/a.rs#L7-L12"), Some(("src/a.rs", 7)));
        assert_eq!(looks_like_file_path("index.html#L6", true).as_deref(), Some("index.html#L6"));
        for invalid in ["#L2", "main.rs#L0", "main.rs#L3-L1", "a.rs#L+9", "a.rs#L4294967296",
            "a.rs#section", "https://example.com/a.rs#L7", "/api/a.rs#L7"] {
            assert_eq!(looks_like_file_path(invalid, true), None, "{invalid}");
        }
    }

    #[test]
    fn looks_like_file_path_identifies_relative_and_typed_files() {
        assert_eq!(
            looks_like_file_path("interface/http/handler/auth_handler.go", false).as_deref(),
            Some("interface/http/handler/auth_handler.go")
        );
        assert_eq!(
            looks_like_file_path("app/auth/usecase/auth_usecase.go", false).as_deref(),
            Some("app/auth/usecase/auth_usecase.go")
        );
        assert_eq!(
            looks_like_file_path("docs/wiki/how-to-login-oidc-manual.md", false).as_deref(),
            Some("docs/wiki/how-to-login-oidc-manual.md")
        );
        assert_eq!(
            looks_like_file_path("Cargo.toml", true).as_deref(),
            Some("Cargo.toml")
        );
        assert_eq!(
            looks_like_file_path("main.rs", true).as_deref(),
            Some("main.rs")
        );
        assert_eq!(
            looks_like_file_path("Makefile", false).as_deref(),
            Some("Makefile")
        );
        assert_eq!(
            looks_like_file_path(".gitignore", false).as_deref(),
            Some(".gitignore")
        );
        assert_eq!(looks_like_file_path("v1.2.3", true), None);
        assert_eq!(looks_like_file_path("3.14", true), None);
        assert_eq!(
            looks_like_file_path("https://example.com/foo.go", true),
            None
        );
        // Web endpoints should not be confused with file paths:
        assert_eq!(looks_like_file_path("/llms.txt", true), None);
        assert_eq!(looks_like_file_path("/robots.txt", true), None);
        assert_eq!(looks_like_file_path("/sitemap.xml", true), None);
        assert_eq!(looks_like_file_path("/manifest.webmanifest", true), None);
        assert_eq!(looks_like_file_path("/api/v1/users", true), None);
        assert_eq!(looks_like_file_path("/api/v1/users?page=1", true), None);
        assert_eq!(looks_like_file_path("/users/{id}", true), None);
        // Absolute filesystem path to a real path prefix:
        assert_eq!(
            looks_like_file_path("/Users/user/project/main.rs", true).as_deref(),
            Some("/Users/user/project/main.rs")
        );
        // npm-style temp dirs and log paths that overflowed user bubbles:
        assert_eq!(
            looks_like_file_path(
                "/Users/kevinananda/Library/pnpm/nodejs/20.20.2/lib/node_modules/@xai-official/.grok-1",
                false
            )
            .as_deref(),
            Some(
                "/Users/kevinananda/Library/pnpm/nodejs/20.20.2/lib/node_modules/@xai-official/.grok-1"
            )
        );
        assert_eq!(
            looks_like_file_path(
                "/Users/kevinananda/.npm/_logs/2026-11-06T09_43_20_101Z-debug-0.log",
                false
            )
            .as_deref(),
            Some("/Users/kevinananda/.npm/_logs/2026-11-06T09_43_20_101Z-debug-0.log")
        );
        // A bare package name is not a file:
        assert_eq!(
            looks_like_file_path(
                "/Users/kevinananda/Library/pnpm/nodejs/20.20.2/lib/node_modules/@xai-official/grok",
                false
            ),
            None
        );
    }

    fn code_span(_text: &str, start: usize, end: usize) -> InlineSpan {
        InlineSpan {
            range: start..end,
            style: crate::markdown::InlineStyle {
                code: true,
                ..Default::default()
            },
            link: None,
            frame_link: None,
        }
    }

    #[test]
    fn needs_inline_chips_keeps_multiword_commands_as_text() {
        let text = "Run them with go run main.go --migration true --exec up if ready.";
        let start = text.find("go run").unwrap();
        let end = text.find(" if ready").unwrap();
        let spans = vec![code_span(text, start, end)];
        assert!(
            !needs_inline_chips(text, &spans),
            "main.go inside a multi-word code span must not open the chip layout"
        );
    }

    #[test]
    fn needs_inline_chips_for_whole_span_paths_and_plain_paths() {
        let text = "See main.go for details.";
        let start = text.find("main.go").unwrap();
        let end = start + "main.go".len();
        assert!(needs_inline_chips(text, &[code_span(text, start, end)],));
        assert!(needs_inline_chips("Open src/main.go please.", &[]));
        assert!(!needs_inline_chips("No paths here.", &[]));
        let linked = InlineSpan {
            range: 0..4,
            style: Default::default(),
            link: Some("https://example.com".into()),
            frame_link: None,
        };
        assert!(needs_inline_chips("here", &[linked]));
    }

    #[test]
    fn trusted_frame_mentions_use_one_inline_chip_across_style_changes() {
        let text = "Open (Café Intro), then Café Intro.";
        let title = "Café Intro";
        let start = text.find(title).unwrap();
        let split = start + "Café ".len();
        let tag = FrameTag::from_spec(&serde_json::json!({
            "component": "design_frame",
            "frame": { "id": 1, "name": title, "x": 12, "y": 24 }
        }))
        .unwrap();
        let spans = [
            InlineSpan {
                range: start..split,
                style: crate::markdown::InlineStyle {
                    bold: true,
                    ..Default::default()
                },
                link: None,
                frame_link: Some(tag.clone()),
            },
            InlineSpan {
                range: split..start + title.len(),
                style: Default::default(),
                link: None,
                frame_link: Some(tag.clone()),
            },
        ];

        assert!(!needs_inline_chips(text, &[]), "a name alone is just text");
        assert!(needs_inline_chips(text, &spans));
        assert_eq!(
            frame_text_ranges(&spans),
            vec![(start..start + title.len(), tag)],
        );
        assert_eq!(frame_attached_suffix(&text[start + title.len()..]), "),");
    }

    #[test]
    fn frame_tag_carries_adjacent_punctuation_but_not_separated_words() {
        assert_eq!(frame_attached_suffix("」。 次です"), "」。");
        assert_eq!(frame_attached_suffix("’s name"), "’s");
        assert_eq!(frame_attached_suffix("—revised today"), "—revised");
        assert_eq!(frame_attached_suffix(" ) then"), "");
        assert_eq!(frame_attached_suffix("next"), "");
        assert_eq!(frame_attached_suffix(""), "");
    }

    #[test]
    fn short_bracket_labels_use_the_citation_marker() {
        assert!(is_marker_label("[1]"));
        assert!(is_marker_label(" [12] "));
        assert!(is_marker_label("[123]"));
        assert!(!is_marker_label("docs"));
        assert!(!is_marker_label("[link]"));
        assert!(!is_marker_label("[1234]"));
        assert!(!is_marker_label(""));
    }

    #[test]
    fn leading_punctuation_peels_marks_even_after_a_space() {
        assert_eq!(leading_punctuation("."), Some((".", "")));
        assert_eq!(leading_punctuation(". X labels"), Some((".", " X labels")));
        assert_eq!(leading_punctuation(" ."), Some((".", "")));
        assert_eq!(leading_punctuation(".),"), Some((".),", "")));
        assert_eq!(leading_punctuation(" next"), None);
        assert_eq!(leading_punctuation(""), None);
    }

    #[test]
    fn prose_measure_matches_the_composer_at_default_zoom() {
        assert!((crate::style::zoom() - 1.0).abs() < 0.001);
        let expected =
            f32::from(crate::style::TRANSCRIPT_MAX_WIDTH) - crate::style::COLUMN_PAD * 2.;
        assert!((prose_max_w() - expected).abs() < 0.01);
        assert!((f32::from(crate::style::column_content_max()) - expected).abs() < 0.01);
    }

    #[test]
    fn inline_code_is_muted_and_not_heavier_than_body() {
        let t = keel_theme::Tokens::dark();
        let code = crate::markdown::InlineStyle {
            code: true,
            bold: true,
            ..Default::default()
        };
        let hl = inline_highlight(&code, t);
        assert_eq!(hl.font_weight, None, "code stays at the body's weight");
        assert_eq!(hl.color, Some(inline_code_color(t)));
        assert!(hl.background_color.is_none());
        let bold = inline_highlight(
            &crate::markdown::InlineStyle {
                bold: true,
                ..Default::default()
            },
            t,
        );
        assert_eq!(bold.font_weight, Some(gpui::FontWeight::SEMIBOLD));
        assert_eq!(bold.color, Some(c(t.text)));
    }

    #[test]
    fn chart_tween_retargets_from_current_value_without_jump() {
        let t0 = Instant::now();
        let mut tw = ChartTween::new(0.0, t0, 0.20, 0.10);
        tw.set(1.0, t0, false);
        let t1 = t0 + Duration::from_millis(80);
        let (mid, moving) = tw.value(t1);
        assert!(moving && mid > 0.5 && mid < 1.0);
        // Retarget mid-flight: starts from `mid`, not 1.0 or 0.0
        tw.set(0.0, t1, false);
        assert!((tw.from - mid).abs() < 1e-4);
        assert_eq!(tw.value(t1 + Duration::from_millis(100)), (0.0, false));
        // Reduced / instant snaps immediately
        tw.set(1.0, t1, true);
        assert_eq!(tw.value(t1), (1.0, false));
    }

    #[test]
    fn chart_state_axis_rescale_is_interruptible() {
        let t0 = Instant::now();
        let mut st = ChartState::new(t0, (0., 100., 20.), None, &[true, true], 3);
        st.set_axis_target((0., 40., 10.), t0, false);
        let t1 = t0 + Duration::from_millis(60);
        let (_, mid_hi, _, _, moving) = st.axis_at(t1, false);
        assert!(moving && mid_hi > 40. && mid_hi < 100.);
        // Reversing mid-flight starts from `mid_hi`, not the previous target (40)
        st.set_axis_target((0., 100., 20.), t1, false);
        assert!((st.prev_bounds.1 - mid_hi).abs() < 1e-4);
        let (_, settled_hi, _, _, moving_after) =
            st.axis_at(t1 + Duration::from_millis(200), false);
        assert!(!moving_after && (settled_hi - 100.).abs() < 1e-4);
    }

    #[test]
    fn bar_group_spans_reflow_continuously_without_snap() {
        let slot = 100.0;
        let two = bar_group_spans(slot, &[1.0, 1.0]);
        assert!((two[0].1 - 29.0).abs() < 1e-4 && (two[1].1 - 29.0).abs() < 1e-4);
        assert!((two[0].0 + 30.0).abs() < 1e-4 && (two[1].0 - 1.0).abs() < 1e-4);

        // Sweeping alpha_0 from 1.0 -> 0.0 moves series 1 monotonically to center without a jump
        let mut prev_center = two[1].0 + two[1].1 * 0.5;
        let mut prev_w = two[1].1;
        for step in 1..=200 {
            let a0 = 1.0 - (step as f32 / 200.0);
            let spans = bar_group_spans(slot, &[a0, 1.0]);
            let c1 = spans[1].0 + spans[1].1 * 0.5;
            let w1 = spans[1].1;
            assert!(
                c1 <= prev_center + 1e-5,
                "series 1 center moved backward at a0={a0}"
            );
            assert!(
                (prev_center - c1) < 0.25,
                "unexpected jump in center at a0={a0}"
            );
            assert!(
                w1 >= prev_w - 1e-5,
                "series 1 width shrank unexpectedly at a0={a0}"
            );
            prev_center = c1;
            prev_w = w1;
        }
        let one_b = bar_group_spans(slot, &[0.0, 1.0]);
        assert!((one_b[1].0 + one_b[1].1 * 0.5).abs() < 1e-4);
        assert!((one_b[1].1 - 36.0).abs() < 1e-4);

        let one_a = bar_group_spans(slot, &[1.0, 0.0]);
        assert!((one_a[0].0 + one_a[0].1 * 0.5).abs() < 1e-4);
        assert!((one_a[0].1 - 36.0).abs() < 1e-4);

        // Hiding middle series out of 3 preserves a single centered 2-bar pair with a 2px gap
        let mid_hidden = bar_group_spans(slot, &[1.0, 0.0, 1.0]);
        assert!((mid_hidden[2].0 - (mid_hidden[0].0 + mid_hidden[0].1) - 2.0).abs() < 1e-4);
    }

    #[test]
    fn subagent_disclosure_reverses_in_place_in_an_idle_chat() {
        use crate::trace_view::ToggleStamp;
        use std::time::{Duration, Instant};

        let steps = ["a", "b"].map(|id| crate::turn::Step::Subagent {
            subagent_id: id.into(),
            name: "subagent".into(),
            state: "done".into(),
            summary: id.into(),
        });
        let rows = |open| {
            let mut rows = Vec::new();
            crate::turn::push_rows("m", &steps, &|id| open && id == "m#subs-a=1", &mut rows);
            rows.push(para("m#answer", "Done"));
            rows
        };
        let mut t = TranscriptState::new(false);
        t.upsert_message("m", "assistant", rows(false));
        let reply = t.items[1].born;
        let start = Instant::now();
        let open = ToggleStamp::new(1, start, true, None);
        let close = ToggleStamp::new(2, start + Duration::from_millis(45), false, Some(&open));
        let reopen = ToggleStamp::new(3, start + Duration::from_millis(75), true, Some(&close));
        for stamp in [open, close, reopen] {
            let before = t.items[1].look(stamp.at, false);
            t.publish_message(
                "m", "assistant", rows(stamp.open), &[], false, RowTransition::Disclosure(stamp),
            );
            assert_eq!(t.items.len(), 4);
            assert_eq!(t.items[3].born, reply);
            let first = t.items[1].look(stamp.at, false).unwrap();
            assert_eq!(Some(first), t.items[2].look(stamp.at, false));
            if let Some(before) = before {
                assert_eq!(first, before);
            }
            assert_eq!(first.height, stamp.sample(stamp.at).height);
        }
        t.reap(start + Duration::from_secs(1));
        assert!(!t.has_motion());
        t.publish_message("m", "assistant", rows(false), &[], false, RowTransition::Instant);
        assert_eq!(t.items.len(), 2);
    }

    #[test]
    fn trace_reopening_reclaims_closing_rows_and_preserves_the_reply() {
        use crate::trace_view::ToggleStamp;
        use std::time::{Duration, Instant};
        let mut t = live_transcript();
        let rows = |expanded| {
            let mut rows = vec![TranscriptBlock::TurnSummary {
                id: "a#worked".into(),
                label: "2 tool calls".into(),
                expanded,
                live: false,
                failed: false,
            }];
            if expanded {
                for id in ["a#tools1", "a#tools2"] {
                    rows.push(TranscriptBlock::ToolGroup {
                        id: id.into(),
                        tools: vec![],
                        overrides: vec![],
                        expanded: false,
                    });
                }
            }
            rows.push(para("a#answer", "Done"));
            rows
        };
        t.upsert_message("a", "assistant", rows(false));
        let born = t.items[1].born;
        let start = Instant::now();
        let open = ToggleStamp::new(1, start, true, None);
        let close = ToggleStamp::new(2, start + Duration::from_millis(45), false, Some(&open));
        let reopen = ToggleStamp::new(3, start + Duration::from_millis(75), true, Some(&close));
        for stamp in [open, close, reopen] {
            t.publish_message(
                "a",
                "assistant",
                rows(stamp.open),
                &[],
                false,
                RowTransition::Disclosure(stamp),
            );
            assert_eq!(t.items.len(), 4);
            assert_eq!(t.items[3].born, born);
            assert!(t.items[3].look(stamp.at, false).is_none());
            assert_eq!(
                t.items[1].look(stamp.at, false),
                t.items[2].look(stamp.at, false)
            );
            assert_eq!(t.items[1].leaving.is_some(), !stamp.open);
        }
        t.reap(start + Duration::from_secs(1));
        assert_eq!(t.items.len(), 4);
        assert!(!t.has_motion());
        t.animate_new = true;
        t.publish_message(
            "a",
            "assistant",
            rows(false),
            &[],
            false,
            RowTransition::Instant,
        );
        assert_eq!(t.items.len(), 2);
        t.reduced_motion = true;
        t.publish_message(
            "a",
            "assistant",
            rows(true),
            &[],
            false,
            RowTransition::Disclosure(open),
        );
        assert!(t.items.iter().all(|row| row.enter.is_none()));
    }

    #[test]
    fn live_status_handoff_publishes_answer_at_rest_and_preserves_the_status_row() {
        let mut t = TranscriptState::new(false);
        t.opened_at = std::time::Instant::now() - std::time::Duration::from_secs(2);
        t.animate_new = true;
        let summary = |live| TranscriptBlock::TurnSummary {
            id: "a1#worked".into(),
            label: if live { "Reading" } else { "1 step completed" }.into(),
            failed: false,
            expanded: false,
            live,
        };
        t.upsert_message_before_with_reply_motion(
            "a1", "assistant", vec![summary(true)], &[], true,
        );
        assert!(t.items[0].enter.is_none());
        let born = t.items[0].born;
        t.upsert_message_before_with_reply_motion(
            "a1", "assistant", vec![summary(false), para("a1#answer", "Done.")], &[], true,
        );
        assert_eq!(t.items.len(), 2);
        assert_eq!(t.items[0].born, born);
        assert!(t.items[1].enter.is_none());
        assert!(t.items[1].look(std::time::Instant::now(), false).is_none());
        assert!(matches!(
            t.items[0].activity_paint,
            Some(ActivityPaint::Settling { .. })
        ));
        assert!(matches!(
            t.items[1].activity_paint,
            Some(ActivityPaint::Ink(_))
        ));
        let paint_at = t.items[1].activity_paint.as_ref().unwrap().at();
        assert!(t.items[1].reply_opacity(paint_at, false) >= 0.90);
        assert_eq!(t.items[1].reply_opacity(paint_at, true), 1.);
        t.upsert_message_before_with_reply_motion(
            "a1",
            "assistant",
            vec![summary(false), para("a1#answer", "Done. Another token.")],
            &[],
            true,
        );
        let Some(ActivityPaint::Ink(ink)) = &t.items[1].activity_paint else {
            panic!()
        };
        assert!(ink.at >= paint_at);
        let code = TranscriptBlock::Rule {
            id: "standalone".into(),
        };
        assert!(uses_row_entrance(&code, false));
        assert!(!uses_row_entrance(&code, true));
    }

    #[test]
    fn transcript_only_defers_unmeasured_tail_when_reading_history() {
        let mut t = live_transcript();
        t.animate_new = true;
        t.upsert_message("u", "user", vec![para("u#0", "question")]);
        t.upsert_message("m", "assistant", vec![para("m#0", "partial")]);
        t.set_stick(false);
        t.list_state.scroll_to(gpui::ListOffset {
            item_ix: 0,
            offset_in_item: px(0.),
        });
        t.upsert_message_before_with_reply_motion(
            "m",
            "assistant",
            vec![para("m#0", "new")],
            &[],
            true,
        );
        assert!(t.quiet_tail_delta);
        t.on_own_send();
        t.upsert_message_before_with_reply_motion(
            "m",
            "assistant",
            vec![para("m#0", "done")],
            &[],
            true,
        );
        assert!(!t.quiet_tail_delta);
        assert_eq!(message_text(&t.items, 1).as_deref(), Some("done"));
    }

    #[test]
    fn transcript_snapshots_share_unchanged_payloads_and_user_points() {
        let mut t = TranscriptState::new(false);
        t.upsert_message("u", "user", vec![para("u#0", "question")]);
        t.upsert_message("m", "assistant", vec![para("m#0", "partial")]);
        let previous = t.items.clone();
        let points = t.user_points_rc();
        t.upsert_message("m", "assistant", vec![para("m#0", "finished")]);
        assert!(std::rc::Rc::ptr_eq(&previous[0].0, &t.items[0].0));
        assert!(std::rc::Rc::ptr_eq(&points, &t.user_points_rc()));
        assert_eq!(message_text(&previous, 1).unwrap(), "partial");
        assert_eq!(message_text(&t.items, 1).unwrap(), "finished");
        t.upsert_message("u", "user", vec![para("u#0", "edited")]);
        assert_eq!(t.user_points_rc()[0].1, "edited");
    }

    #[test]
    fn table_col_dividers_match_clamped_flex_distribution() {
        assert!(table_col_dividers(400., &[10.], 72.).is_empty());
        assert_eq!(
            table_col_dividers(400., &[1., 1., 1., 1.], 72.),
            vec![100., 200., 300.]
        );
        // Column 0's unconstrained share (400 * 4 / 100 = 16) clamps to 72;
        // the remaining 328 splits 48 : 48 across columns 1 and 2.
        let divs = table_col_dividers(400., &[4., 48., 48.], 72.);
        assert!((divs[0] - 72.).abs() < 0.01);
        assert!((divs[1] - 236.).abs() < 0.01);
    }

    #[test]
    fn transcript_table_chunks_share_widths_and_copy_as_one_block() {
        let mut t = TranscriptState::new(false);
        let table = |count| TranscriptBlock::Table {
            id: "m#table".into(),
            header: vec![Inline {
                text: "col".into(),
                ..Default::default()
            }],
            align: vec![],
            rows: (0..count)
                .map(|i| {
                    vec![Inline {
                        text: if i == 13 {
                            "longest cell".into()
                        } else {
                            i.to_string()
                        },
                        ..Default::default()
                    }]
                })
                .collect(),
        };
        for count in [8, 9, 21, 20, 2] {
            let block = table(count);
            let expected = block_markdown(&block).unwrap();
            t.upsert_message("m", "assistant", vec![block]);
            assert_eq!(t.items.len(), (count + 7) / 8);
            assert_eq!(t.list_state.item_count(), t.items.len());
            assert_eq!(message_text(&t.items, t.items.len() - 1).unwrap(), expected);
            assert_eq!(t.items[0].row_id(), "m#table");
            if count > 13 {
                for part in t.items.iter() {
                    assert_eq!(&*part.table_part.as_ref().unwrap().weights, &[12.]);
                }
            }
        }
    }

    #[test]
    fn user_points_and_live_summary_caches_reuse_until_mutated() {
        let mut t = TranscriptState::new(false);
        t.upsert_message("u1", "user", vec![para("u1#0", "hello world")]);
        t.upsert_message("a1", "assistant", vec![para("a1#0", "reply")]);

        let p1 = t.user_points_rc();
        let p2 = t.user_points_rc();
        assert!(
            std::rc::Rc::ptr_eq(&p1, &p2),
            "user_points_rc should share the cached Rc"
        );
        assert_eq!(p1.len(), 1);
        assert!(!t.has_live_turn_summary());

        t.upsert_message(
            "a2",
            "assistant",
            vec![TranscriptBlock::TurnSummary {
                id: "a2#worked".into(),
                label: "Working".into(),
                failed: false,
                expanded: false,
                live: true,
            }],
        );
        assert!(t.has_live_turn_summary());

        t.upsert_message("u2", "user", vec![para("u2#0", "second prompt")]);
        let p3 = t.user_points_rc();
        assert!(!std::rc::Rc::ptr_eq(&p1, &p3));
        assert_eq!(p3.len(), 2);
    }

    #[test]
    fn message_actions_match_copyable_text_across_blocks() {
        let rows = vec![
            TranscriptRowItem::new("m1", "assistant", para("m1#0", "first")),
            TranscriptRowItem::new("m1", "assistant", para("m1#1", "second")),
            TranscriptRowItem::new(
                "m2",
                "assistant",
                TranscriptBlock::TurnSummary {
                    id: "m2#0".into(),
                    label: "Worked".into(),
                    failed: false,
                    expanded: false,
                    live: false,
                },
            ),
        ];
        for ix in 0..rows.len() {
            assert_eq!(
                has_message_actions(&rows, ix),
                message_text(&rows, ix).is_some(),
                "mismatch at row {ix}"
            );
        }
    }
}

/// The markdown fence as a full [`crate::code_block`]: show-more lives in
/// the view's toggle set as `{row}~more`.
fn fence_props(
    item: &TranscriptRowItem,
    language: &Option<String>,
    content: &str,
    spans: &crate::syntax::Spans,
    closed: bool,
    run: Option<&crate::runnable::Run>,
    rc: &RowContext,
) -> crate::code_block::CodeBlockProps {
    let row = item.row_id();
    let more = rc
        .open_lines
        .get(&format!("{row}~more"))
        .copied()
        .unwrap_or(false);
    let mut props =
        crate::code_block::CodeBlockProps::new(row, content, crate::code_block::CodeSize::Full);
    props.language = language.clone();
    props.prepared = Some(
        item.code
            .get_or_init(|| {
                std::rc::Rc::new(crate::code_block::PreparedCode::new(
                    content,
                    crate::code_block::visible_spans(content, spans, closed),
                ))
            })
            .clone(),
    );
    props.closed = closed;
    props.expanded = more;
    props.copied = rc.copied.as_deref() == Some(row);
    props.copied_at = rc.copied_at.filter(|_| props.copied);
    props.toggled_at = rc.toggles.get(&format!("{row}~more")).map(|stamp| stamp.at);
    props.reduced = rc.reduced;
    props.runnable = run.is_some();
    props.run_risky = run.is_some_and(|r| r.risky);
    props.run_armed = props.run_risky && rc.armed_runs.contains(row);
    props
}
