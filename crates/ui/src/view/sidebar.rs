//! Sidebar: chats grouped into foldable space sections, attention-ordered inside.

use crate::hover_fade::{HoverFadeExt, hover_nav_icon, hover_nudge, reveal_on_hover};
use crate::view::tooltip::TooltipExt;
use crate::motion::FoldMotion;
use crate::style::zpx;
use std::collections::HashMap;
use std::time::Instant;

use gpui::{AnyElement, ClickEvent, Context, ElementId, IntoElement, div, prelude::*, px};
use keel_theme::Tokens;

use super::{
    KeelWindow, drag_region, menu_action, menu_hint, menu_separator, sidebar_menu, sidebar_menu_at,
    status_dot,
};
use crate::icons::Icon;
use crate::state::{AppState, SPACE_ROW_CAP, SpaceSection};
use crate::style::{HEADER_HEIGHT, KeelStyled, c};
use keel_proto::AttentionChat;

/// Store a fraction of the track so resizing and zooming cannot desync the
/// highlight from the two fixed hit targets.
#[derive(Clone, Copy)]
struct ModeSlide {
    started: Instant,
    from: f32,
    team: bool,
}

impl ModeSlide {
    fn start(previous: Option<Self>, team: bool, now: Instant, animate: bool) -> Option<Self> {
        if !animate {
            return None;
        }
        let from = previous
            .filter(|slide| slide.team != team)
            .map_or(f32::from(!team), |slide| slide.position(now));
        (from != f32::from(team)).then_some(Self {
            started: now,
            from,
            team,
        })
    }

    fn position(self, now: Instant) -> f32 {
        let t = now.saturating_duration_since(self.started).as_secs_f32()
            / crate::motion::TAB_SWITCH.as_secs_f32();
        let target = f32::from(self.team);
        self.from + (target - self.from) * crate::motion::glide_curve(t)
    }
}

/// A closing search has geometry but no live editor. Non-pointer state
/// changes (a restored query, a tab change, Reduce Motion) don't start a reveal.
struct SearchFrame {
    mounted: bool,
    live: bool,
    animating: bool,
    amount: f32,
}

impl SearchFrame {
    fn sample(motion: &mut crate::motion::Presence, show: bool, reduced: bool, now: Instant) -> Self {
        if reduced || motion.shown() != show {
            motion.set(show, now, true);
        }
        Self {
            mounted: motion.mounted(now),
            live: show,
            animating: motion.animating(now),
            amount: motion.look_at(now).opacity,
        }
    }
}

/// Each destination remembers its own identity. A teammate is keyed by bot ID
/// because resetting its direct conversation can replace the chat ID.
#[derive(Default)]
pub(super) struct SidebarHistory {
    slide: Option<ModeSlide>,
    search_motion: crate::motion::Presence,
    // Keep only paintable text while closing, never a live hidden input.
    search_exit_text: Option<String>,
    pub(super) last_chat: Option<String>,
    pub(super) last_bot: Option<String>,
    pub(super) new_chat_draft: Option<gpui_base::input::InputContent>,
    // Only one reading position per destination, including the exact DM thread.
    positions: [Option<(String, crate::transcript::DisclosureAnchor)>; 2],
}

impl SidebarHistory {
    pub(super) fn visit(&mut self, chat: Option<&str>, owner: Option<&str>) {
        if let Some(bot) = owner {
            self.last_bot = Some(bot.to_owned());
        } else {
            self.last_chat = chat.map(str::to_owned);
        }
    }

    pub(super) fn remember_position(
        &mut self,
        chat: &str,
        team: bool,
        transcript: &mut crate::transcript::TranscriptState,
    ) {
        if transcript.items.is_empty() {
            return;
        }
        self.positions[team as usize] = if transcript.stick_to_bottom {
            None
        } else {
            transcript
                .hold_inline_disclosure()
                .map(|anchor| (chat.to_owned(), anchor))
        };
    }

    pub(super) fn restore_position(
        &mut self,
        chat: &str,
        transcript: &mut crate::transcript::TranscriptState,
    ) -> bool {
        let Some(slot) = self
            .positions
            .iter_mut()
            .find(|slot| slot.as_ref().is_some_and(|(id, _)| id == chat))
        else {
            return false;
        };
        let Some((_, anchor)) = slot.take() else {
            return false;
        };
        transcript.restore_reading_position(anchor)
    }
}

// Default compact row pitch: 29 logical pixels + 1px gap. Detailed mode uses 43 + 1 = 44.
const CHAT_ROW_PITCH: f32 = 30.;
const CHAT_ROW_PITCH_DETAILED: f32 = 44.;
const NAV_TOP_ROW_H: f32 = 27.;
const NAV_TOP_ROW_PITCH: f32 = NAV_TOP_ROW_H + 1.;
const NAV_DIVIDER_PITCH: f32 = 11.;
pub(super) const SECTION_HEADER_HEIGHT: f32 = 26.;
/// Air above a major section (Spaces, Chats) when the previous section is open.
const SECTION_GAP: f32 = 10.;
/// Breathing room when the previous major section is folded so collapsed
/// headers stack comfortably without feeling cramped.
const COLLAPSED_SECTION_GAP: f32 = 6.;
const MORE_ROW_HEIGHT: f32 = 25.;
const MORE_ROW_PITCH: f32 = MORE_ROW_HEIGHT + 1.;
const EMPTY_ROW_HEIGHT: f32 = 27.;

/// Four-tier luminance ladder on `t.sidebar`, tuned so both dark and light
/// themes separate active titles, space headers, chat rows, and quiet meta
/// while holding comfortable contrast over hover and selected fills.
pub(super) fn sidebar_space_color(t: Tokens) -> gpui::Hsla {
    c(t.text_muted).blend(c(t.text).opacity(0.66))
}

pub(super) fn sidebar_row_color(t: Tokens) -> gpui::Hsla {
    c(t.text_muted).blend(c(t.text).opacity(0.26))
}

pub(super) fn sidebar_meta_color(t: Tokens) -> gpui::Hsla {
    c(t.text_faint).blend(c(t.text_muted).opacity(0.55))
}

pub(super) fn compact_age(now_ms: i64, ts_ms: i64) -> Option<String> {
    if ts_ms <= 0 {
        return None;
    }
    let secs = ((now_ms - ts_ms) / 1000).max(0);
    Some(if secs < 60 {
        "now".into()
    } else if secs < 3600 {
        format!("{}m", secs / 60)
    } else if secs < 86_400 {
        format!("{}h", secs / 3600)
    } else if secs < 604_800 {
        format!("{}d", secs / 86_400)
    } else if secs < 2_592_000 {
        format!("{}w", secs / 604_800)
    } else {
        format!("{}mo", secs / 2_592_000)
    })
}

fn short_branch_leaf(branch: &str) -> Option<&str> {
    let trimmed = branch.trim();
    if trimmed.is_empty() || trimmed == "main" || trimmed == "master" {
        return None;
    }
    Some(trimmed.rsplit('/').next().unwrap_or(trimmed))
}

fn row_edge_fill(base: u32, tint: u32) -> gpui::Hsla {
    c(base).blend(c(tint))
}

fn major_section_gap(has_prev: bool, prev_collapsed: bool) -> f32 {
    if !has_prev {
        0.
    } else if prev_collapsed {
        COLLAPSED_SECTION_GAP
    } else {
        SECTION_GAP
    }
}

fn section_header_pitch(gap: f32) -> f32 {
    SECTION_HEADER_HEIGHT + gap + 1.
}

pub(super) fn retarget_fold(
    previous: Option<FoldMotion>,
    open: bool,
    reduced: bool,
) -> Option<FoldMotion> {
    if reduced {
        return None;
    }
    let now = Instant::now();
    let mut fold = previous
        .filter(|m| !m.done(now))
        .unwrap_or_else(|| FoldMotion::new(open));
    if fold.opening() != open {
        fold.reverse(now);
    }
    fold.start(now);
    Some(fold)
}

/// Use only the parent components needed to tell same-named folders apart.
fn folder_hint(path: &str, peers: &[&str]) -> Option<String> {
    use std::path::Path;
    let parent = Path::new(path).parent()?;
    let mut suffix = std::path::PathBuf::new();
    for component in parent.components().rev() {
        suffix = if suffix.as_os_str().is_empty() {
            component.as_os_str().into()
        } else {
            Path::new(component.as_os_str()).join(suffix)
        };
        if peers
            .iter()
            .filter(|other| {
                Path::new(other)
                    .parent()
                    .is_some_and(|p| p.ends_with(&suffix))
            })
            .count()
            == 1
        {
            return Some(suffix.display().to_string());
        }
    }
    None
}

// Only show duplicate folder's repeated basename beside the unique hint on wide sidebars.
fn stack_folder_hint(_width: f32, _has_hint: bool) -> bool {
    false
}

/// One entry of the sidebar list, in draw order.
enum SidebarItem {
    /// F3 scrollable top destination (Automations, Skills, MCP).
    TopNav {
        id: &'static str,
        icon: Icon,
        label: &'static str,
        active: bool,
        badge: usize,
        kind: TopNavKind,
    },
    TopNavDivider,
    ProjectHeader(keel_proto::projects::Project, bool, bool),
    SpacesHeader(f32),
    Header(SpaceSection, f32),
    Row(AttentionChat, keel_proto::DisplayStatus, bool),
    /// A space's "Show N more" (0: "Show less").
    More(String, usize, bool),
    /// An empty "Chats" section (top-level) or an open project with no chats (nested).
    Empty {
        id: String,
        nested: bool,
    },
    /// No projects or folders under "Spaces" yet.
    NoSpaces,
}

#[derive(Clone, Copy)]
enum TopNavKind {
    Automations,
    Skills,
    Mcp,
}

/// Sidebar section heading ("Spaces", "Chats") with a unified leading chevron.
fn section_title(
    label: &'static str,
    chevron: AnyElement,
    group: Option<&'static str>,
    t: Tokens,
) -> gpui::Div {
    let base = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(zpx(6.))
        .text_size(zpx(12.))
        .font_weight(gpui::FontWeight::MEDIUM);
    let chevron_box = div()
        .size(zpx(14.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .child(chevron);
    let meta = sidebar_meta_color(t);
    if let Some(g) = group {
        base.child(hover_nudge(
            ElementId::Name(format!("{g}-chev").into()),
            g,
            meta.opacity(0.85),
            c(t.text_muted),
            0.,
            false,
            chevron_box,
        ))
        .child(hover_nudge(
            ElementId::Name(format!("{g}-title").into()),
            g,
            meta,
            sidebar_space_color(t),
            0.,
            false,
            div().child(label),
        ))
    } else {
        base.text_color(meta)
            .child(chevron_box.text_color(meta.opacity(0.85)))
            .child(label)
    }
}

/// An empty group or its creation action.
/// Top-level aligns with section label (8 px); nested aligns with inset pill content (28 px).
fn empty_row(
    id: String,
    label: &'static str,
    nested: bool,
    actionable: bool,
    t: Tokens,
) -> gpui::Stateful<gpui::Div> {
    let left_pad = if nested { 28. } else { 8. };
    div()
        .id(ElementId::Name(id.into()))
        .h(zpx(EMPTY_ROW_HEIGHT))
        .flex_none()
        .pl(zpx(left_pad))
        .pr(zpx(8.))
        .rounded(zpx(7.))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .text_size(zpx(12.5))
        .line_height(zpx(16.))
        .text_color(sidebar_meta_color(t))
        .when(actionable, |d| {
            d.role(gpui::Role::Button)
                .aria_label(label)
                .focusable()
                .tab_stop(true)
                .focus_visible(|d| d.shadow(super::controls::settings_focus_outline(t)))
                .cursor_pointer()
                .hover(|s| s.text_color(c(t.text)))
                .hover_fade(c(t.hover), None)
                .active(|s| s.opacity(crate::style::PRESS_OPACITY))
        })
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(label),
        )
        .when(actionable, |d| d.child(Icon::Plus.el(zpx(13.))))
}

/// A small hover action in a space header.
pub(super) fn header_button(id: String, icon: Icon, t: Tokens) -> gpui::Stateful<gpui::Div> {
    div()
        .id(ElementId::Name(id.into()))
        .size(zpx(20.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(crate::style::r_sm())
        .text_color(c(t.text_faint))
        .cursor_pointer()
        .hover(|s| s.text_color(c(t.text)))
        .hover_fade(c(t.hover), Some(c(t.selected)))
        .child(icon.el(zpx(13.)))
}

/// Retained wrapper keeping the sidebar out of streaming/scroll redraws on
/// `KeelWindow`. `KeelWindow::render_sidebar_animated` builds and pushes
/// `pending` (without calling `cx.notify()`, relying on `gpui-fast`'s
/// write-during-render tracking to rebuild on the same frame without dirtying
/// the next frame) only when `sidebar_sync_key` changes or a sidebar animation
/// runs, so `SidebarView` records no dependency on `KeelWindow` and `gpui-fast`
/// splices the cached sidebar without rebuilding, laying out, or painting it
/// during streaming deltas.
///
/// If an internal event (such as a hover fade) wakes `SidebarView` directly
/// while `pending` is empty, it falls back once and flags `latched` so
/// `KeelWindow::render_sidebar_animated` pushes a clean `pending` tree on the
/// next render, immediately breaking any dependency latch on `KeelWindow`.
pub(super) struct SidebarView {
    host: gpui::WeakEntity<KeelWindow>,
    tokens: Tokens,
    pending: Option<AnyElement>,
    latched: std::rc::Rc<std::cell::Cell<bool>>,
}

impl SidebarView {
    pub(super) fn new(
        host: gpui::WeakEntity<KeelWindow>,
        tokens: Tokens,
        latched: std::rc::Rc<std::cell::Cell<bool>>,
    ) -> Self {
        Self {
            host,
            tokens,
            pending: None,
            latched,
        }
    }

    pub(super) fn set_rendered(&mut self, tokens: Tokens, element: AnyElement) {
        self.tokens = tokens;
        self.pending = Some(element);
        self.latched.set(false);
    }
}

impl gpui::Render for SidebarView {
    fn render(
        &mut self,
        _window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        if let Some(element) = self.pending.take() {
            return element;
        }
        #[cfg(debug_assertions)]
        super::dev::SIDEBAR_FALLBACKS.set(super::dev::SIDEBAR_FALLBACKS.get() + 1);
        self.latched.set(true);
        let tokens = self.tokens;
        let Some(host) = self.host.upgrade() else {
            return div().into_any_element();
        };
        host.update(cx, |win, cx| win.render_sidebar(tokens, cx).into_any_element())
    }
}

impl KeelWindow {
    fn chat_row_pitch(&self) -> f32 {
        if self.sidebar_compact {
            CHAT_ROW_PITCH
        } else {
            CHAT_ROW_PITCH_DETAILED
        }
    }

    /// Cheap fingerprint of everything rendered inside `render_sidebar`, plus
    /// whether a sidebar animation is currently advancing. When unchanged and
    /// idle, `gpui-fast` splices `SidebarView` without rebuilding, laying out,
    /// or painting the sidebar on streaming deltas.
    pub(super) fn sidebar_sync_key(&self, cx: &Context<Self>) -> (u64, bool) {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};

        let now = Instant::now();
        let reduced = self.reduced();
        let animating = !reduced
            && (self.sidebar_history.slide.is_some_and(|slide| {
                    now.saturating_duration_since(slide.started) < crate::motion::TAB_SWITCH
                })
                || self.sidebar_history.search_motion.animating(now)
                || !self.sidebar_folds.is_empty()
                || !self.row_glide.is_empty()
                || !self.row_enter.is_empty()
                || !self.rows_exiting.is_empty()
                || self.select_leaving.is_some()
                || self.project_select_leaving.is_some());

        let mut h = DefaultHasher::new();
        crate::style::zoom().to_bits().hash(&mut h);
        self.state.sidebar_width().to_bits().hash(&mut h);
        self.state.ui_settings.sidebar_collapsed.hash(&mut h);
        self.sidebar_compact.hash(&mut h);
        self.resizing_sidebar.hash(&mut h);
        self.fullscreen.hash(&mut h);
        reduced.hash(&mut h);
        self.sidebar_toggling().hash(&mut h);
        std::mem::discriminant(&self.main_route()).hash(&mut h);
        self.settings_surface.is_open().hash(&mut h);
        self.current_chat.hash(&mut h);
        self.state.space_filter.hash(&mut h);
        self.state.space_menu.hash(&mut h);
        self.state.space_show_all.hash(&mut h);
        self.state.show_overflow_menu.hash(&mut h);
        self.state.renaming_space.hash(&mut h);
        self.state.confirming_delete_space.hash(&mut h);
        self.state.ui_settings.collapsed_spaces.hash(&mut h);
        self.state.ui_settings.expanded_sections.hash(&mut h);
        self.state.automation_unread_count().hash(&mut h);
        self.active_bot().map(|b| b.id.as_str()).hash(&mut h);
        self.sidebar_history.last_chat.hash(&mut h);
        self.sidebar_history.last_bot.hash(&mut h);
        self.sidebar_search_open.hash(&mut h);
        self.chats_filter.read(cx).value().hash(&mut h);
        self.bots_filter.read(cx).value().hash(&mut h);
        self.renaming_chat.hash(&mut h);
        if self.renaming_chat.is_some() {
            self.rename_input.read(cx).value().hash(&mut h);
        }
        self.sidebar_chat_menu.hash(&mut h);
        self.sidebar_chat_menu_last.hash(&mut h);
        self.sidebar_plus_menu.hash(&mut h);
        self.select_mode.hash(&mut h);
        self.select_mode_gen.hash(&mut h);
        self.selected_chats.hash(&mut h);
        self.project_select_mode.hash(&mut h);
        self.project_select_mode_gen.hash(&mut h);
        self.selected_projects.hash(&mut h);
        self.unread.hash_into(&mut h);
        std::mem::discriminant(&self.updates.status).hash(&mut h);
        self.updates.ready.is_some().hash(&mut h);
        (AppState::now_ms() / 60_000).hash(&mut h);

        self.projects.store.projects.len().hash(&mut h);
        for p in &self.projects.store.projects {
            p.id.hash(&mut h);
            p.name.hash(&mut h);
            p.folders.len().hash(&mut h);
        }
        let mut unfolded_xor = 0u64;
        self.projects.unfolded.len().hash(&mut h);
        for id in &self.projects.unfolded {
            let mut ph = DefaultHasher::new();
            id.hash(&mut ph);
            unfolded_xor ^= ph.finish();
        }
        unfolded_xor.hash(&mut h);

        self.bots.store.bots.len().hash(&mut h);
        for b in &self.bots.store.bots {
            b.id.hash(&mut h);
            b.name.hash(&mut h);
            b.tagline.hash(&mut h);
        }
        self.bots_fleet_counts().hash(&mut h);

        self.state.spaces.len().hash(&mut h);
        for sp in self.state.spaces.values() {
            sp.id.hash(&mut h);
            sp.name.hash(&mut h);
            sp.path.hash(&mut h);
            sp.tombstoned.hash(&mut h);
            sp.git_detected.hash(&mut h);
            sp.checkout_id.hash(&mut h);
        }
        self.state.chats.len().hash(&mut h);
        for ch in self.state.chats.values() {
            ch.id.hash(&mut h);
            ch.space_id.hash(&mut h);
            ch.title.hash(&mut h);
            std::mem::discriminant(&ch.status).hash(&mut h);
            ch.last_message_at.hash(&mut h);
            ch.last_seen_at.hash(&mut h);
            ch.archived.hash(&mut h);
            ch.tombstoned.hash(&mut h);
            ch.branch.hash(&mut h);
            ch.checkout_id.hash(&mut h);
            ch.model.hash(&mut h);
            ch.plan_mode.hash(&mut h);
            ch.sidechat_source.is_some().hash(&mut h);
            ch.automation_source.is_some().hash(&mut h);
        }
        self.state.diffs.len().hash(&mut h);
        for d in self.state.diffs.values() {
            d.checkout_id.hash(&mut h);
            d.additions.hash(&mut h);
            d.deletions.hash(&mut h);
            d.files.hash(&mut h);
        }

        (h.finish(), animating)
    }

    pub(super) fn render_sidebar(&mut self, t: Tokens, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(debug_assertions)]
        super::dev::SIDEBAR_RENDERS.set(super::dev::SIDEBAR_RENDERS.get() + 1);
        div()
            .relative()
            .w(px(self.state.sidebar_width()))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .bg(c(t.sidebar))
            .border_r_1()
            .border_color(c(t.border))
            .child(self.render_sidebar_titlebar(t, cx))
            .child(self.render_sidebar_body(false, t, cx))
            .child(self.render_resize_handle(t, cx))
    }

    /// The collapsed sidebar, peeking: a floating card under the header pill
    /// that slides in from the left. It overlays the content instead of
    /// pushing it, and closes when the pointer leaves.
    pub(super) fn render_sidebar_peek(
        &mut self,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let reduced = self.reduced();
        let leaving = self.peek_closing;
        if !self.state.ui_settings.sidebar_collapsed
            || !(self.sidebar_peek || (leaving && !reduced))
        {
            return None;
        }
        let panel = div()
            .id("sidebar-peek")
            .absolute()
            .top(HEADER_HEIGHT)
            .bottom(zpx(8.))
            .w(px(self.state.sidebar_width()))
            .occlude()
            .floating_surface(t)
            .bg(c(t.sidebar))
            .overflow_hidden()
            .flex()
            .flex_col()
            .pt_1()
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| this.peek_hover(*hovered, cx)))
            .child(self.render_sidebar_body(true, t, cx));
        let shown = self
            .peek_motion
            .filter(|_| !reduced)
            .map_or(if leaving { 0. } else { 1. }, |m| m.chevron(Instant::now()));
        Some(
            panel
                .left(px(8. - 16. * (1. - shown)))
                .opacity(shown)
                .into_any_element(),
        )
    }

    pub(super) fn team_sidebar_active(&self) -> bool {
        use super::main_route::MainRoute;
        match self.main_route() {
            MainRoute::Bots | MainRoute::BotChat => true,
            MainRoute::Skills | MainRoute::Mcp | MainRoute::Automations => {
                self.active_bot().is_some()
            }
            _ => false,
        }
    }

    pub(super) fn return_to_chats(&mut self, cx: &mut Context<Self>) {
        self.close_menus(cx);
        self.close_pages();
        self.finish_settings_exit(cx);
        if let Some(id) = self.sidebar_history.last_chat.as_deref().filter(|id| {
            self.bots.store.by_chat_id(id).is_none()
                && self
                    .state
                    .chats
                    .get(*id)
                    .is_some_and(|chat| !chat.tombstoned && !chat.archived)
        }) {
            self.state.open_or_focus_tab(id);
        } else {
            self.state.active_tab = None;
        }
        cx.notify();
    }

    pub(super) fn switch_sidebar(&mut self, team: bool, pointer: bool, cx: &mut Context<Self>) {
        use super::main_route::MainRoute;
        if team == self.team_sidebar_active()
            && !self.settings_surface.is_open()
            && matches!(
                self.main_route(),
                MainRoute::Chat
                    | MainRoute::NewChat
                    | MainRoute::BotChat
                    | MainRoute::Bots
                    | MainRoute::ProjectHome
            )
        {
            return;
        }
        self.sidebar_history.slide = ModeSlide::start(
            self.sidebar_history.slide,
            team,
            Instant::now(),
            pointer && !self.reduced() && team != self.team_sidebar_active(),
        );
        self.clear_selection(cx);
        if self.project_select_mode || !self.selected_projects.is_empty() {
            self.exit_project_select_mode(cx);
        }
        if team {
            self.finish_settings_exit(cx);
            self.open_bots_page(cx);
        } else {
            self.return_to_chats(cx);
        }
    }

    fn render_sidebar_modes(
        &mut self,
        team: bool,
        position: f32,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (_, running, awaiting) = self.bots_fleet_counts();
        let unread_team = self
            .bots
            .store
            .chat_ids()
            .filter(|id| self.unread.latest(id).is_some())
            .count();
        let badge = self.state.ui_settings.notifications.badge;
        let compact = px(self.state.sidebar_width()) < zpx(228.);
        let segment = |id: &'static str, label: &'static str, icon: Icon, target: bool| {
            let selected = team == target;
            let unread = if target {
                unread_team
            } else {
                self.unread.chat_count().saturating_sub(unread_team)
            };
            let attention = target && awaiting > 0;
            let show_unread = unread > 0 && badge != keel_proto::settings::BadgeStyle::None;
            let hint = if attention {
                format!("{awaiting} waiting for input")
            } else if show_unread {
                format!("{unread} unread")
            } else if target && running > 0 {
                format!("{running} running")
            } else {
                String::new()
            };
            div()
                .id(id)
                .role(gpui::Role::Button)
                .aria_label(label)
                .aria_toggled(if selected {
                    gpui::Toggled::True
                } else {
                    gpui::Toggled::False
                })
                .focusable()
                .tab_stop(true)
                .focus_visible(|d| d.shadow(super::controls::settings_focus_outline(t)))
                .flex_1()
                .min_w_0()
                .h(zpx(24.))
                .rounded(zpx(5.))
                .flex()
                .items_center()
                .justify_center()
                .gap(zpx(5.))
                .cursor_pointer()
                .hover_fade_when(
                    !selected && self.sidebar_history.slide.is_none(),
                    c(t.hover),
                    None,
                )
                .active(|d| d.opacity(crate::style::PRESS_OPACITY))
                .text_size(zpx(12.))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(sidebar_meta_color(t).blend(c(t.text).opacity(if target {
                    position
                } else {
                    1. - position
                })))
                .when(!compact, |d| d.child(icon.el(zpx(13.))))
                .child(label)
                .when(!hint.is_empty(), |d| {
                    d.aria_description(hint).child(
                        div()
                            .size(zpx(5.5))
                            .flex_none()
                            .rounded_full()
                            .bg(c(if attention {
                                t.warning
                            } else if show_unread {
                                t.accent
                            } else {
                                t.text_faint
                            })),
                    )
                })
                .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                    this.switch_sidebar(target, !event.is_keyboard(), cx)
                }))
        };
        div().flex_none().px(zpx(10.)).pb(zpx(8.)).child(
            div()
                .id("sidebar-modes")
                .role(gpui::Role::Group)
                .aria_label("Conversations")
                .rounded(zpx(7.))
                .bg(c(t.hover))
                .border_1()
                .border_color(c(t.border).opacity(0.4))
                .p(zpx(2.))
                .child(
                    div()
                        .relative()
                        .w_full()
                        .flex()
                        .child(
                            div()
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .left(gpui::relative(position * 0.5))
                                .w(gpui::relative(0.5))
                                .rounded(zpx(5.))
                                .bg(c(t.selected)),
                        )
                        .child(segment(
                            "sidebar-chats-btn",
                            "Chats",
                            Icon::SidebarChats,
                            false,
                        ))
                        .child(segment("sidebar-bots-btn", "Team", Icon::SidebarTeam, true)),
                ),
        )
    }

    // Both the docked sidebar and the collapsed peek share the same destinations.
    // F3: zero bottom footer — Automations/Skills/MCP scroll at the top of chat-list,
    // Settings lives in the titlebar (or slim peek header when hovering collapsed toggle).
    fn render_sidebar_body(
        &mut self,
        peek: bool,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let team = self.team_sidebar_active();
        let now = Instant::now();
        let reduced = self.reduced();
        let slide = self.sidebar_history.slide.filter(|slide| {
            !reduced
                && slide.team == team
                && now.duration_since(slide.started) < crate::motion::TAB_SWITCH
        });
        self.sidebar_history.slide = slide;
        let position = slide.map_or(f32::from(team), |slide| slide.position(now));
        let list_opacity = slide.map_or(1., |slide| {
            let t =
                now.duration_since(slide.started).as_secs_f32() / crate::motion::FAST.as_secs_f32();
            0.72 + 0.28 * crate::motion::ease_out_strong(t)
        });
        let list = if team {
            self.render_team_sidebar(t, cx)
        } else {
            self.render_chat_list(t, cx).into_any_element()
        };
        let has_query = if team {
            !self.bots_filter.read(cx).value().is_empty()
        } else {
            !self.chats_filter.read(cx).value().is_empty()
        };
        let show_search = self.sidebar_search_open || has_query;
        let search = SearchFrame::sample(
            &mut self.sidebar_history.search_motion, show_search, reduced, now,
        );
        if !search.mounted {
            self.sidebar_history.search_exit_text = None;
        }
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .when(peek && (slide.is_some() || search.animating), |d| {
                d.child(
                    gpui::canvas(
                        |_, _, _| (),
                        |_, _, window, _| window.request_animation_frame(),
                    )
                    .absolute()
                    .size(px(0.)),
                )
            })
            .when(peek, |d| {
                d.child(
                    div()
                        .flex_none()
                        .h(zpx(32.))
                        .px(zpx(10.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_end()
                        .gap(zpx(2.))
                        .child(self.render_sidebar_header_actions(team, t, cx)),
                )
            })
            .child(self.render_sidebar_modes(team, position, t, cx))
            .when(search.mounted, |d| {
                d.child(self.render_sidebar_search(team, search.live, search.amount, t, cx))
            })
            .when(!team, |d| d.children(self.render_rename_prompt(t, cx)))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .opacity(list_opacity)
                    .child(list),
            )
            .when(!team, |d| d.children(self.render_selection_bar(t, cx)))
            // Only mounts while downloading/verifying/ready/installing; 0px at rest!
            .children(self.render_sidebar_update(t, cx).map(|card| {
                div()
                    .flex_none()
                    .px(zpx(10.))
                    .pt(zpx(4.))
                    .pb(zpx(4.))
                    .child(card)
            }))
    }

    fn render_sidebar_header_actions(
        &self,
        team: bool,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let has_query = if team {
            !self.bots_filter.read(cx).value().is_empty()
        } else {
            !self.chats_filter.read(cx).value().is_empty()
        };
        let search_active = self.sidebar_search_open || has_query;
        let settings_active = self.settings_surface.is_open();
        let search_tip = if team {
            "Search teammates"
        } else {
            "Search chats"
        };
        let create_tip = if team { "Add teammate" } else { "New chat (⌘N)" };
        let settings_tip = "Settings (⌘,)";

        let icon_btn = |id: &'static str, icon: Icon, active: bool, tip: &'static str| {
            div()
                .id(id)
                .role(gpui::Role::Button)
                .aria_label(tip)
                .focusable()
                .tab_stop(true)
                .focus_visible(|s| s.shadow(super::controls::settings_focus_outline(t)))
                .size(zpx(24.))
                .flex_none()
                .rounded(zpx(5.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_color(if active {
                    c(t.text)
                } else {
                    sidebar_meta_color(t)
                })
                .when(active, |d| d.bg(c(t.selected)))
                .hover(|s| s.text_color(c(t.text)))
                .hover_fade_when(!active, c(t.hover), Some(c(t.selected)))
                .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                .keel_tooltip(move |_, cx| {
                    cx.new(|_| super::tooltip::Tip::new(tip, t)).into()
                })
                .child(icon.el(zpx(14.)))
        };

        div()
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(zpx(2.))
            .child(
                icon_btn("sidebar-search-btn", Icon::Search, search_active, search_tip)
                    .track_focus(&self.sidebar_search_trigger)
                    .aria_expanded(search_active)
                    .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                        this.set_sidebar_search(
                            !search_active, team, event.is_keyboard(), window, cx,
                        );
                        if search_active {
                            this.chats_filter.update(cx, |s, cx| s.set_value("", window, cx));
                            this.bots_filter.update(cx, |s, cx| s.set_value("", window, cx));
                        }
                    })),
            )
            .child(
                icon_btn(
                    if team {
                        "bots-new-btn"
                    } else {
                        "sidebar-new-chat-btn"
                    },
                    if team { Icon::Plus } else { Icon::NavNewChat },
                    false,
                    create_tip,
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    if team {
                        this.show_teammate_starters(cx);
                    } else {
                        this.start_new_chat(cx);
                        this.composer.update(cx, |s, cx| s.focus(window, cx));
                    }
                })),
            )
            .child(
                icon_btn(
                    "sidebar-settings-btn",
                    Icon::NavSettings,
                    settings_active,
                    settings_tip,
                )
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.toggle_settings(cx);
                })),
            )
    }

    fn set_sidebar_search(
        &mut self,
        open: bool,
        team: bool,
        keyboard: bool,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        let input = if team { &self.bots_filter } else { &self.chats_filter };
        let snap = keyboard || self.reduced();
        let value = input.read(cx).value();
        self.sidebar_history.search_exit_text =
            (!open && !snap && !value.is_empty()).then(|| value.to_string());
        self.sidebar_search_open = open;
        self.sidebar_history.search_motion.set(open, Instant::now(), snap);
        if open {
            // Typing belongs to the input from the very first frame.
            input.update(cx, |s, cx| s.focus(window, cx));
        } else {
            // Dismissal returns focus before the visual tail plays.
            window.focus(&self.sidebar_search_trigger, cx);
        }
        cx.notify();
    }

    fn render_sidebar_search(
        &self,
        team: bool,
        live: bool,
        amount: f32,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let input = if team {
            &self.bots_filter
        } else {
            &self.chats_filter
        };
        let has_query = !input.read(cx).value().is_empty();
        const FIELD_H: f32 = 28.;
        const GAP: f32 = 8.;
        let search = div()
            .relative()
            .top(zpx(-2. * (1. - amount)))
            .opacity(amount)
            .w_full()
            .h(zpx(FIELD_H))
            .flex_none()
            .px(zpx(8.))
            .flex()
            .flex_row()
            .items_center()
            .gap(zpx(6.))
            .rounded(zpx(7.))
            .bg(c(t.input))
            .border_1()
            .border_color(c(t.border).opacity(0.65))
            .t_small()
            .text_color(c(t.text_muted))
            .child(Icon::Search.el(zpx(12.5)).text_color(sidebar_meta_color(t)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .map(|d| {
                        if live {
                            d.child(input.clone().into_any_element())
                        } else {
                            let label = self.sidebar_history.search_exit_text.as_deref().unwrap_or(
                                if team { "Search teammates" } else { "Search chats" },
                            );
                            d.truncate().child(label.to_owned())
                        }
                    }),
            )
            .child(
                div()
                    .size(zpx(18.))
                    .flex_none()
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(sidebar_meta_color(t))
                    .child(Icon::Close.sized(crate::icons::IconSize::Xs))
                    .map(|d| {
                        if !live {
                            return d.into_any_element();
                        }
                        d.id("sidebar-search-clear-btn")
                            .role(gpui::Role::Button)
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(|s| s.shadow(super::controls::settings_focus_outline(t)))
                            .aria_label(if has_query { "Clear search" } else { "Close search" })
                            .cursor_pointer()
                            .hover(|s| s.text_color(c(t.text)))
                            .hover_fade(c(t.hover), None)
                            .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                                if has_query {
                                    let input = if team { &this.bots_filter } else { &this.chats_filter };
                                    input.update(cx, |s, cx| {
                                        s.set_value("", window, cx);
                                        s.focus(window, cx);
                                    });
                                    cx.notify();
                                } else {
                                    this.set_sidebar_search(false, team, event.is_keyboard(), window, cx);
                                }
                            }))
                            .into_any_element()
                    }),
            );

        // Reveal a full-sized, top-anchored field; never squash its text.
        // The list below moves by the same amount, including the bottom gap.
        div()
            .flex_none()
            .h(zpx((FIELD_H + GAP) * amount))
            .overflow_hidden()
            .px(zpx(10.))
            .child(search)
    }

    fn render_top_nav_row(
        &self,
        id: &'static str,
        icon: Icon,
        label: &'static str,
        active: bool,
        badge: usize,
        kind: TopNavKind,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let row_fg = if active {
            c(t.text)
        } else {
            sidebar_row_color(t)
        };
        let icon_fg = if active {
            c(t.text)
        } else {
            sidebar_meta_color(t)
        };
        div()
            .id(id)
            .role(gpui::Role::Button)
            .aria_label(label)
            .focusable()
            .tab_stop(true)
            .focus_visible(|d| d.shadow(super::controls::settings_focus_outline(t)))
            .hover_probe(id)
            .flex_none()
            .h(zpx(NAV_TOP_ROW_H))
            .px(zpx(8.))
            .rounded(zpx(7.))
            .flex()
            .flex_row()
            .items_center()
            .gap(zpx(8.))
            .cursor_pointer()
            .text_size(zpx(13.))
            .line_height(zpx(18.))
            .font_weight(if active {
                gpui::FontWeight::MEDIUM
            } else {
                gpui::FontWeight::NORMAL
            })
            .when(active, |d| d.bg(c(t.selected)))
            .hover_fade_when(!active, c(t.hover), Some(c(t.selected)))
            .active(|s| s.opacity(crate::style::PRESS_OPACITY))
            .child(
                div()
                    .size(zpx(14.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(hover_nav_icon(
                        ElementId::Name(format!("{id}-icon").into()),
                        id,
                        icon,
                        zpx(14.),
                        icon_fg,
                        c(t.text),
                        active,
                    )),
            )
            .child(hover_nudge(
                ElementId::Name(format!("{id}-label").into()),
                id,
                row_fg,
                c(t.text),
                0.,
                active,
                div().flex_1().child(label),
            ))
            .when(badge > 0, |d| {
                d.aria_description(format!("{badge} unread automations"))
                    .child(
                        div()
                            .flex_none()
                            .px(zpx(5.5))
                            .h(zpx(16.))
                            .rounded_full()
                            .bg(c(t.accent).opacity(0.16))
                            .flex()
                            .items_center()
                            .t_caption()
                            .tabular_figures()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(c(t.accent))
                            .child(badge.to_string()),
                    )
            })
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                use super::main_route::MainPage;
                let same = matches!(
                    (kind, this.main_page()),
                    (TopNavKind::Automations, MainPage::Automations)
                        | (TopNavKind::Skills, MainPage::Skills)
                        | (TopNavKind::Mcp, MainPage::Mcp)
                ) && !this.settings_surface.is_open();
                if same {
                    this.close_pages();
                    cx.notify();
                } else {
                    match kind {
                        TopNavKind::Automations => this.open_automations_page(cx),
                        TopNavKind::Skills => this.open_skills(cx),
                        TopNavKind::Mcp => this.open_mcp_page(cx),
                    }
                }
            }))
    }

    /// Top row: room for traffic lights, persistent collapse toggle, drag gap,
    /// and right-aligned Search / New Chat / Settings icon buttons.
    fn render_sidebar_titlebar(&mut self, t: Tokens, cx: &mut Context<Self>) -> impl IntoElement {
        let team = self.team_sidebar_active();
        div()
            .h(HEADER_HEIGHT)
            .flex_none()
            .pl(self.traffic_lights_inset() + zpx(36.))
            .pr(zpx(6.))
            .flex()
            .flex_row()
            .items_center()
            .child(drag_region("sidebar-drag"))
            .child(self.render_sidebar_header_actions(team, t, cx))
    }

    /// A thin grab strip on the right edge; the drag itself is tracked on the root.
    fn render_resize_handle(&mut self, t: Tokens, cx: &mut Context<Self>) -> impl IntoElement {
        let active = self.resizing_sidebar;
        div()
            .id("sidebar-resize-handle")
            .absolute()
            .top_0()
            .bottom_0()
            .right(zpx(-3.))
            .w(zpx(6.))
            .cursor_col_resize()
            .flex()
            .justify_center()
            .child(
                div()
                    .w(zpx(2.))
                    .h_full()
                    .when(active, |d| d.bg(c(t.accent)))
                    .when(!active, |d| d.hover(|s| s.bg(c(t.border)))),
            )
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, event: &gpui::MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    if event.click_count >= 2 {
                        // Double-click resets the width.
                        this.state.ui_settings.sidebar_width = None;
                        this.state.save_settings();
                    } else {
                        this.resizing_sidebar = true;
                    }
                    cx.notify();
                }),
            )
    }

    pub(super) fn animate_sidebar_fold(&mut self, key: String, open: bool) {
        if let Some(motion) = retarget_fold(self.sidebar_folds.remove(&key), open, self.reduced()) {
            self.sidebar_folds.insert(key, motion);
        }
    }

    pub(super) fn render_fold_chevron(&self, key: &str, collapsed: bool) -> AnyElement {
        let fraction = self
            .sidebar_folds
            .get(key)
            .filter(|m| !self.reduced() && m.opening() != collapsed)
            .map_or(if collapsed { 0. } else { 1. }, |m| {
                m.chevron(Instant::now())
            });
        Icon::ChevronDown
            .el(zpx(12.))
            .with_transformation(gpui::Transformation::rotate(gpui::radians(
                crate::motion::chevron_radians(fraction),
            )))
            .into_any_element()
    }

    pub(super) fn toggle_section_fold(&mut self, section: &str, cx: &mut Context<Self>) {
        self.animate_sidebar_fold(
            format!("sec:{section}"),
            self.state.is_section_collapsed(section),
        );
        self.state.toggle_section_collapsed(section);
        cx.notify();
    }

    /// Unified "+" menu on the Spaces header: New project or Add folder.
    fn render_spaces_plus_menu(
        &mut self,
        leaving: Option<u64>,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let items: Vec<AnyElement> = vec![
            menu_action("spaces-plus-project", Icon::ProjectLayers.el(zpx(14.)), false, t)
                .child("New project…")
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.sidebar_plus_menu = false;
                    this.open_project_modal(window, cx);
                }))
                .into_any_element(),
            menu_action("spaces-plus-folder", Icon::Folder.el(zpx(14.)), false, t)
                .child("Add folder…")
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.sidebar_plus_menu = false;
                    this.pick_folder_for_new_chat(cx);
                }))
                .into_any_element(),
        ];
        let dismiss = cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
            this.note_menu_dismissed("spaces-plus-menu");
            this.sidebar_plus_menu = false;
            cx.notify();
        });
        sidebar_menu(
            "spaces-plus-menu",
            t,
            176.,
            leaving,
            self.reduced(),
            dismiss,
            items,
        )
    }

    /// Unified "Spaces" heading over both Projects and Folders, with a `+` menu
    /// and overflow display menu; or a back chip when focused on one space.
    fn render_sidebar_header(
        &mut self,
        gap: f32,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let focused = self.state.space_filter.is_some();
        let collapsed = !focused && self.state.is_section_collapsed("spaces");
        let chevron = self.render_fold_chevron("sec:spaces", collapsed);
        let any_menu = self.sidebar_plus_menu || self.state.show_overflow_menu;
        div()
            .id("spaces-header-wrap")
            .flex_none()
            .pt(zpx(gap))
            .child(
                div()
                    .id("spaces-header-group")
                    .when(!focused, |d| {
                        d.role(gpui::Role::Button)
                            .aria_label("Spaces")
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(|s| s.shadow(super::controls::settings_focus_outline(t)))
                            .aria_expanded(!collapsed)
                    })
                    .hover_probe("spaces-header")
                    .group("spaces-header")
                    .h(zpx(SECTION_HEADER_HEIGHT))
                    .px(zpx(8.))
                    .rounded(zpx(7.))
                    .when(!focused, |d| {
                        d.cursor_pointer()
                            .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.toggle_section_fold("spaces", cx);
                            }))
                    })
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .when(!focused, |d| {
                        d.child(section_title("Spaces", chevron, Some("spaces-header"), t))
                    })
                    .when(focused, |d| {
                        d.child(
                            div()
                                .id("unfocus-space-btn")
                                .px_1p5()
                                .py_0p5()
                                .rounded(crate::style::r_sm())
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_1()
                                .cursor_pointer()
                                .t_small()
                                .text_color(sidebar_space_color(t))
                                .hover(|s| s.text_color(c(t.text)))
                                .hover_fade(c(t.hover), None)
                                .child(Icon::ChevronDown.el(zpx(12.)).with_transformation(
                                    gpui::Transformation::rotate(gpui::percentage(0.25)),
                                ))
                                .child("All spaces")
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.state.space_filter = None;
                                    cx.notify();
                                })),
                        )
                    })
                    .child(reveal_on_hover(
                        "spaces-overflow-reveal",
                        "spaces-header",
                        if any_menu { 1. } else { 0. },
                        1.,
                        div()
                            .relative()
                            .flex()
                            .flex_row()
                            .items_center()
                            .when(!focused, |d| {
                                d.child(
                                    div()
                                        .relative()
                                        .child(
                                            header_button(
                                                "spaces-plus-btn".into(),
                                                Icon::Plus,
                                                t,
                                            )
                                            .on_click(cx.listener(
                                                |this, _: &ClickEvent, _, cx| {
                                                    cx.stop_propagation();
                                                    if this.menu_just_dismissed("spaces-plus-menu")
                                                    {
                                                        return;
                                                    }
                                                    this.sidebar_plus_menu =
                                                        !this.sidebar_plus_menu;
                                                    this.state.show_overflow_menu = false;
                                                    this.state.space_menu = None;
                                                    cx.notify();
                                                },
                                            )),
                                        )
                                        .children(
                                            self.menu_phase(
                                                "spaces-plus-menu",
                                                self.sidebar_plus_menu,
                                                cx,
                                            )
                                            .map(|leaving| {
                                                self.render_spaces_plus_menu(leaving, t, cx)
                                            }),
                                        ),
                                )
                            })
                            .child(
                                header_button("overflow-btn".into(), Icon::Ellipsis, t).on_click(
                                    cx.listener(|this, _: &ClickEvent, _, cx| {
                                        cx.stop_propagation();
                                        if this.menu_just_dismissed("overflow-menu") {
                                            return;
                                        }
                                        this.state.show_overflow_menu =
                                            !this.state.show_overflow_menu;
                                        this.sidebar_plus_menu = false;
                                        this.state.space_menu = None;
                                        cx.notify();
                                    }),
                                ),
                            )
                            .children(
                                self.menu_phase("overflow-menu", self.state.show_overflow_menu, cx)
                                    .map(|leaving| self.render_overflow_menu(leaving, t, cx)),
                            ),
                    )),
            )
    }

    /// A space header's ⋯: new chat here, focus, rename, delete.
    fn render_space_menu(
        &mut self,
        space_id: String,
        leaving: Option<u64>,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let focused = self.state.space_filter.is_some();
        let (new_id, focus_id, ren, del) = (
            space_id.clone(),
            space_id.clone(),
            space_id.clone(),
            space_id,
        );
        let items: Vec<AnyElement> = vec![
            menu_action("space-new-chat", Icon::Plus.el(zpx(14.)), false, t)
                .child("New chat")
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.state.space_menu = None;
                    this.new_chat_in_space(new_id.clone(), cx);
                }))
                .into_any_element(),
            menu_action(
                "space-focus",
                if focused {
                    Icon::EyeOff.el(zpx(14.))
                } else {
                    Icon::Eye.el(zpx(14.))
                },
                false,
                t,
            )
            .child(if focused {
                "Show all spaces"
            } else {
                "Show only this space"
            })
            .when(!focused, |d| d.child(menu_hint("⌥-click", t)))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.state.space_menu = None;
                this.state.new_chat_no_project = false;
                this.state.space_filter = if focused {
                    None
                } else {
                    Some(focus_id.clone())
                };
                cx.notify();
            }))
            .into_any_element(),
            menu_separator(t).into_any_element(),
            menu_action("rename-space-action", Icon::FilePen.el(zpx(14.)), false, t)
                .child("Rename")
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.start_rename(ren.clone(), window, cx);
                }))
                .into_any_element(),
            menu_action("delete-space-action", Icon::Trash.el(zpx(14.)), true, t)
                .child("Delete")
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.state.space_menu = None;
                    this.ask_delete_space(del.clone(), cx);
                }))
                .into_any_element(),
        ];
        let dismiss = cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
            this.note_menu_dismissed("space-menu");
            this.state.space_menu = None;
            cx.notify();
        });
        sidebar_menu_at(
            "space-menu",
            t,
            220.,
            46.,
            0.,
            leaving,
            self.reduced(),
            dismiss,
            items,
        )
    }

    /// The new-chat screen, set to start in `space_id`.
    fn new_chat_in_space(&mut self, space_id: String, cx: &mut Context<Self>) {
        self.projects.picked = None;
        if self
            .state
            .spaces
            .get(&space_id)
            .is_some_and(|s| self.state.is_scratch_space(s))
        {
            self.use_no_project_for_new_chat(cx);
        } else {
            self.state.new_chat_no_project = false;
            self.state.new_chat_space = Some(space_id);
        }
        self.create_new_session(None, None, cx);
    }

    fn render_overflow_menu(
        &mut self,
        leaving: Option<u64>,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let in_select = self.select_mode || !self.selected_chats.is_empty();
        let proj_select = self.project_select_mode;
        let compact = self.sidebar_compact;
        let mut items: Vec<AnyElement> = vec![
            menu_action("sidebar-density-compact", Icon::List.el(zpx(14.)), false, t)
                .child(div().flex_1().child("Compact rows"))
                .when(compact, |d| d.child(Icon::Check.el(zpx(13.))))
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.state.show_overflow_menu = false;
                    this.sidebar_compact = true;
                    this.row_order.clear();
                    cx.notify();
                }))
                .into_any_element(),
            menu_action("sidebar-density-detailed", Icon::ListTree.el(zpx(14.)), false, t)
                .child(div().flex_1().child("Detailed rows"))
                .when(!compact, |d| d.child(Icon::Check.el(zpx(13.))))
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.state.show_overflow_menu = false;
                    this.sidebar_compact = false;
                    this.row_order.clear();
                    cx.notify();
                }))
                .into_any_element(),
            menu_separator(t).into_any_element(),
            menu_action("select-sessions", Icon::ListChecks.el(zpx(14.)), false, t)
                .child(if in_select {
                    "Exit selection"
                } else {
                    "Select chats"
                })
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.state.show_overflow_menu = false;
                    if this.select_mode || !this.selected_chats.is_empty() {
                        this.exit_select_mode(cx);
                    } else {
                        this.enter_select_mode(cx);
                    }
                }))
                .into_any_element(),
        ];
        if !self.projects.store.projects.is_empty() {
            items.push(
                menu_action("projects-menu-delete", Icon::Trash.el(zpx(14.)), true, t)
                    .child(if proj_select {
                        "Exit project selection"
                    } else {
                        "Delete projects"
                    })
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.state.show_overflow_menu = false;
                        if this.project_select_mode {
                            this.exit_project_select_mode(cx);
                        } else {
                            this.enter_project_select_mode(cx);
                        }
                    }))
                    .into_any_element(),
            );
        }
        if let Some(chat_id) = self.state.active_tab.clone() {
            items.push(menu_separator(t).into_any_element());
            items.push(
                menu_action("archive-active-chat", Icon::Archive.el(zpx(14.)), false, t)
                    .child("Archive this chat")
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.state.show_overflow_menu = false;
                        this.archive_chat(chat_id.clone(), cx);
                    }))
                    .into_any_element(),
            );
        }

        let dismiss = cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
            this.note_menu_dismissed("overflow-menu");
            this.state.show_overflow_menu = false;
            cx.notify();
        });
        sidebar_menu(
            "overflow-menu",
            t,
            196.,
            leaving,
            self.reduced(),
            dismiss,
            items,
        )
    }

    fn render_rename_prompt(
        &mut self,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let (_, current) = self.state.renaming_space.clone()?;
        Some(
            inline_card(t, t.border)
                .child(
                    div()
                        .t_small()
                        .text_color(c(t.text_muted))
                        .child(format!("Rename “{current}”")),
                )
                .child(
                    div()
                        .px_2()
                        .py_1()
                        .rounded(crate::style::r_sm())
                        .bg(c(t.input))
                        .border_1()
                        .border_color(c(t.focus))
                        .t_body()
                        .child(self.rename_input.clone()),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .justify_end()
                        .gap_1()
                        .child(
                            text_button("cancel-rename-btn", "Cancel", t).on_click(cx.listener(
                                |this, _: &ClickEvent, _, cx| {
                                    this.state.renaming_space = None;
                                    cx.notify();
                                },
                            )),
                        )
                        .child(
                            filled_button("confirm-rename-btn", "Save", t.accent, t).on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| this.save_rename(cx)),
                            ),
                        ),
                ),
        )
    }

    pub(super) fn render_delete_prompt_card(
        &mut self,
        t: Tokens,
        space_id: String,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Stateful<gpui::Div>> {
        let name = self
            .state
            .spaces
            .get(&space_id)
            .map(|s| s.name.clone())
            .unwrap_or_default();
        Some(
            div()
                .id("delete-space-card")
                .w(zpx(360.))
                .max_w(gpui::relative(0.9))
                .p_4()
                .rounded(crate::style::r_lg())
                .bg(c(t.surface))
                .border_1()
                .border_color(c(t.border))
                .floating_surface(t)
                .shadow(crate::style::elevation_modal(t))
                .flex()
                .flex_col()
                .gap_3()
                .on_click(|_: &ClickEvent, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .t_title()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(format!("Delete “{name}”?")),
                )
                .child(
                    div()
                        .t_small()
                        .text_color(c(t.text_muted))
                        .child("Its chats are removed. Files on disk stay."),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .justify_end()
                        .gap_1()
                        .child(
                            text_button("cancel-delete-space-btn", "Cancel", t).on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.dismiss_delete_space(cx)
                                }),
                            ),
                        )
                        .child(
                            filled_button("confirm-delete-space-btn", "Delete", t.danger, t)
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.delete_space(space_id.clone(), cx)
                                })),
                        ),
                ),
        )
    }

    /// While chats or projects are selected: how many, Clear, Done, Delete.
    fn render_selection_bar(&mut self, t: Tokens, cx: &mut Context<Self>) -> Option<AnyElement> {
        let is_proj = self.project_select_mode || !self.selected_projects.is_empty();
        let is_chat = self.select_mode || !self.selected_chats.is_empty();
        if !is_proj && !is_chat {
            return None;
        }
        let leaving = if is_proj {
            self.project_select_leaving.is_some()
        } else {
            self.select_leaving.is_some()
        };
        let count = if is_proj {
            self.selected_projects.len()
        } else {
            self.selected_chats.len()
        };
        let bar_n = if is_proj {
            self.project_select_mode_gen as usize
        } else {
            self.select_mode_gen as usize
        };
        let reduced = self.reduced();
        let bar = div()
            .flex_none()
            .mx_2()
            .mb_2()
            .pl_2p5()
            .pr_1p5()
            .h(zpx(36.))
            .rounded(crate::style::r_lg())
            .bg(c(t.surface))
            .border_1()
            .border_color(c(t.border))
            .shadow(crate::style::elevation_raised(t))
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .t_caption()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(c(t.text_muted))
                    .child(if count > 0 {
                        format!("{count} selected")
                    } else if is_proj {
                        "Select projects".into()
                    } else {
                        "Select chats".into()
                    }),
            )
            .when(count > 0, |d| {
                d.child(
                    text_button("clear-selection-btn", "Clear", t).on_click(cx.listener(
                        move |this, _: &ClickEvent, _, cx| {
                            if is_proj {
                                this.selected_projects.clear();
                            } else {
                                this.selected_chats.clear();
                                this.select_anchor = None;
                            }
                            cx.notify();
                        },
                    )),
                )
            })
            .child(
                text_button("done-selection-btn", "Done", t).on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        if is_proj {
                            this.exit_project_select_mode(cx);
                        } else {
                            this.exit_select_mode(cx);
                        }
                    },
                )),
            )
            .when(count > 0, |d| {
                d.child(
                    filled_button("delete-selected-btn", "Delete", t.danger, t).on_click(
                        cx.listener(move |this, _: &ClickEvent, _, cx| {
                            if is_proj {
                                this.ask_delete_projects(this.selected_projects.clone(), cx);
                            } else {
                                this.ask_delete_chats(this.selected_chats.clone(), cx);
                            }
                        }),
                    ),
                )
            });
        Some(if leaving {
            let anim_id = if is_proj {
                "proj-selection-bar-out"
            } else {
                "selection-bar-out"
            };
            crate::motion::dismiss(bar, (anim_id, bar_n), reduced)
        } else {
            let anim_id = if is_proj {
                "proj-selection-bar"
            } else {
                "selection-bar"
            };
            crate::motion::appear(bar, (anim_id, bar_n), crate::motion::BASE, 10., reduced)
                .into_any_element()
        })
    }

    /// Include folded and capped rows without changing the user's folds.
    pub(super) fn matching_chats(
        &self,
        query: &str,
    ) -> Vec<(AttentionChat, keel_proto::DisplayStatus)> {
        self.state
            .visible_chats(AppState::now_ms())
            .into_iter()
            .filter(|(chat, _)| {
                !self.bots.store.is_bot_chat(&chat.id)
                    && self.state.chats.get(&chat.id).is_some_and(|record| {
                        record.title.to_lowercase().contains(query)
                            || record.last_message_preview.to_lowercase().contains(query)
                            || self
                                .state
                                .spaces
                                .get(&chat.space_id)
                                .is_some_and(|space| space.name.to_lowercase().contains(query))
                    })
            })
            .collect()
    }

    fn render_chat_list(&mut self, t: Tokens, cx: &mut Context<Self>) -> impl IntoElement {
        let now = AppState::now_ms();
        let query = self.chats_filter.read(cx).value().trim().to_lowercase();
        let searching = !query.is_empty();
        let sections = if searching {
            Vec::new()
        } else {
            self.state
                .sidebar_sections_skipping(now, &self.linked_chat_ids())
        };
        let empty = !searching
            && sections.iter().all(|s| s.total == 0)
            && self
                .projects
                .store
                .projects
                .iter()
                .all(|p| self.project_chats(&p.id).is_empty());
        let focused = self.state.space_filter.is_some();
        let mut paths: HashMap<&str, Vec<&str>> = HashMap::new();
        for section in &sections {
            if !section.loose
                && let Some(space) = self.state.spaces.get(&section.space_id)
            {
                paths.entry(&section.name).or_default().push(&space.path);
            }
        }
        let hints: HashMap<_, _> = sections
            .iter()
            .filter_map(|section| {
                let peers = paths.get(section.name.as_str()).filter(|v| v.len() > 1)?;
                let space = self.state.spaces.get(&section.space_id)?;
                Some((section.space_id.clone(), folder_hint(&space.path, peers)?))
            })
            .collect();

        // Lay the list out as keyed items with known heights, so a fold or a
        // re-sort can glide everything below from where it was drawn.
        let row_pitch = self.chat_row_pitch();
        let mut items: Vec<(String, f32, SidebarItem)> = Vec::new();

        if !searching && !focused {
            use super::main_route::MainRoute;
            let route = self.main_route();
            let settings_open = self.settings_surface.is_open();
            let auto_unread = self.state.automation_unread_count();
            items.push((
                "nav:automations".into(),
                NAV_TOP_ROW_PITCH,
                SidebarItem::TopNav {
                    id: "sidebar-automations",
                    icon: Icon::NavAutomations,
                    label: "Automations",
                    active: route == MainRoute::Automations && !settings_open,
                    badge: auto_unread,
                    kind: TopNavKind::Automations,
                },
            ));
            items.push((
                "nav:skills".into(),
                NAV_TOP_ROW_PITCH,
                SidebarItem::TopNav {
                    id: "sidebar-skills-btn",
                    icon: Icon::NavSkills,
                    label: "Skills",
                    active: route == MainRoute::Skills && !settings_open,
                    badge: 0,
                    kind: TopNavKind::Skills,
                },
            ));
            items.push((
                "nav:mcp".into(),
                NAV_TOP_ROW_PITCH,
                SidebarItem::TopNav {
                    id: "sidebar-mcp-btn",
                    icon: Icon::NavMcp,
                    label: "MCP",
                    active: route == MainRoute::Mcp && !settings_open,
                    badge: 0,
                    kind: TopNavKind::Mcp,
                },
            ));
            items.push((
                "nav:divider".into(),
                NAV_DIVIDER_PITCH,
                SidebarItem::TopNavDivider,
            ));
        }

        if searching {
            for (chat, status) in self.matching_chats(&query) {
                items.push((
                    chat.id.clone(),
                    row_pitch,
                    SidebarItem::Row(chat, status, false),
                ));
            }
        }

        // Unified "Spaces" section merging Projects (stacked-layers glyph) and Folders.
        let spaces_gap = 0.;
        let spaces_pitch = section_header_pitch(spaces_gap);
        if !searching {
            items.push((
                "h:spaces-header".into(),
                spaces_pitch,
                SidebarItem::SpacesHeader(spaces_gap),
            ));
        }
        let spaces_collapsed = !focused && self.state.is_section_collapsed("spaces");
        let chats_collapsed = !focused && self.state.is_section_collapsed("chats");
        let has_projects = !focused && !searching && !self.projects.store.projects.is_empty();
        if has_projects && !spaces_collapsed {
            for (p_ix, project) in self.projects.store.projects.clone().into_iter().enumerate() {
                let p_id = project.id.clone();
                let open = self.projects.unfolded.contains(&p_id);
                let first = p_ix == 0;
                items.push((
                    format!("p:{p_id}"),
                    SECTION_HEADER_HEIGHT + 1.,
                    SidebarItem::ProjectHeader(project, open, first),
                ));
                if open {
                    let project_chats = self.visible_project_chats(&p_id);
                    if project_chats.is_empty() {
                        items.push((
                            format!("e:project-{p_id}"),
                            EMPTY_ROW_HEIGHT + 1.,
                            SidebarItem::Empty {
                                id: p_id.clone(),
                                nested: true,
                            },
                        ));
                    } else {
                        for (chat, status) in project_chats {
                            items.push((
                                chat.id.clone(),
                                row_pitch,
                                SidebarItem::Row(chat, status, true),
                            ));
                        }
                    }
                }
            }
        }
        let no_spaces =
            !searching && !focused && !has_projects && sections.iter().all(|s| s.loose);
        if no_spaces && !spaces_collapsed {
            items.push((
                "e:spaces".into(),
                EMPTY_ROW_HEIGHT + 1.,
                SidebarItem::NoSpaces,
            ));
        }
        for section in sections {
            let space_id = section.space_id.clone();
            let nested = !section.loose;
            if nested && spaces_collapsed {
                continue;
            }
            let gap = if section.loose {
                major_section_gap(!focused, spaces_collapsed)
            } else {
                0.
            };
            items.push((
                format!("h:{space_id}"),
                if stack_folder_hint(self.state.sidebar_width(), hints.contains_key(&space_id)) {
                    CHAT_ROW_PITCH_DETAILED + gap
                } else {
                    section_header_pitch(gap)
                },
                SidebarItem::Header(section.clone(), gap),
            ));
            if section.loose && chats_collapsed {
                continue;
            }
            for (chat, status) in section.rows {
                items.push((
                    chat.id.clone(),
                    row_pitch,
                    SidebarItem::Row(chat, status, nested),
                ));
            }
            if section.loose && section.total == 0 {
                items.push((
                    format!("e:{space_id}"),
                    EMPTY_ROW_HEIGHT + 1.,
                    SidebarItem::Empty {
                        id: space_id.clone(),
                        nested: false,
                    },
                ));
            }
            let all_shown = !focused
                && self.state.space_show_all.contains(&space_id)
                && section.total > SPACE_ROW_CAP;
            if section.hidden > 0 || all_shown {
                items.push((
                    format!("m:{space_id}"),
                    MORE_ROW_PITCH,
                    SidebarItem::More(space_id, section.hidden, nested),
                ));
            }
        }
        // Shift selection follows exactly the rendered rows, excluding folded sections.
        let order: std::rc::Rc<Vec<String>> = std::rc::Rc::new(
            items
                .iter()
                .filter_map(|(key, _, item)| {
                    matches!(item, SidebarItem::Row(..)).then(|| key.clone())
                })
                .collect(),
        );
        let mut y = 0.;
        let positions: Vec<(String, f32)> = items
            .iter()
            .map(|(key, pitch, _)| {
                let at = y;
                y += pitch;
                (key.clone(), at)
            })
            .collect();
        self.plan_glides(&positions);
        let selecting =
            self.select_mode || !self.selected_chats.is_empty() || self.select_leaving.is_some();
        let select_leaving = self.select_leaving.is_some();
        let select_gen = self.select_mode_gen;
        let exit_gen = self.rows_exit_gen;
        if self.sidebar_toggling() {
            self.row_glide.clear();
            self.row_enter.clear();
        }
        if selecting
            || self
                .sidebar_chat_menu
                .as_ref()
                .is_some_and(|id| !self.row_order.contains_key(id))
        {
            self.sidebar_chat_menu = None;
        }
        let chat_menu_phase =
            self.menu_phase("sidebar-chat-actions", self.sidebar_chat_menu.is_some(), cx);
        if chat_menu_phase.is_none() {
            self.sidebar_chat_menu_last = None;
        }
        let reduced = self.reduced();
        let glide_now = std::time::Instant::now();
        let gliding = !reduced && (!self.row_glide.is_empty() || !self.row_enter.is_empty());
        let mut row_ix = 0;
        let children: Vec<AnyElement> = items
            .into_iter()
            .map(|(key, _, item)| {
                let offset = self.row_glide.get(&key).map_or(0., |&(from, at)| {
                    crate::motion::reorder_offset(
                        from,
                        glide_now.saturating_duration_since(at),
                        reduced,
                    )
                });
                let el = match item {
                    SidebarItem::TopNav {
                        id,
                        icon,
                        label,
                        active,
                        badge,
                        kind,
                    } => self.render_top_nav_row(id, icon, label, active, badge, kind, t, cx),
                    SidebarItem::TopNavDivider => div()
                        .id("nav-divider")
                        .flex_none()
                        .px(zpx(8.))
                        .py(zpx(5.))
                        .child(div().h(zpx(1.)).w_full().bg(c(t.border).opacity(0.45))),
                    SidebarItem::ProjectHeader(project, open, first) => {
                        self.render_project_header(project, open, first, t, cx)
                    }
                    SidebarItem::SpacesHeader(gap) => self.render_sidebar_header(gap, t, cx),
                    SidebarItem::Header(section, gap) => self.render_space_header(
                        hints.get(&section.space_id).cloned(),
                        section,
                        gap,
                        t,
                        cx,
                    ),
                    SidebarItem::More(space_id, hidden, nested) => {
                        self.render_more_row(space_id, hidden, nested, t, cx)
                    }
                    SidebarItem::Empty { id, nested } => {
                        let row = empty_row(
                            format!("space-empty-row-{id}"),
                            "No chats",
                            nested,
                            !nested,
                            t,
                        );
                        if nested {
                            row
                        } else {
                            row.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.new_chat_in_space(id.clone(), cx);
                            }))
                        }
                    }
                    SidebarItem::NoSpaces => empty_row(
                        "spaces-empty-row".into(),
                        "New project or folder",
                        false,
                        true,
                        t,
                    )
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.open_project_modal(window, cx);
                    })),
                    SidebarItem::Row(chat, status, nested) => {
                        let ix = row_ix;
                        row_ix += 1;
                        self.render_chat_row(
                            &chat,
                            status,
                            ix,
                            order.clone(),
                            selecting,
                            select_gen,
                            select_leaving,
                            nested,
                            chat_menu_phase,
                            t,
                            cx,
                        )
                    }
                };
                let el = el.when(offset != 0., |el| el.relative().top(px(offset)));
                if self.rows_exiting.iter().any(|id| id == &key) {
                    crate::motion::vanish(
                        el,
                        ElementId::Name(format!("row-exit-{exit_gen}-{key}").into()),
                        reduced,
                    )
                    .into_any_element()
                } else if let Some(at) = self.row_enter.get(&key) {
                    let fraction = glide_now.saturating_duration_since(*at).as_secs_f32()
                        / crate::motion::BASE.as_secs_f32();
                    el.opacity(crate::motion::ease_out(fraction.min(1.)))
                        .into_any_element()
                } else {
                    el.into_any_element()
                }
            })
            .collect();

        let scroll_y = f32::from(self.chat_list_scroll.offset().y);
        let max_scroll_y = f32::from(self.chat_list_scroll.max_offset().y);
        let show_top_fade = scroll_y < -2.;
        let show_bot_fade = max_scroll_y > 2. && (-scroll_y) < (max_scroll_y - 2.);
        let bg_solid = c(t.sidebar);
        let bg_clear = bg_solid.opacity(0.);
        let scroll_handle = self.chat_list_scroll.clone();

        div()
            .relative()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .id("chat-list")
                    .track_scroll(&self.chat_list_scroll)
                    .size_full()
                    .overflow_y_scroll()
                    .on_scroll(cx.listener(|this, _, _, cx| {
                        this.sidebar_chat_menu = None;
                        this.summary_hover.clear();
                        this.projects.folder_card = None;
                        cx.notify();
                    }))
                    .px(zpx(10.))
                    .pb(zpx(24.))
                    .when(
                        !searching && !has_projects && empty && children.len() <= 5 + usize::from(no_spaces),
                        |d| {
                            d.child(
                                div()
                                    .px_2()
                                    .py_5()
                                    .t_small()
                                    .text_color(sidebar_meta_color(t))
                                    .child("No chats yet. Start typing or press ⌘N."),
                            )
                        },
                    )
                    .when(searching && children.is_empty(), |d| {
                        d.child(
                            div()
                                .px_2()
                                .py_6()
                                .t_small()
                                .text_color(sidebar_meta_color(t))
                                .child("No chats found"),
                        )
                    })
                    .child(
                        div()
                            .relative()
                            .flex()
                            .flex_col()
                            .gap_px()
                            .children(children),
                    )
                    .when(gliding && self.state.ui_settings.sidebar_collapsed, |d| {
                        d.child(
                            gpui::canvas(
                                |_, _, _| (),
                                |_, _, window, _| window.request_animation_frame(),
                            )
                            .absolute()
                            .top_0()
                            .left_0()
                            .size(px(0.)),
                        )
                    }),
            )
            // Dynamic scroll-edge fade masks (Apple HIG style)
            .when(show_top_fade, |d| {
                d.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .h(zpx(18.))
                        .bg(gpui::linear_gradient(
                            180.,
                            gpui::linear_color_stop(bg_solid, 0.),
                            gpui::linear_color_stop(bg_clear, 1.),
                        )),
                )
            })
            .when(show_bot_fade, |d| {
                d.child(
                    div()
                        .absolute()
                        .bottom_0()
                        .left_0()
                        .right_0()
                        .h(zpx(30.))
                        .bg(gpui::linear_gradient(
                            0.,
                            gpui::linear_color_stop(bg_solid, 0.),
                            gpui::linear_color_stop(bg_clear, 1.),
                        )),
                )
            })
            .child(
                gpui_base::Scrollbar::vertical(&scroll_handle)
                    .id("chat-list-scrollbar")
                    .mode(gpui_base::ScrollbarMode::Scrolling),
            )
    }

    /// A space's header: chevron, name, and an urgent mark when folded and
    /// the marked row is not already listed. Click folds; ⌥-click shows only
    /// this space. `+` and `⋯` appear on hover.
    fn render_space_header(
        &mut self,
        hint: Option<String>,
        section: SpaceSection,
        gap: f32,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let focused = self.state.space_filter.is_some();
        let reduced = self.reduced();
        let SpaceSection {
            space_id,
            name,
            urgent,
            collapsed,
            loose,
            rows,
            ..
        } = section;
        let show_mark = header_shows_status(urgent, rows.iter().map(|(_, status)| *status));

        if loose {
            let chats_collapsed = !focused && self.state.is_section_collapsed("chats");
            let chats_chevron = self.render_fold_chevron("sec:chats", chats_collapsed);
            return div()
                .id(ElementId::Name(format!("space-header-{space_id}").into()))
                .flex_none()
                .pt(zpx(gap))
                .child(
                    div()
                        .id("chats-header-group")
                        .when(!focused, |d| {
                            d.role(gpui::Role::Button)
                                .aria_label("Chats")
                                .focusable()
                                .tab_stop(true)
                                .focus_visible(|s| {
                                    s.shadow(super::controls::settings_focus_outline(t))
                                })
                                .aria_expanded(!chats_collapsed)
                        })
                        .hover_probe("chats-header")
                        .group("chats-header")
                        .h(zpx(SECTION_HEADER_HEIGHT))
                        .px(zpx(8.))
                        .rounded(zpx(8.))
                        .when(!focused, |d| {
                            d.cursor_pointer()
                                .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.toggle_section_fold("chats", cx);
                                }))
                        })
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(section_title(
                            "Chats",
                            chats_chevron,
                            (!focused).then_some("chats-header"),
                            t,
                        )),
                );
        }

        let stacked = stack_folder_hint(self.state.sidebar_width(), hint.is_some());
        let group = format!("space-h-{space_id}");
        let menu_open = self.state.space_menu.as_deref() == Some(&space_id);
        let chevron = self.render_fold_chevron(&space_id, collapsed);
        let (toggle_id, new_id, menu_id) = (space_id.clone(), space_id.clone(), space_id.clone());
        div()
            .id(ElementId::Name(format!("space-header-{space_id}").into()))
            .flex_none()
            .pt(zpx(gap))
            .child(
                div()
                    .id(ElementId::Name(group.clone().into()))
                    .hover_probe(group.clone())
                    .group(group.clone())
                    .h(zpx(if stacked {
                        CHAT_ROW_PITCH_DETAILED - 1.
                    } else {
                        SECTION_HEADER_HEIGHT
                    }))
                    .px(zpx(8.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(6.))
                    .rounded(zpx(7.))
                    .when(!focused, |d| {
                        let label = match &hint {
                            Some(h) => format!("{h} ({name})"),
                            None => name.clone(),
                        };
                        d.role(gpui::Role::Button)
                            .aria_label(label)
                            .aria_expanded(!collapsed)
                            .when_some(self.state.spaces.get(&space_id), |d, space| {
                                d.aria_description(space.path.clone())
                            })
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(|s| s.shadow(super::controls::settings_focus_outline(t)))
                            .cursor_pointer()
                            .hover_fade(c(t.hover), None)
                    })
                    .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                        if this.state.space_filter.is_some() {
                            return;
                        }
                        if event.modifiers().alt {
                            this.state.new_chat_no_project = false;
                            this.state.space_filter = Some(toggle_id.clone());
                        } else {
                            this.animate_sidebar_fold(toggle_id.clone(), collapsed);
                            this.state.toggle_space_collapsed(&toggle_id);
                        }
                        cx.notify();
                    }))
                    .child(
                        div()
                            .size(zpx(14.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(sidebar_meta_color(t))
                            .when(!focused, |d| d.child(chevron)),
                    )
                    .child(
                        div()
                            .size(zpx(14.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(sidebar_meta_color(t).opacity(0.8))
                            .child(Icon::Folder.el(zpx(13.))),
                    )
                    .child({
                        // Disambiguate same-named folders (e.g. `.../keel-desktop/workspace`)
                        // by putting the unique parent hint FIRST and the repeated name muted.
                        let wide_hint = px(self.state.sidebar_width()) >= zpx(340.);
                        let (primary, secondary) = match hint {
                            Some(h) => (h, wide_hint.then(|| name.clone())),
                            None => (name.clone(), None),
                        };
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .when(stacked, |d| d.flex_col())
                            .when(!stacked, |d| d.flex_row().items_baseline().gap(zpx(5.)))
                            .child(
                                div()
                                    .min_w_0()
                                    .when(!stacked, |d| {
                                        if secondary.is_some() {
                                            d.flex_initial()
                                        } else {
                                            d.flex_1()
                                        }
                                    })
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(zpx(13.))
                                    .line_height(zpx(18.))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(sidebar_space_color(t))
                                    .group_hover(group.clone(), |s| s.text_color(c(t.text)))
                                    .child(primary),
                            )
                            .when_some(secondary, |d, suffix| {
                                d.child(
                                    div()
                                        .min_w_0()
                                        .when(!stacked, |d| d.max_w(gpui::relative(0.38)))
                                        .text_size(zpx(11.5))
                                        .line_height(zpx(16.))
                                        .text_color(sidebar_meta_color(t))
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .child(suffix),
                                )
                            })
                    })
                    .when(collapsed && show_mark, |d| {
                        d.children(status_dot(urgent, &format!("space-{space_id}"), t, reduced))
                    })
                    .child(reveal_on_hover(
                        "space-new-reveal",
                        group,
                        if menu_open { 1. } else { 0. },
                        1.,
                        div()
                            .relative()
                            .flex()
                            .flex_row()
                            .items_center()
                            .child(
                                header_button(format!("space-new-{space_id}"), Icon::Plus, t)
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                        cx.stop_propagation();
                                        this.new_chat_in_space(new_id.clone(), cx);
                                    })),
                            )
                            // A Keel-made folder: nothing to rename or delete.
                            .child(
                                header_button(format!("space-more-{space_id}"), Icon::Ellipsis, t)
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                        cx.stop_propagation();
                                        if this.menu_just_dismissed("space-menu") {
                                            return;
                                        }
                                        let open =
                                            this.state.space_menu.as_deref() == Some(&menu_id);
                                        this.state.space_menu = (!open).then(|| menu_id.clone());
                                        this.state.show_overflow_menu = false;
                                        cx.notify();
                                    })),
                            )
                            .children(
                                self.menu_phase(format!("space-menu-{space_id}"), menu_open, cx)
                                    .map(|leaving| {
                                        self.render_space_menu(space_id.clone(), leaving, t, cx)
                                    }),
                            ),
                    )),
            )
    }

    /// "Show N more" under a capped space, or "Show less" once it's open.
    fn render_more_row(
        &mut self,
        space_id: String,
        hidden: usize,
        nested: bool,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        div()
            .id(ElementId::Name(format!("space-more-row-{space_id}").into()))
            .role(gpui::Role::Button)
            .focusable()
            .tab_stop(true)
            .focus_visible(|s| s.shadow(super::controls::settings_focus_outline(t)))
            .h(zpx(MORE_ROW_HEIGHT))
            .flex_none()
            // Lines up with child titles (8 px top-level, 28 px nested).
            .pl(zpx(if nested { 28. } else { 8. }))
            .pr(zpx(8.))
            .flex()
            .items_center()
            .rounded(zpx(7.))
            .cursor_pointer()
            .t_caption()
            .text_color(sidebar_meta_color(t))
            .hover(|s| s.text_color(c(t.text_muted)))
            .child(if hidden > 0 {
                format!("Show {hidden} more")
            } else {
                "Show less".into()
            })
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                if !this.state.space_show_all.remove(&space_id) {
                    this.state.space_show_all.insert(space_id.clone());
                }
                cx.notify();
            }))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_chat_row(
        &mut self,
        chat: &AttentionChat,
        status: keel_proto::DisplayStatus,
        ix: usize,
        order: std::rc::Rc<Vec<String>>,
        selecting: bool,
        select_gen: u64,
        select_leaving: bool,
        nested: bool,
        chat_menu_phase: Option<Option<u64>>,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let open_id = chat.id.clone();
        let right_click_id = chat.id.clone();
        let menu_id = chat.id.clone();
        let menu_open = self.sidebar_chat_menu.as_ref() == Some(&chat.id);
        let menu_leaving = match chat_menu_phase {
            Some(Some(g)) if self.sidebar_chat_menu_last.as_ref() == Some(&chat.id) => Some(g),
            _ => None,
        };
        let show_chat_menu = menu_open || menu_leaving.is_some();
        let active = self.state.active_tab.as_deref() == Some(&chat.id);
        let selected = self.selected_chats.contains(&chat.id);
        let compact = self.sidebar_compact;
        let record = self.state.chats.get(&chat.id);
        let title = record
            .map(|c| c.title.clone())
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| "New chat".to_string());
        let action_label = format!("Actions for {title}");
        let model = record
            .filter(|c| !c.model.is_empty())
            .map(|c| {
                let (provider, name) = self.model_display_parts(&c.harness, &c.model);
                if c.harness == "acp_antigravity" {
                    (Some("Antigravity".into()), name)
                } else {
                    (provider, name)
                }
            });
        let git = self.git_badge(&chat.id);
        let branch_leaf = record.and_then(|c| short_branch_leaf(&c.branch)).map(str::to_owned);
        let age = compact_age(AppState::now_ms(), chat.last_message_at);
        let trail_meta = branch_leaf.or(age);
        let has_git = git.is_some();
        let compact_meta = has_git && px(self.state.sidebar_width()) < zpx(240.);
        let unread_el = self.unread_mark(&chat.id, t);
        let has_unread = unread_el.is_some();
        let status_el = session_indicator(status, &chat.id, t, self.reduced());
        let group = format!("chat-row-{}", chat.id);
        let chat_id = chat.id.clone();

        // Match row fade scrim to actual painted background so hovering never reveals a seam.
        let fade_solid = if active || selected {
            row_edge_fill(t.sidebar, t.selected)
        } else {
            row_edge_fill(t.sidebar, t.hover)
        };
        let fade_clear = fade_solid.opacity(0.);
        let row_h = if compact {
            CHAT_ROW_PITCH - 1.
        } else {
            CHAT_ROW_PITCH_DETAILED - 1.
        };
        let title_color = if active {
            c(t.text)
        } else {
            sidebar_row_color(t)
        };

        let leading_slot = if selecting {
            Some(check_circle(
                selected,
                t,
                &chat.id,
                select_gen,
                ix,
                select_leaving,
                self.reduced(),
            ))
        } else if let Some(ind) = status_el {
            Some(ind.into_any_element())
        } else if let Some(mark) = unread_el {
            Some(
                div()
                    .flex_none()
                    .min_w(zpx(14.))
                    .h(zpx(14.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(mark)
                    .into_any_element(),
            )
        } else {
            model
                .as_ref()
                .and_then(|(p, _)| p.as_ref())
                .map(|p| {
                    div()
                        .flex_none()
                        .size(zpx(14.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .opacity(0.62)
                        .child(super::model_picker::provider_mark(
                            p,
                            11.5,
                            sidebar_meta_color(t),
                            t,
                        ))
                        .into_any_element()
                })
        };

        let content: AnyElement = if compact {
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_row()
                .items_center()
                .gap(zpx(7.))
                .children(leading_slot)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(zpx(13.))
                        .line_height(zpx(18.))
                        .font_weight(if active {
                            gpui::FontWeight::MEDIUM
                        } else {
                            gpui::FontWeight::NORMAL
                        })
                        .text_color(title_color)
                        .group_hover(group.clone(), |s| {
                            if active {
                                s
                            } else {
                                s.text_color(c(t.text))
                            }
                        })
                        .child(title),
                )
                .when_some(trail_meta, |d, meta| {
                    d.child(
                        div()
                            .flex_none()
                            .max_w(zpx(72.))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(zpx(11.5))
                            .line_height(zpx(16.))
                            .tabular_figures()
                            .text_color(sidebar_meta_color(t))
                            .when(!show_chat_menu, |m| {
                                m.group_hover(group.clone(), |s| s.opacity(0.))
                            })
                            .when(show_chat_menu, |m| m.opacity(0.))
                            .child(meta),
                    )
                })
                .into_any_element()
        } else {
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_row()
                .items_start()
                .gap(zpx(7.))
                .when(selecting || has_unread || status != keel_proto::DisplayStatus::Idle, |d| {
                    d.children(leading_slot.map(|el| div().mt(zpx(2.)).flex_none().child(el)))
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(zpx(1.))
                        .child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_size(zpx(13.))
                                .line_height(zpx(17.))
                                .font_weight(if active {
                                    gpui::FontWeight::MEDIUM
                                } else {
                                    gpui::FontWeight::NORMAL
                                })
                                .text_color(title_color)
                                .child(title),
                        )
                        .child(
                            div()
                                .h(zpx(15.))
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(zpx(6.))
                                .text_size(zpx(11.5))
                                .line_height(zpx(15.))
                                .text_color(sidebar_meta_color(t))
                                .children(model.map(|(provider, name)| {
                                    div()
                                        .flex_initial()
                                        .min_w_0()
                                        .when(has_git, |d| {
                                            d.max_w(gpui::relative(if compact_meta {
                                                0.68
                                            } else {
                                                0.58
                                            }))
                                        })
                                        .overflow_hidden()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(zpx(4.))
                                        .when_some(provider.filter(|_| !compact_meta), |d, p| {
                                            d.child(super::model_picker::provider_mark(
                                                &p,
                                                10.5,
                                                sidebar_meta_color(t),
                                                t,
                                            ))
                                        })
                                        .child(
                                            div()
                                                .flex_initial()
                                                .min_w_0()
                                                .overflow_hidden()
                                                .whitespace_nowrap()
                                                .text_ellipsis()
                                                .child(name),
                                        )
                                }))
                                .children(git.map(|git| {
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .font_family(crate::style::MONO)
                                        .child(git)
                                })),
                        ),
                )
                .into_any_element()
        };

        let pill = div()
            .id(ElementId::Name(format!("{group}-pill").into()))
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .when(nested, |d| d.ml(zpx(21.)))
            .pl(zpx(if nested { 7. } else { 8. }))
            .pr(zpx(8.))
            .rounded(zpx(7.))
            .border_1()
            .border_color(if selected && !active {
                c(t.border).opacity(0.35)
            } else {
                gpui::transparent_black()
            })
            .flex()
            .flex_row()
            .items_center()
            .when(active || selected, |s| s.bg(c(t.selected)))
            .when(!active && !selected, |s| s.hover_fade(c(t.hover), None))
            .child(content)
            // Zero dead right gutter: actions float over the trailing edge with a gradient fade.
            .when(!selecting, |d| {
                d.child(
                    div()
                        .absolute()
                        .right(zpx(2.))
                        .top_0()
                        .bottom_0()
                        .pl(zpx(20.))
                        .pr(zpx(3.))
                        .rounded_r(zpx(6.))
                        .flex()
                        .items_center()
                        .bg(gpui::linear_gradient(
                            270.,
                            gpui::linear_color_stop(fade_solid, 0.55),
                            gpui::linear_color_stop(fade_clear, 1.),
                        ))
                        .when(!show_chat_menu, |o| {
                            o.opacity(0.).group_hover(group.clone(), |s| s.opacity(1.))
                        })
                        .child(
                            div()
                                .id(ElementId::Name(format!("chat-actions-{menu_id}").into()))
                                .role(gpui::Role::Button)
                                .aria_label(action_label)
                                .focusable()
                                .tab_stop(active || show_chat_menu)
                                .size(zpx(22.))
                                .rounded(zpx(5.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_color(sidebar_meta_color(t))
                                .hover(|s| s.text_color(c(t.text)).bg(c(t.selected)))
                                .focus_visible(|s| {
                                    s.opacity(1.)
                                        .shadow(super::controls::settings_focus_outline(t))
                                })
                                .child(Icon::Ellipsis.el(zpx(13.)))
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    cx.stop_propagation();
                                    if this.menu_just_dismissed("sidebar-chat-actions") {
                                        return;
                                    }
                                    this.chat_summary_press(&menu_id, cx);
                                    this.sidebar_chat_menu_last = Some(menu_id.clone());
                                    this.sidebar_chat_menu = Some(menu_id.clone());
                                    cx.notify();
                                })),
                        )
                        .when(show_chat_menu, |d| {
                            d.child(self.render_sidebar_chat_menu(
                                &chat.id,
                                menu_leaving,
                                t,
                                cx,
                            ))
                        }),
                )
            });

        div()
            .id(ElementId::Name(group.clone().into()))
            .relative()
            .role(gpui::Role::Button)
            .aria_label(
                self.state
                    .chats
                    .get(&chat.id)
                    .map(|c| c.title.clone())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "New chat".to_string()),
            )
            .aria_selected(if selecting { selected } else { active })
            .focusable()
            .tab_stop(true)
            .focus_visible(|s| s.shadow(super::controls::settings_focus_outline(t)))
            .flex_none()
            .hover_probe(group.clone())
            .group(group.clone())
            .when(!selecting && self.sidebar_chat_menu.is_none(), |d| {
                let cid = chat_id.clone();
                let probe = gpui::SharedString::from(group.clone());
                d.on_hover(cx.listener(move |this, hovered: &bool, window, cx| {
                    let y =
                        crate::hover_fade::probe_top(&probe).unwrap_or(window.mouse_position().y);
                    this.chat_summary_hover(cid.clone(), f32::from(y), *hovered, cx);
                }))
            })
            .h(zpx(row_h))
            .flex()
            .flex_row()
            .items_center()
            .cursor_pointer()
            // Nesting guides describe the tree; selection is shown by the row fill.
            .when(nested, |d| {
                d.child(
                    div()
                        .absolute()
                        .left(zpx(14.5))
                        .top(zpx(-1.))
                        .bottom(zpx(-1.))
                        .w(px(1.))
                        .bg(c(t.border).opacity(0.7)),
                )
            })
            // ⌘-click toggles, ⇧-click selects a range; while in select mode or
            // anything is selected a plain click toggles too. Otherwise it opens.
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                this.chat_summary_press(&open_id, cx);
                let m = event.modifiers();
                let click = Click {
                    toggle: m.secondary(cx),
                    range: m.shift,
                };
                let in_select = this.select_mode || !this.selected_chats.is_empty();
                match next_selection(
                    &this.selected_chats,
                    this.select_anchor.as_deref(),
                    &order,
                    &open_id,
                    click,
                    in_select,
                ) {
                    Some((selection, anchor)) => {
                        let had = this.selected_chats.len();
                        if had > 0 && selection.is_empty() && !this.select_mode {
                            this.clear_selection(cx);
                        } else {
                            this.selected_chats = selection;
                            this.select_anchor = anchor;
                            this.note_selection_changed(had, cx);
                        }
                    }
                    None => {
                        this.close_menus(cx);
                        this.close_pages();
                        this.finish_settings_exit(cx);
                        this.state.open_or_focus_tab(&open_id);
                    }
                }
                cx.notify();
            }))
            .on_mouse_down(
                gpui::MouseButton::Right,
                cx.listener(move |this, _: &gpui::MouseDownEvent, _, cx| {
                    this.chat_summary_press(&right_click_id, cx);
                    if !this.select_mode {
                        this.enter_select_mode(cx);
                    }
                    if !this.selected_chats.contains(&right_click_id) {
                        let had = this.selected_chats.len();
                        this.selected_chats.push(right_click_id.clone());
                        this.select_anchor = Some(right_click_id.clone());
                        this.note_selection_changed(had, cx);
                    }
                    cx.notify();
                }),
            )
            .child(pill)
    }

    fn render_sidebar_chat_menu(
        &self,
        id: &str,
        leaving: Option<u64>,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let archive = id.to_owned();
        let delete = id.to_owned();
        let items = vec![
            menu_action("sidebar-archive", Icon::Archive.el(zpx(14.)), false, t)
                .focusable()
                .tab_stop(true)
                .focus_visible(|s| s.bg(c(t.selected)))
                .child("Archive chat")
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    this.sidebar_chat_menu = None;
                    this.archive_chat(archive.clone(), cx);
                }))
                .into_any_element(),
            menu_action("sidebar-delete", Icon::Trash.el(zpx(14.)), true, t)
                .focusable()
                .tab_stop(true)
                .focus_visible(|s| s.bg(c(t.selected)))
                .child("Delete chat…")
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    this.sidebar_chat_menu = None;
                    this.ask_delete_chats(vec![delete.clone()], cx);
                }))
                .into_any_element(),
        ];
        super::floating_menu(
            "sidebar-chat-actions",
            t,
            164.,
            leaving,
            self.reduced(),
            cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
                this.note_menu_dismissed("sidebar-chat-actions");
                this.sidebar_chat_menu = None;
                cx.notify();
            }),
            items,
        )
    }

    /// Compare this frame's layout with the last one. An item that moved
    /// glides from where it was drawn; an item that just appeared (a space
    /// or project unfolding, "Show more", a new chat) fades in with its siblings.
    /// A filter change redraws the list without motion.
    fn plan_glides(&mut self, items: &[(String, f32)]) {
        let filter = Some(self.state.space_filter.clone());
        let filter_matches = self.row_order_filter.as_ref() == filter.as_ref();
        let reduced = self.reduced() || self.resizing_sidebar;
        plan_glides_map(
            items,
            filter_matches,
            reduced,
            &mut self.row_order,
            &mut self.row_glide,
            &mut self.row_enter,
        );
        self.row_order_filter = filter;
    }
}

pub(super) fn plan_glides_map(
    items: &[(String, f32)],
    filter_matches: bool,
    reduced: bool,
    row_order: &mut HashMap<String, f32>,
    row_glide: &mut HashMap<String, (f32, std::time::Instant)>,
    row_enter: &mut HashMap<String, Instant>,
) {
    let now = std::time::Instant::now();
    if !reduced && filter_matches && !row_order.is_empty() {
        for (key, y) in items {
            match row_order.get(key) {
                Some(&old) if (old - y).abs() > 0.5 => {
                    // Start from where the row is drawn now (mid-glide
                    // included), so a retarget never jumps.
                    let drawn = old
                        + row_glide.get(key).map_or(0., |&(from, at)| {
                            crate::motion::reorder_offset(
                                from,
                                now.saturating_duration_since(at),
                                reduced,
                            )
                        });
                    row_glide.insert(key.clone(), (drawn - y, now));
                    row_enter.remove(key);
                }
                Some(_) => {}
                None => {
                    row_enter.insert(key.clone(), now);
                    row_glide.remove(key);
                }
            }
        }
    } else {
        row_glide.clear();
        row_enter.clear();
    }
    let order: HashMap<String, f32> = items.iter().cloned().collect();
    row_glide.retain(|id, (_, at)| {
        order.contains_key(id) && now.saturating_duration_since(*at) < crate::motion::REORDER
    });
    row_enter.retain(|id, at| {
        order.contains_key(id) && now.saturating_duration_since(*at) < crate::motion::BASE
    });
    *row_order = order;
}

impl KeelWindow {
    /// `branch +a -d`, or whichever half is known.
    fn git_badge(&self, chat_id: &str) -> Option<String> {
        let chat = self.state.chats.get(chat_id)?;
        let diff = (!chat.checkout_id.is_empty())
            .then(|| self.state.diffs.get(&chat.checkout_id))
            .flatten()
            .filter(|d| d.additions > 0 || d.deletions > 0)
            .map(|d| format!("+{} −{}", d.additions, d.deletions));
        match (chat.branch.is_empty(), diff) {
            (false, Some(diff)) => Some(format!("{} {diff}", chat.branch)),
            (false, None) => Some(chat.branch.clone()),
            (true, diff) => diff,
        }
    }
}

/// Modifiers on a sidebar row click.
#[derive(Clone, Copy, Default)]
struct Click {
    toggle: bool,
    range: bool,
}

/// The selection after clicking `id`, with the new range anchor; `None`
/// means "just open it" (a plain click with nothing selected).
fn next_selection(
    selected: &[String],
    anchor: Option<&str>,
    order: &[String],
    id: &str,
    click: Click,
    in_select_mode: bool,
) -> Option<(Vec<String>, Option<String>)> {
    if click.range {
        let anchor = anchor
            .filter(|a| order.iter().any(|o| o == a))
            .unwrap_or(id);
        let (a, b) = (
            order.iter().position(|o| o == anchor)?,
            order.iter().position(|o| o == id)?,
        );
        let mut next = selected.to_vec();
        for chat in &order[a.min(b)..=a.max(b)] {
            if !next.contains(chat) {
                next.push(chat.clone());
            }
        }
        return Some((next, Some(anchor.to_string())));
    }
    if !click.toggle && !in_select_mode && selected.is_empty() {
        return None;
    }
    let mut next = selected.to_vec();
    match next.iter().position(|s| s == id) {
        Some(ix) => {
            next.remove(ix);
        }
        None => next.push(id.to_string()),
    }
    Some((next, Some(id.to_string())))
}

/// Selection-mode checkbox at a row's left.
pub(super) fn check_circle(
    checked: bool,
    t: Tokens,
    id: &str,
    enter_gen: u64,
    index: usize,
    leaving: bool,
    reduced: bool,
) -> AnyElement {
    use gpui::AnimationExt as _;
    let circle = div()
        .size(zpx(14.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .border_1()
        .border_color(c(if checked { t.accent } else { t.text_faint }))
        .when(checked, |d| {
            d.bg(c(t.accent))
                .text_color(c(t.text_on_accent))
                .child(Icon::Check.el(zpx(9.)))
        });
    let eid = |kind: &str| ElementId::Name(format!("{kind}-{enter_gen}-{id}").into());
    // Checked pop, then enter/leave. Always go through AnyElement so the
    // branches share a type (AnimationElement vs Div is a mismatch).
    let circle: AnyElement = if checked && !reduced {
        circle
            .with_animation(
                eid("check-on"),
                gpui::Animation::new(crate::motion::FAST).with_easing(crate::motion::ease_out),
                |el, delta| el.opacity(0.55 + 0.45 * delta),
            )
            .into_any_element()
    } else {
        circle.into_any_element()
    };
    if leaving {
        crate::motion::dismiss(div().child(circle), eid("check-out"), reduced)
    } else {
        let delay_ix = index.min(8);
        crate::motion::slide_x(
            div().child(circle),
            eid("check-in"),
            -10. - delay_ix as f32,
            crate::motion::BASE,
            reduced,
        )
    }
}

fn inline_card(t: Tokens, edge: u32) -> gpui::Div {
    div()
        .mx_2()
        .mb_2()
        .p_2()
        .rounded(crate::style::r_lg())
        .bg(c(t.surface))
        .border_1()
        .border_color(c(edge))
        .flex()
        .flex_col()
        .gap_2()
}

pub(super) fn session_indicator(
    status: keel_proto::DisplayStatus,
    id: &str,
    t: Tokens,
    reduced: bool,
) -> Option<gpui::Div> {
    use keel_proto::DisplayStatus;

    let slot = div()
        .flex_none()
        .size(zpx(14.))
        .flex()
        .items_center()
        .justify_center();
    Some(match status {
        DisplayStatus::Running => {
            slot.child(crate::motion::activity_bars(id, c(t.accent), reduced))
        }
        DisplayStatus::AwaitingInput => {
            slot.child(Icon::SessionReply.el(zpx(14.)).text_color(c(t.warning)))
        }
        DisplayStatus::Aborted => slot.child(
            div()
                .size(zpx(11.5))
                .rounded_full()
                .border_1()
                .border_color(c(t.danger))
                .flex()
                .items_center()
                .justify_center()
                .child(div().size(zpx(4.5)).rounded(zpx(1.)).bg(c(t.danger))),
        ),
        DisplayStatus::Unknown => {
            slot.child(Icon::SessionUnlink.el(zpx(14.)).text_color(c(t.text_muted)))
        }
        DisplayStatus::Idle => return None,
    })
}

/// A folded header shows its urgent mark only when no listed row already
/// carries that status.
pub(super) fn header_shows_status(
    urgent: keel_proto::DisplayStatus,
    shown: impl IntoIterator<Item = keel_proto::DisplayStatus>,
) -> bool {
    use keel_proto::DisplayStatus;
    matches!(
        urgent,
        DisplayStatus::Running | DisplayStatus::AwaitingInput
    ) && !shown.into_iter().any(|status| status == urgent)
}

pub(super) fn text_button(
    id: &'static str,
    label: &'static str,
    t: Tokens,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .px_2()
        .py_0p5()
        .rounded(crate::style::r_md())
        .t_small()
        .text_color(c(t.text_muted))
        .cursor_pointer()
        .hover(|s| s.text_color(c(t.text)))
        .hover_fade(c(t.hover), Some(c(t.selected)))
        .child(label)
}

pub(super) fn filled_button(
    id: &'static str,
    label: &'static str,
    fill: u32,
    t: Tokens,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .px_2()
        .py_0p5()
        .rounded(crate::style::r_md())
        .bg(c(fill))
        .t_small()
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(c(t.text_on_accent))
        .cursor_pointer()
        .hover(|s| s.opacity(0.9))
        .active(|s| s.opacity(crate::style::PRESS_OPACITY))
        .child(label)
}

impl KeelWindow {
    /// A chat's unread alerts in its row, per Settings → Notifications → Badge:
    /// a count pill or a dot (amber while it waits on you, red after an error).
    fn unread_mark(&self, chat_id: &str, t: Tokens) -> Option<gpui::AnyElement> {
        use crate::notify::{NotifyEvent, RowBadge};
        let badge = self
            .unread
            .row_badge(chat_id, self.state.ui_settings.notifications.badge)?;
        let color = match self.unread.latest(chat_id) {
            Some(NotifyEvent::NeedsInput) => t.warning,
            Some(NotifyEvent::Error) => t.danger,
            _ => t.accent,
        };
        Some(match badge {
            RowBadge::Dot => div()
                .size(zpx(7.))
                .flex_none()
                .rounded_full()
                .bg(c(color))
                .into_any_element(),
            RowBadge::Count(n) => div()
                .flex_none()
                .min_w(zpx(16.))
                .h(zpx(16.))
                .px(zpx(4.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(c(color))
                .t_caption()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(c(t.text_on_accent))
                .child(if n > 99 {
                    "99+".to_string()
                } else {
                    n.to_string()
                })
                .into_any_element(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sidebar_search_reverses_without_a_jump_or_hidden_editor() {
        use crate::motion::{PILL_IN, PILL_OUT, Presence};
        let now = Instant::now();
        let mut motion = Presence::hidden();
        motion.set(true, now, false);
        let entering = SearchFrame::sample(&mut motion, true, false, now);
        assert!(entering.live && entering.mounted && entering.animating);
        let mid = now + PILL_IN / 3;
        let x = SearchFrame::sample(&mut motion, true, false, mid).amount;
        assert!(x > 0. && x < 1.);
        motion.set(false, mid, false);
        let leaving = SearchFrame::sample(&mut motion, false, false, mid);
        assert!(!leaving.live && leaving.mounted && leaving.animating);
        assert_eq!(leaving.amount, x);
        let mid_exit = mid + PILL_OUT / 4;
        let y = SearchFrame::sample(&mut motion, false, false, mid_exit).amount;
        motion.set(true, mid_exit, false);
        assert_eq!(SearchFrame::sample(&mut motion, true, false, mid_exit).amount, y);
        let open = mid_exit + PILL_IN;
        assert_eq!(SearchFrame::sample(&mut motion, true, false, open).amount, 1.);
        motion.set(false, open, false);
        let gone = SearchFrame::sample(&mut motion, false, false, open + PILL_OUT);
        assert!(!gone.live && !gone.mounted && !gone.animating);
        assert_eq!(gone.amount, 0.);
    }

    #[test]
    fn sidebar_search_keyboard_query_and_reduce_motion_snap() {
        use crate::motion::Presence;
        let now = Instant::now();
        let mut motion = Presence::hidden();
        // An existing query revealing the field on a tab change is immediate.
        let query = SearchFrame::sample(&mut motion, true, false, now);
        assert!(query.live && !query.animating);
        assert_eq!(query.amount, 1.);
        // Keyboard dismissal has neither an exit hitbox nor a layout tail.
        motion.set(false, now, true);
        assert!(!SearchFrame::sample(&mut motion, false, false, now).mounted);
        // OS preference changes cut a pointer animation already in flight.
        motion.set(true, now, false);
        let reduced = SearchFrame::sample(&mut motion, true, true, now);
        assert!(reduced.live && !reduced.animating);
        assert_eq!(reduced.amount, 1.);
        motion.set(false, now, false);
        assert!(!SearchFrame::sample(&mut motion, false, true, now).mounted);
    }

    #[test]
    fn sidebar_highlight_reverses_in_place_and_skips_keyboard_or_reduced_motion() {
        let start = Instant::now();
        let forward = ModeSlide::start(None, true, start, true).unwrap();
        assert_eq!(forward.position(start), 0.);
        let mid = start + crate::motion::TAB_SWITCH / 3;
        let x = forward.position(mid);
        assert!(x > 0. && x < 1.);
        let back = ModeSlide::start(Some(forward), false, mid, true).unwrap();
        assert_eq!(back.position(mid), x);
        assert_eq!(back.position(mid + crate::motion::TAB_SWITCH), 0.);
        assert_eq!(forward.position(start + crate::motion::TAB_SWITCH), 1.);
        assert!(ModeSlide::start(Some(forward), false, mid, false).is_none());
        assert!(ModeSlide::start(None, true, start, false).is_none());
    }

    #[test]
    fn sidebar_history_keeps_shared_sessions_and_dm_owners_separate() {
        let mut history = SidebarHistory::default();
        history.visit(Some("project"), None);
        history.visit(Some("old-dm"), Some("scout"));
        history.visit(Some("new-dm"), Some("scout"));
        assert_eq!(history.last_chat.as_deref(), Some("project"));
        history.visit(None, None);
        assert_eq!(history.last_bot.as_deref(), Some("scout"));
        assert!(history.last_chat.is_none());
        history.visit(Some("shared-with-scout"), None);
        history.visit(Some("other-dm"), Some("bevel"));
        assert_eq!(history.last_chat.as_deref(), Some("shared-with-scout"));
        assert_eq!(history.last_bot.as_deref(), Some("bevel"));
    }

    #[test]
    fn sidebar_folder_hints_use_shortest_distinct_parent() {
        let paths = [
            "/one/dev/workspace",
            "/two/dev/workspace",
            "/two/docs/workspace",
        ];
        assert_eq!(folder_hint(paths[0], &paths).as_deref(), Some("one/dev"));
        assert_eq!(folder_hint(paths[2], &paths).as_deref(), Some("docs"));
        assert_eq!(folder_hint("", &paths), None);
        assert_eq!(folder_hint(paths[1], &[paths[1]; 2]), None);
    }

    #[test]
    fn sidebar_fold_reverses_and_respects_reduced_motion() {
        let first = retarget_fold(None, true, false).unwrap();
        let reverse = retarget_fold(Some(first), false, false).unwrap();
        assert!(!reverse.opening());
        assert!(reverse.chevron(Instant::now()) < 0.5);
        assert!(retarget_fold(Some(reverse), true, true).is_none());
    }

    #[test]
    fn sidebar_reduced_motion_clears_in_flight_rows() {
        let mut order = HashMap::from([("a".to_string(), 10.)]);
        let mut glide = HashMap::from([("a".to_string(), (10., Instant::now()))]);
        let mut entering = HashMap::from([("b".to_string(), Instant::now())]);
        plan_glides_map(
            &[("a".into(), 0.), ("b".into(), CHAT_ROW_PITCH)],
            true,
            true,
            &mut order,
            &mut glide,
            &mut entering,
        );
        assert!(glide.is_empty() && entering.is_empty());
        assert_eq!(order["b"], CHAT_ROW_PITCH);
    }

    #[test]
    fn folded_header_hides_a_mark_the_row_already_shows() {
        use keel_proto::DisplayStatus;
        assert!(!header_shows_status(
            DisplayStatus::Running,
            [DisplayStatus::Running]
        ));
        assert!(header_shows_status(DisplayStatus::Running, []));
        assert!(header_shows_status(
            DisplayStatus::Running,
            [DisplayStatus::Idle]
        ));
        assert!(!header_shows_status(
            DisplayStatus::AwaitingInput,
            [DisplayStatus::AwaitingInput]
        ));
        assert!(!header_shows_status(DisplayStatus::Idle, []));
        assert!(!header_shows_status(
            DisplayStatus::Aborted,
            [DisplayStatus::Aborted]
        ));
    }

    #[test]
    fn row_clicks_open_toggle_and_select_ranges() {
        let order: Vec<String> = ["a", "b", "c", "d"].map(String::from).to_vec();
        let plain = Click::default();
        let cmd = Click {
            toggle: true,
            range: false,
        };
        let shift = Click {
            toggle: false,
            range: true,
        };
        // Nothing selected and not in select mode: a plain click opens.
        assert!(next_selection(&[], None, &order, "b", plain, false).is_none());
        // In select mode: a plain click toggles even with nothing selected.
        let (sel, anchor) = next_selection(&[], None, &order, "b", plain, true).unwrap();
        assert_eq!(
            (sel.clone(), anchor.as_deref()),
            (vec!["b".to_string()], Some("b"))
        );
        // ⌘ starts a selection; then plain clicks toggle.
        let (sel, anchor) = next_selection(&[], None, &order, "b", cmd, false).unwrap();
        assert_eq!(
            (sel.clone(), anchor.as_deref()),
            (vec!["b".to_string()], Some("b"))
        );
        let (sel, _) = next_selection(&sel, Some("b"), &order, "d", plain, false).unwrap();
        assert_eq!(sel, ["b", "d"]);
        let (sel, _) = next_selection(&sel, Some("d"), &order, "b", plain, false).unwrap();
        assert_eq!(sel, ["d"]);
        // ⇧ fills from the anchor, either direction, without duplicates.
        let (sel, _) = next_selection(&sel, Some("d"), &order, "b", shift, false).unwrap();
        assert_eq!(sel, ["d", "b", "c"]);
    }

    #[test]
    fn project_and_space_glides_are_unified() {
        let mut row_order = HashMap::new();
        let mut row_glide = HashMap::new();
        let mut row_enter = HashMap::new();

        // Frame 1: Project 1 open with 2 chats, followed by Spaces header and a space chat
        let initial_items = vec![
            ("l:projects".to_string(), 0.0),
            ("p:p1".to_string(), 33.0),
            ("c1".to_string(), 62.0),
            ("c2".to_string(), 109.0),
            ("h:spaces-header".to_string(), 156.0),
            ("h:s1".to_string(), 189.0),
            ("c3".to_string(), 218.0),
        ];
        plan_glides_map(
            &initial_items,
            true,
            false,
            &mut row_order,
            &mut row_glide,
            &mut row_enter,
        );
        assert!(row_glide.is_empty());
        assert!(row_enter.is_empty());

        // Frame 2: Project 1 folds -> c1 and c2 are hidden
        // h:spaces-header moves from 156 to 62 (drawn - new = 94.0)
        // h:s1 moves from 189 to 95 (drawn - new = 94.0)
        // c3 moves from 218 to 124 (drawn - new = 94.0)
        let folded_items = vec![
            ("l:projects".to_string(), 0.0),
            ("p:p1".to_string(), 33.0),
            ("h:spaces-header".to_string(), 62.0),
            ("h:s1".to_string(), 95.0),
            ("c3".to_string(), 124.0),
        ];
        plan_glides_map(
            &folded_items,
            true,
            false,
            &mut row_order,
            &mut row_glide,
            &mut row_enter,
        );
        assert!(!row_order.contains_key("c1"));
        assert!(!row_order.contains_key("c2"));

        let (spaces_header_offset, _) = *row_glide.get("h:spaces-header").unwrap();
        assert!((spaces_header_offset - 94.0).abs() < 1e-4);
        let (s1_offset, _) = *row_glide.get("h:s1").unwrap();
        assert!((s1_offset - 94.0).abs() < 1e-4);
        let (c3_offset, _) = *row_glide.get("c3").unwrap();
        assert!((c3_offset - 94.0).abs() < 1e-4);

        // Simulate completion of the fold glide
        row_glide.clear();

        // Frame 3: Project 1 unfolds -> c1 and c2 enter, Spaces and below glide down (-94.0)
        plan_glides_map(
            &initial_items,
            true,
            false,
            &mut row_order,
            &mut row_glide,
            &mut row_enter,
        );
        assert!(row_enter.contains_key("c1"));
        assert_eq!(row_enter.get("c1"), row_enter.get("c2"));

        let (spaces_header_offset_down, _) = *row_glide.get("h:spaces-header").unwrap();
        assert!((spaces_header_offset_down - (-94.0)).abs() < 1e-4);
        let (s1_offset_down, _) = *row_glide.get("h:s1").unwrap();
        assert!((s1_offset_down - (-94.0)).abs() < 1e-4);
        let (c3_offset_down, _) = *row_glide.get("c3").unwrap();
        assert!((c3_offset_down - (-94.0)).abs() < 1e-4);
    }

    #[test]
    fn major_section_gap_stays_tight_when_collapsed_and_separates_when_expanded() {
        assert_eq!(major_section_gap(false, true), 0.0);
        assert_eq!(major_section_gap(false, false), 0.0);
        assert_eq!(major_section_gap(true, true), COLLAPSED_SECTION_GAP);
        assert_eq!(major_section_gap(true, false), SECTION_GAP);
        assert!(COLLAPSED_SECTION_GAP < SECTION_GAP);
    }
}
