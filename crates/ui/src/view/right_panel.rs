//! Unified right side panel: one top tab bar, launcher home, resize handle,
//! and fullscreen expand shared across Changes, Browser, Terminal, File, and Sidechats.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, ClickEvent, Context, ElementId, FocusHandle, FontWeight, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, SharedString, Window, div,
    prelude::*, px,
};
use keel_theme::Tokens;

use super::browser_panel::{expand_duration, expand_progress};
use super::files_panel::FilesTab;
use super::{KeelWindow, drag_region, icon_button};
use crate::hover_fade::{HoverFadeExt, hover_nav_icon, reveal_on_hover};
use crate::icons::Icon;
use crate::motion::{panel_slide_geometry, stagger_in};
use crate::style::{HEADER_HEIGHT, KeelStyled, c, zpx};

/// Default share of the window, and the bounds a drag keeps it in.
pub(super) const DM_MIN_CHAT: f32 = 320.;
pub(super) const DM_MIN_DRAWER: f32 = 220.;
const DEFAULT_SHARE: f32 = 0.34;
const MIN_WIDTH: f32 = 320.;
/// The chat keeps at least this much beside the pane.
const MIN_CHAT: f32 = 460.;
/// Match GPUI's logical-pixel drag slop, but only on the resize axis.
const RESIZE_DRAG_SLOP: f32 = 2.;

struct PanelResize {
    press_x: f32,
    grab: f32,
    original_override: Option<f32>,
    original_width: f32,
    width: Option<f32>,
    page: Option<std::rc::Weak<crate::browser::NativePage>>,
}

/// Tab geometry bounds in the unified top strip.
const TAB_MIN_W: f32 = 56.;
const TAB_MAX_W: f32 = 148.;
const TAB_SEP_W: f32 = 5.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LauncherAction {
    DesignFrames,
    Modeling,
    Changes,
    Browser,
    Terminal,
    File,
    Sidechat,
}

impl LauncherAction {
    fn visible_in(self, teammate: bool, can_open_sidechat: bool) -> bool {
        match self {
            Self::Changes => !teammate,
            Self::Sidechat => !teammate && can_open_sidechat,
            _ => true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum RightTabKind {
    Launcher,
    Changes,
    File,
    Subagents,
    DesignFrames,
    Plan(String),
    Sidechat(String),
    Browser(u64),
    Terminal(String),
}

impl RightTabKind {
    fn available_for_teammate(&self) -> bool {
        matches!(
            self,
            Self::Launcher | Self::File | Self::DesignFrames | Self::Browser(_) | Self::Terminal(_)
        )
    }
}

#[derive(Clone, Debug)]
pub(super) struct RightTab {
    pub(super) id: u64,
    pub(super) kind: RightTabKind,
}

#[derive(Clone, PartialEq, Eq)]
struct TabPresence {
    id: u64,
    kind: RightTabKind,
    chat: Option<String>,
}

struct TabTransition {
    from: TabPresence,
    started: Instant,
    direction: f32,
    from_opacity: f32,
    from_offset: f32,
}

#[derive(Clone, Copy)]
struct TabFrame {
    enter: f32,
    enter_x: f32,
    exit: f32,
    exit_x: f32,
    selection: f32,
}

impl TabTransition {
    fn frame(&self, now: Instant) -> Option<TabFrame> {
        let k = now.saturating_duration_since(self.started).as_secs_f32()
            / crate::motion::TAB_SWITCH.as_secs_f32();
        if k >= 1. {
            return None;
        }
        let enter = crate::motion::ease_out_strong(k);
        let exit = crate::motion::ease_out((k * 1.45).min(1.));
        Some(TabFrame {
            enter: 0.25 + 0.75 * enter,
            enter_x: self.direction * crate::motion::TAB_TRAVEL * (1. - enter),
            exit: self.from_opacity * (1. - exit),
            exit_x: self.from_offset - self.direction * crate::motion::TAB_TRAVEL * exit,
            selection: 0.55 + 0.45 * enter,
        })
    }
}

fn compact_teammate_panel(viewport: f32, sidebar: f32) -> bool {
    viewport - sidebar.max(0.) < 780.
}

fn clamp_right_panel_width(width: f32, viewport: f32) -> f32 {
    // Use whole logical pixels so the edge doesn't shiver as it moves.
    width
        .clamp(MIN_WIDTH, (viewport - MIN_CHAT).max(MIN_WIDTH))
        .round()
}

type DesignEditorHandle = gpui::Entity<crate::design_frames::DesignEditor>;

/// Finish work while the outgoing editor still exists. Only editors holding
/// unsaved changes need to survive leaving a chat.
fn owned_teammate_file(root: &std::path::Path, offered: &std::path::Path) -> Option<std::path::PathBuf> {
    if !root.is_absolute() || offered.as_os_str().is_empty() {
        return None;
    }
    let root = root.canonicalize().ok()?;
    let full = root.join(offered).canonicalize().ok()?;
    (full.starts_with(&root) && full.is_file()).then_some(full)
}

fn settle_design_editor<E>(
    active: &mut Option<(String, E)>,
    unsaved: &mut HashMap<String, E>,
    next_chat: Option<&str>,
    finish: impl FnOnce(&E) -> bool,
) -> bool {
    let Some((owner, editor)) = active.take_if(|(owner, _)| Some(owner.as_str()) != next_chat)
    else {
        return false;
    };
    let keep = finish(&editor);
    if keep {
        unsaved.insert(owner, editor);
    }
    keep
}

/// Keep the same workbench UI, but never share its selection or edits between conversations.
#[derive(Default)]
pub(super) struct TeammateArtifacts {
    owner: Option<String>,
    main: Option<(RightPanel, super::files_panel::FilesPanel)>,
    rooms: HashMap<String, (RightPanel, super::files_panel::FilesPanel)>,
}

pub(super) struct RightPanel {
    pub(super) open: bool,
    pub(super) expanded: bool,
    /// A dragged width, or the default share of the window.
    width: Option<f32>,
    resize: Option<PanelResize>,
    pub(super) expand_from: f32,
    pub(super) expand_anim: Option<(Instant, u64)>,
    browser_expand_motion: bool,
    browser_expand_reversed: bool,
    browser_recovery_at: Option<Instant>,
    pub(super) tips: super::tooltip::HoverTips,
    pub(super) focus: FocusHandle,
    design_editor: Option<(String, DesignEditorHandle)>,
    design_editor_sub: Option<gpui::Subscription>,
    unsaved_design_editors: HashMap<String, DesignEditorHandle>,
    pub(super) design_chat: super::design_chat::DesignChat,
    pub(super) tabs: Vec<RightTab>,
    pub(super) active: usize,
    next_id: u64,
    present_tab: Option<TabPresence>,
    tab_transition: Option<TabTransition>,
    /// Tabs with `id < settled_tab_id` existed when the drawer opened, so they
    /// slide in solidly with the panel instead of replaying a child entrance.
    pub(super) settled_tab_id: u64,
    /// When the user clicks Terminal on a Launcher tab, record its tab id so
    /// the spawned shell replaces that Launcher tab cleanly in place.
    pub(super) pending_terminal_launcher: Option<u64>,
    pub(super) nav_seq: u64,
    tab_scroll: gpui::ScrollHandle,
    last_scrolled_tab: Option<(u64, usize, bool)>,
}

impl RightPanel {
    pub(super) fn new(focus: FocusHandle) -> Self {
        Self {
            open: false,
            expanded: false,
            width: None,
            resize: None,
            expand_from: 0.,
            expand_anim: None,
            browser_expand_motion: false,
            browser_expand_reversed: false,
            browser_recovery_at: None,
            tips: Default::default(),
            focus,
            design_editor: None,
            design_editor_sub: None,
            unsaved_design_editors: HashMap::new(),
            design_chat: Default::default(),
            tabs: vec![RightTab {
                id: 1,
                kind: RightTabKind::Launcher,
            }],
            active: 0,
            next_id: 2,
            present_tab: None,
            tab_transition: None,
            settled_tab_id: 2,
            pending_terminal_launcher: None,
            nav_seq: 0,
            tab_scroll: gpui::ScrollHandle::default(),
            last_scrolled_tab: None,
        }
    }

    pub(super) fn has_kind(&self, kind: &RightTabKind) -> bool {
        self.tabs.iter().any(|t| &t.kind == kind)
    }

    fn alloc_tab(&mut self, kind: RightTabKind) -> RightTab {
        let id = self.next_id;
        self.next_id += 1;
        RightTab { id, kind }
    }

    fn tab_pos(&self, id: u64) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }

    /// Keyboard shortcuts should show the destination immediately.
    pub(super) fn skip_tab_transition(&mut self) {
        self.present_tab = None;
        self.tab_transition = None;
    }

    fn observe_tab(&mut self, tab: TabPresence, now: Instant, animate: bool) -> Option<TabFrame> {
        let previous = self.present_tab.replace(tab.clone());
        if !animate {
            self.tab_transition = None;
        } else if previous.as_ref() != Some(&tab) {
            let interrupted = self
                .tab_transition
                .as_ref()
                .and_then(|motion| motion.frame(now));
            self.tab_transition = previous.filter(|from| from.chat == tab.chat).map(|from| {
                let direction = if let (Some(from_ix), Some(to_ix)) =
                    (self.tab_pos(from.id), self.tab_pos(tab.id))
                {
                    if to_ix < from_ix { -1. } else { 1. }
                } else if matches!(tab.kind, RightTabKind::Launcher) {
                    -1.
                } else {
                    1.
                };
                TabTransition {
                    from,
                    started: now,
                    direction,
                    from_opacity: interrupted.map_or(1., |frame| frame.enter),
                    from_offset: interrupted.map_or(0., |frame| frame.enter_x),
                }
            });
        }
        let frame = self
            .tab_transition
            .as_ref()
            .and_then(|motion| motion.frame(now));
        if frame.is_none() {
            self.tab_transition = None;
        }
        frame
    }

    pub(super) fn mark_tabs_settled(&mut self) {
        self.settled_tab_id = self.next_id;
    }
}

impl KeelWindow {
    /// Whether `tab` should appear in the current chat's unified strip.
    fn right_tab_visible(&self, tab: &RightTab, chat: Option<&str>) -> bool {
        if self.teammate_artifact_drawer_active() {
            return self.teammate_artifacts.owner.as_deref().is_some_and(|owner| {
                chat == Some(owner) && self.teammate_tab_allowed(owner, &tab.kind)
            });
        }
        match &tab.kind {
            RightTabKind::Launcher
            | RightTabKind::Changes
            | RightTabKind::File
            | RightTabKind::DesignFrames
            | RightTabKind::Subagents => true,
            RightTabKind::Sidechat(id) => self
                .sidechat_parent(id)
                .is_some_and(|parent| chat == Some(parent)),
            RightTabKind::Plan(row_id) => {
                chat.is_some() && self.plan_of(row_id).is_some()
            }
            RightTabKind::Browser(id) => self
                .browser
                .tab_ix(*id)
                .is_some_and(|ix| self.browser.visible_in_strip(&self.browser.tabs[ix], chat)),
            RightTabKind::Terminal(id) => self.terminal.tab_ix(id)
                .is_some_and(|ix| self.terminal.tabs[ix].teammate_owner().is_none()),
        }
    }

    fn visible_right_indices(&self, chat: Option<&str>) -> Vec<usize> {
        self.right_panel
            .tabs
            .iter()
            .enumerate()
            .filter_map(|(ix, tab)| self.right_tab_visible(tab, chat).then_some(ix))
            .collect()
    }

    /// Prune closed/stale backing entries and guarantee at least one visible
    /// tab for `current_chat`.
    pub(super) fn normalize_right_tabs(&mut self) {
        // Remove dangling browser/terminal entries and deduplicate non-launcher kinds.
        let mut seen_changes = false;
        let mut seen_file = false;
        let mut seen_subagents = false;
        let mut seen_design_frames = false;
        let mut seen_browser = Vec::new();
        let mut seen_terminal = Vec::new();
        let browser = &self.browser;
        let terminal = &self.terminal;
        let chats = &self.state.chats;
        let teammate = self.teammate_artifact_drawer_active();
        let active_id = self.right_panel.tabs.get(self.right_panel.active).map(|tab| tab.id);
        self.right_panel.tabs.retain(|tab| match &tab.kind {
            kind if teammate && !kind.available_for_teammate() => false,
            RightTabKind::Launcher => true,
            RightTabKind::DesignFrames => !std::mem::replace(&mut seen_design_frames, true),
            RightTabKind::Sidechat(id) => chats.get(id).is_some_and(|chat| !chat.tombstoned),
            RightTabKind::Plan(_) => true,
            RightTabKind::Changes => {
                if seen_changes {
                    false
                } else {
                    seen_changes = true;
                    true
                }
            }
            RightTabKind::File => {
                if seen_file {
                    false
                } else {
                    seen_file = true;
                    true
                }
            }
            RightTabKind::Subagents => {
                if seen_subagents {
                    false
                } else {
                    seen_subagents = true;
                    true
                }
            }
            RightTabKind::Browser(id) => {
                if browser.tab_ix(*id).is_none() || seen_browser.contains(id) {
                    false
                } else {
                    seen_browser.push(*id);
                    true
                }
            }
            RightTabKind::Terminal(id) => {
                if terminal.tab_ix(id).is_none() || seen_terminal.iter().any(|s| s == id) {
                    false
                } else {
                    seen_terminal.push(id.clone());
                    true
                }
            }
        });

        let chat = self.current_chat.as_deref();
        let visible = self.visible_right_indices(chat);
        if visible.is_empty() {
            let tab = self.right_panel.alloc_tab(RightTabKind::Launcher);
            self.right_panel.tabs.push(tab);
            self.right_panel.active = self.right_panel.tabs.len() - 1;
            return;
        }
        if teammate {
            // A tab that survived policy filtering keeps its identity even if
            // a hidden tab before it was removed.
            self.right_panel.active = active_id
                .and_then(|id| self.right_panel.tab_pos(id))
                .filter(|ix| visible.contains(ix))
                .unwrap_or(visible[0]);
        } else if !visible.contains(&self.right_panel.active) {
            self.right_panel.active = visible[0];
        }
    }

    pub(super) fn right_panel_active_kind(&self) -> Option<&RightTabKind> {
        let chat = self.current_chat.as_deref();
        self.right_panel
            .tabs
            .get(self.right_panel.active)
            .filter(|t| self.right_tab_visible(t, chat))
            .map(|t| &t.kind)
            .or_else(|| {
                self.right_panel
                    .tabs
                    .iter()
                    .find(|t| self.right_tab_visible(t, chat))
                    .map(|t| &t.kind)
            })
    }

    pub(super) fn has_right_browser_tab(&self, browser_id: u64) -> bool {
        self.right_panel
            .tabs
            .iter()
            .any(|t| t.kind == RightTabKind::Browser(browser_id))
    }

    pub(super) fn is_browser_tab_showing(&self, b_ix: usize) -> bool {
        self.right_panel_open()
            && self.browser.tabs.get(b_ix).is_some_and(|bt| {
                matches!(self.right_panel_active_kind(), Some(RightTabKind::Browser(id)) if *id == bt.id)
            })
    }

    pub(super) fn teammate_artifact_drawer_active(&self) -> bool {
        self.teammate_artifacts.owner.is_some()
    }

    pub(super) fn teammate_artifacts_owner(&self) -> Option<&str> {
        self.teammate_artifacts.owner.as_deref()
    }

    fn teammate_tab_allowed(&self, owner: &str, kind: &RightTabKind) -> bool {
        match kind {
            RightTabKind::Browser(id) => self.browser.tab_ix(*id)
                .is_some_and(|ix| self.browser.tabs[ix].owned_by_teammate_room(owner)),
            RightTabKind::Terminal(id) => self.terminal.tab_ix(id)
                .is_some_and(|ix| self.terminal.tabs[ix].teammate_owner() == Some(owner)),
            _ => kind.available_for_teammate(),
        }
    }

    pub(super) fn teammate_artifact_owner(&self) -> Option<&str> {
        let bot = self.active_bot()?;
        // Selection can change a frame before the inbox changes its active transcript.
        let here = super::main_route::allows_teammate_panel(
            self.main_route(), self.bots.selected_bot.as_deref() == Some(bot.id.as_str()),
        );
        if !here || self.settings_surface.is_open()
            || self.confirming_delete_chats.is_some()
            || self.state.confirming_delete_space.is_some()
        {
            return None;
        }
        let owner = self.teammate_artifacts.owner.as_deref()?;
        (self.current_chat.as_deref() == Some(owner)
            && self.state.active_tab.as_deref() == Some(owner)
            && self.state.chats.get(owner).is_some_and(|row| !row.tombstoned))
            .then_some(owner)
    }

    pub(super) fn right_panel_surface_allowed(&self) -> bool {
        self.right_panel_allowed() || self.teammate_artifact_owner().is_some()
    }

    /// A save acknowledged after entering a DM still belongs to the ordinary
    /// editor that issued it. Never apply it to a same-named file in the DM.
    pub(super) fn parked_regular_files(&mut self) -> Option<&mut super::files_panel::FilesPanel> {
        self.teammate_artifacts.main.as_mut().map(|(_, files)| files)
    }

    pub(super) fn sync_teammate_artifacts(
        &mut self,
        owner: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Also release parked user browser views when a non-current DM is removed.
        if owner == self.teammate_artifacts.owner {
            if self.browser.tabs.iter().any(|tab| tab.is_teammate_user_browser()
                && tab.artifact_owner().is_some_and(|id| self.state.chats.get(id).is_none_or(|row| row.tombstoned)))
            {
                for ix in (0..self.browser.tabs.len()).rev() {
                    let tab = &self.browser.tabs[ix];
                    if tab.is_teammate_user_browser() && tab.artifact_owner()
                        .is_some_and(|id| self.state.chats.get(id).is_none_or(|row| row.tombstoned))
                    {
                        self.teardown_browser_tab(ix, window, cx);
                    }
                }
                self.teammate_artifacts.rooms.retain(|id, _| {
                    self.state.chats.get(id).is_some_and(|row| !row.tombstoned)
                });
            }
            return;
        }
        self.end_right_panel_resize();
        self.browser.release_focus();
        let was_open = std::mem::replace(&mut self.right_panel.open, false);
        self.sync_quick_look_visibility(0.);
        self.right_panel.open = was_open;
        // Tell native views to yield before replacing their owner, even if
        // the next room starts with a preview of the same filename.
        for tab in &self.browser.tabs {
            if let Some(page) = &tab.native {
                page.set_shown(false);
            }
        }
        let retiring: Vec<_> = self.browser.tabs.iter().enumerate().filter_map(|(ix, tab)| {
            let id = tab.artifact_owner()?;
            let previous = self.teammate_artifacts.owner.as_deref() == Some(id);
            let deleted = self.state.chats.get(id).is_none_or(|row| row.tombstoned);
            (deleted || (previous && !tab.is_teammate_user_browser())).then_some(ix)
        }).collect();
        for ix in retiring.into_iter().rev() {
            self.teardown_browser_tab(ix, window, cx);
        }
        let incoming = owner.as_ref()
            .and_then(|id| self.teammate_artifacts.rooms.remove(id))
            .or_else(|| owner.is_none().then(|| self.teammate_artifacts.main.take()).flatten());
        let (mut panel, mut files) = incoming.unwrap_or_else(|| (
            RightPanel::new(cx.focus_handle()), super::files_panel::FilesPanel::new(window, cx)
        ));
        if owner.is_some() {
            // A selected reviewer should never open the workbench merely by switching rooms.
            panel.open = false;
            panel.expanded = false;
            panel.expand_from = 0.;
            panel.expand_anim = None;
            panel.pending_terminal_launcher = None;
        }
        files.resume_room();
        let old_panel = std::mem::replace(&mut self.right_panel, panel);
        let old_files = std::mem::replace(&mut self.files, files);
        if let Some(old) = &self.teammate_artifacts.owner {
            self.teammate_artifacts.rooms.insert(old.clone(), (old_panel, old_files));
        } else {
            self.teammate_artifacts.main = Some((old_panel, old_files));
        }
        self.teammate_artifacts.rooms.retain(|id, _| {
            self.state.chats.get(id).is_some_and(|row| !row.tombstoned)
        });
        self.teammate_artifacts.owner = owner;
        // Surface an agent browser tab that started while this DM was not open.
        if let Some(owner) = self.teammate_artifacts.owner.clone()
            && let Some(ix) = self.agent_tab_ix(&owner)
        {
            let bid = self.browser.tabs[ix].id;
            if !self.has_right_browser_tab(bid) {
                self.right_ensure_kind(RightTabKind::Browser(bid), false, false, None, cx);
            }
        }
        self.right_panel.skip_tab_transition();
        self.right_panel_anim = None;
        self.right_panel_from = f32::from(u8::from(self.right_panel.open));
    }

    /// Only an ordinary conversation can mount the general workbench.
    pub(super) fn right_panel_allowed(&self) -> bool {
        self.current_chat.is_some()
            && self.main_route().allows_right_panel()
            && !self.settings_surface.is_open()
            && self.confirming_delete_chats.is_none()
            && self.state.confirming_delete_space.is_none()
    }

    /// The pane's full width for this window: the dragged width or a share of
    /// the window, independent of the left sidebar so toggling the sidebar
    /// never shifts the right panel.
    pub(super) fn right_panel_width(&self, window: &Window) -> f32 {
        let viewport = f32::from(window.viewport_size().width);
        self.clamp_current_drawer_width(self.right_panel.width.unwrap_or(viewport * DEFAULT_SHARE), viewport)
    }

    pub(super) fn teammate_panel_compact(&self, viewport: f32) -> bool {
        self.teammate_artifact_owner().is_some()
            && compact_teammate_panel(viewport, self.state.sidebar_width() * self.sidebar_open_now())
    }

    fn clamp_current_drawer_width(&self, desired: f32, viewport: f32) -> f32 {
        if self.teammate_panel_compact(viewport) {
            return viewport;
        }
        if self.teammate_artifact_owner().is_some() {
            let sidebar = self.state.sidebar_width() * self.sidebar_open_now();
            // The teammate name and composer are still usable on narrow splits.
            desired.clamp(DM_MIN_DRAWER, (viewport - sidebar - DM_MIN_CHAT).max(DM_MIN_DRAWER)).round()
        } else {
            clamp_right_panel_width(desired, viewport)
        }
    }

    /// Dev: set the pane width (None: the default share); returns the old one.
    pub(super) fn dev_set_right_panel_width(&mut self, width: Option<f32>) -> Option<f32> {
        std::mem::replace(&mut self.right_panel.width, width)
    }

    pub(super) fn right_panel_resize_active(&self) -> bool {
        self.right_panel
            .resize
            .as_ref()
            .is_some_and(|r| r.width.is_some())
    }

    #[cfg(debug_assertions)]
    pub(super) fn right_panel_resize_state(&self) -> &'static str {
        if self.right_panel_resize_active() {
            "dragging"
        } else if self.right_panel.resize.is_some() {
            "pressed"
        } else {
            "idle"
        }
    }

    /// Pressing the handle doesn't change the width or freeze Chromium.
    fn begin_right_panel_resize(&mut self, x: f32, window: &Window) {
        self.end_right_panel_resize();
        if !self.right_panel_open()
            || self.right_panel_toggling()
            || self.right_panel_expanding()
            || self.right_panel_expanded()
        {
            return;
        }
        let viewport = f32::from(window.viewport_size().width);
        let width = self.right_panel_width(window);
        self.right_panel.resize = Some(PanelResize {
            press_x: x,
            grab: x - (viewport - width),
            original_override: self.right_panel.width,
            original_width: width,
            width: None,
            page: None,
        });
    }

    pub(super) fn end_right_panel_resize(&mut self) -> bool {
        let Some(resize) = self.right_panel.resize.take() else {
            return false;
        };
        if let Some(page) = resize.page.and_then(|page| page.upgrade()) {
            page.set_resizing(false);
            if resize
                .width
                .is_some_and(|width| width != resize.original_width)
            {
                page.arm_layout();
            }
        }
        true
    }

    fn drag_right_panel_edge(&mut self, event: &MouseMoveEvent, window: &Window) -> bool {
        if event.pressed_button != Some(MouseButton::Left) || !self.right_panel_open() {
            return self.end_right_panel_resize();
        }
        let viewport = f32::from(window.viewport_size().width);
        let x = f32::from(event.position.x);
        let current = self.right_panel_width(window);
        let Some(resize) = &self.right_panel.resize else {
            return false;
        };
        let width = self.clamp_current_drawer_width(viewport - (x - resize.grab), viewport);
        let starting = resize.width.is_none();
        if width == current || (starting && (x - resize.press_x).abs() <= RESIZE_DRAG_SLOP) {
            return false;
        }
        if starting
            && matches!(
                self.right_panel_active_kind(),
                Some(super::right_panel::RightTabKind::Browser(_))
            )
            && let Some(page) = self.browser.active_native_page()
        {
            page.set_resizing(true);
            if let Some(resize) = &mut self.right_panel.resize {
                resize.page = Some(std::rc::Rc::downgrade(&page));
            }
        }
        let Some(resize) = &mut self.right_panel.resize else {
            return false;
        };
        resize.width = Some(width);
        self.right_panel.width = if width == resize.original_width {
            resize.original_override
        } else {
            Some(width)
        };
        true
    }

    /// Capture the gesture independently of the divider's hitbox. A release
    /// over Chromium or outside the window still clears it when delivered.
    pub(super) fn right_panel_resize_listeners(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let weak = cx.entity().downgrade();
        gpui::canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let move_target = weak.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase == gpui::DispatchPhase::Capture
                        && let Some(view) = move_target.upgrade()
                        && view.read(cx).right_panel.resize.is_some()
                    {
                        view.update(cx, |this, cx| {
                            if this.drag_right_panel_edge(event, window) {
                                cx.notify();
                            }
                            if this.right_panel_resize_active() {
                                cx.stop_propagation();
                            }
                        });
                    }
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    if phase == gpui::DispatchPhase::Capture
                        && event.button == MouseButton::Left
                        && let Some(view) = weak.upgrade()
                        && view.read(cx).right_panel.resize.is_some()
                    {
                        view.update(cx, |this, cx| {
                            if this.end_right_panel_resize() {
                                cx.stop_propagation();
                                cx.notify();
                            }
                        });
                    }
                });
            },
        )
        .absolute()
        .size_0()
    }

    /// The drag handle on the pane's left edge.
    pub(super) fn render_right_panel_edge(
        &mut self,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let active = self.right_panel_resize_active();
        div()
            .id("browser-resize-handle")
            .absolute()
            .top_0()
            .bottom_0()
            .left_0()
            .w(zpx(6.))
            .cursor_col_resize()
            .child(
                div()
                    .w(zpx(2.))
                    .h_full()
                    .when(active, |d| d.bg(c(t.accent)))
                    .when(!active, |d| d.hover(|s| s.bg(c(t.border)))),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    if event.click_count >= 2 {
                        this.end_right_panel_resize();
                        let changed = this.right_panel.width.is_some();
                        this.right_panel.width = None;
                        if changed && let Some(page) = this.browser.active_native_page() {
                            page.arm_layout();
                        }
                    } else {
                        this.begin_right_panel_resize(f32::from(event.position.x), window);
                    }
                    cx.notify();
                }),
            )
    }

    pub(super) fn right_panel_expanded(&self) -> bool {
        self.right_panel.expanded
    }

    pub(super) fn right_panel_expanded_fraction(&self) -> f32 {
        if self.reduced() {
            return if self.right_panel.expanded { 1. } else { 0. };
        }
        let Some((at, _)) = self.right_panel.expand_anim else {
            return if self.right_panel.expanded { 1. } else { 0. };
        };
        let target = if self.right_panel.expanded { 1. } else { 0. };
        let dur = self.right_panel_expand_duration();
        let elapsed = self.slide_elapsed(at);
        if self.right_panel.browser_expand_motion {
            super::browser_panel::browser_glide(self.right_panel.expand_from, target, elapsed, dur)
        } else {
            expand_progress(self.right_panel.expand_from, target, elapsed, dur)
        }
    }

    pub(super) fn right_panel_expand_duration(&self) -> Duration {
        let target = if self.right_panel.expanded { 1. } else { 0. };
        if self.right_panel.browser_expand_motion {
            super::browser_panel::browser_glide_duration(self.right_panel.expand_from, target)
        } else {
            expand_duration(self.right_panel.expand_from, target)
        }
    }

    pub(super) fn right_panel_expanding(&self) -> bool {
        !self.reduced()
            && self
                .right_panel
                .expand_anim
                .is_some_and(|(at, _)| self.slide_elapsed(at) < self.right_panel_expand_duration())
    }

    /// ⌘⇧F and the header expand button: grow the active right side panel over
    /// the whole window, or restore it to its side column.
    pub(super) fn toggle_right_panel_expand(&mut self, cx: &mut Context<Self>) {
        self.toggle_right_panel_expand_with_motion(false, cx);
    }

    pub(super) fn toggle_right_panel_expand_from_key(&mut self, cx: &mut Context<Self>) {
        self.toggle_right_panel_expand_with_motion(true, cx);
    }

    fn toggle_right_panel_expand_with_motion(&mut self, from_key: bool, cx: &mut Context<Self>) {
        if !self.right_panel_open() || self.right_panel_toggling() {
            return;
        }
        let current = self.right_panel_expanded_fraction();
        let reversing = self.right_panel_expanding();
        self.end_right_panel_resize();
        let reduced = self.reduced();
        let browser = matches!(
            self.right_panel_active_kind(),
            Some(RightTabKind::Browser(_))
        );
        let chat_canvas = self.right_panel_active_kind()
            .is_some_and(|kind| self.right_tab_hosts_chat(kind));
        let reduced = reduced || (browser && from_key);
        let rp = &mut self.right_panel;
        rp.browser_expand_motion = browser;
        rp.browser_expand_reversed = browser && reversing;
        rp.expanded = !rp.expanded;
        rp.design_chat.mark_pointer_enter(
            rp.expanded && chat_canvas && !from_key && !reduced,
            self.chat_gen,
        );
        rp.expand_from = current;
        let n = rp.expand_anim.map_or(1, |(_, n)| n + 1);
        let motion = (Instant::now(), n);
        rp.expand_anim = (!reduced).then_some(motion);
        rp.browser_recovery_at = (browser && !reduced).then_some(motion.0);
        if reduced {
            cx.notify();
            return;
        }
        // Only a pointer drag freezes Chromium. A timed expansion gives it
        // its destination layout on the first frame instead.
        let duration = self.right_panel_expand_duration();
        let recovery_tab = browser
            .then(|| match self.right_panel_active_kind() {
                Some(RightTabKind::Browser(id)) => Some(*id),
                _ => None,
            })
            .flatten();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(duration).await;
            let _ = this.update(cx, |this, cx| {
                // Closing/reopening can reset the generation. Check the
                // start time too, so a stale callback cannot end a new glide.
                if this.right_panel.expand_anim == Some(motion) {
                    this.right_panel.expand_anim = None;
                    if reversing
                        && let Some(tab_id) = recovery_tab
                        && this.right_panel_active_kind() == Some(&RightTabKind::Browser(tab_id))
                        && let Some(page) = this.browser.active_native_page()
                    {
                        page.finish_panel_layout();
                    }
                    cx.notify();
                }
            });
            let Some(tab_id) = recovery_tab else { return };
            for delay in [180, 310, 240] {
                cx.background_executor()
                    .timer(Duration::from_millis(delay))
                    .await;
                let keep = this.update(cx, |this, cx| {
                    if this.right_panel.browser_recovery_at != Some(motion.0)
                        || !this.right_panel_open()
                        || this.reduced()
                        || this.right_panel_active_kind() != Some(&RightTabKind::Browser(tab_id))
                    {
                        return false;
                    }
                    if let Some(page) = this.browser.active_native_page()
                        && page.panel_overlay_active()
                    {
                        if delay == 180 {
                            page.recover_panel_paint();
                        }
                        if delay == 240 {
                            let _ = page.panel_frame(false);
                        }
                        // Request a fresh root render even if GPUI retained
                        // the viewport after its last paint.
                        cx.notify();
                        return true;
                    }
                    false
                });
                if !matches!(keep, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    pub(super) fn toggle_right_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.right_panel_surface_allowed() {
            return;
        }
        if self.right_panel.open {
            self.close_right_panel(window, cx);
        } else {
            self.open_right_panel(window, cx);
        }
    }

    pub(super) fn open_right_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.right_panel_surface_allowed() || self.right_panel.open {
            return;
        }
        self.normalize_right_tabs();
        self.update_right_panel_anim();
        let rp = &mut self.right_panel;
        rp.tips.clear();
        rp.open = true;
        rp.expanded = false;
        rp.expand_from = 0.;
        rp.expand_anim = None;
        rp.settled_tab_id = rp.next_id;
        self.sync_active_right_tab_on_enter(Some(window), cx);
        self.schedule_right_panel_settle(cx);
        cx.notify();
    }

    pub(super) fn design_inline_text_focused(&self, window: &Window, cx: &gpui::App) -> bool {
        self.right_panel
            .design_editor
            .as_ref()
            .is_some_and(|(owner, editor)| {
                self.current_chat.as_deref() == Some(owner.as_str())
                    && editor.read(cx).inline_text_focused(window, cx)
            })
    }

    pub(super) fn finish_design_board_switch(
        &mut self,
        next_chat: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pending = settle_design_editor(
            &mut self.right_panel.design_editor,
            &mut self.right_panel.unsaved_design_editors,
            next_chat,
            |editor| {
                editor.update(cx, |editor, cx| {
                    editor.end_interaction(Some(window), cx);
                    editor.has_unsaved_changes()
                })
            },
        );
        if pending {
            self.report(
                "Design Frames could not save",
                "Your edits are still on the previous chat's board in this window.",
            );
        }
        if self.right_panel.design_editor.is_none() {
            self.right_panel.design_editor_sub = None;
        }
    }

    pub(super) fn design_frames_panel_visible(&self) -> bool {
        self.right_panel_open()
            && self.right_panel_active_kind() == Some(&RightTabKind::DesignFrames)
    }

    pub(super) fn set_design_hover_highlight(
        &mut self,
        frame: Option<&keel_proto::design_frames::FrameRef>,
        cx: &mut Context<Self>,
    ) {
        let Some(owner) = self.current_chat.clone() else {
            return;
        };
        let Some(editor) = self.existing_design_editor(&owner) else {
            return;
        };
        let target = frame
            .filter(|f| f.belongs_to_chat(&owner))
            .map(|f| f.target_node_id());
        editor.update(cx, |editor, cx| editor.set_chat_highlight(target, cx));
    }

    pub(super) fn close_right_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.right_panel.open {
            return;
        }
        self.end_right_panel_resize();
        if let Some((_, editor)) = &self.right_panel.design_editor {
            editor.update(cx, |editor, cx| editor.end_interaction(Some(window), cx));
        }
        self.update_right_panel_anim();
        let rp = &mut self.right_panel;
        rp.tips.clear();
        rp.open = false;
        rp.skip_tab_transition();
        rp.expanded = false;
        rp.expand_from = 0.;
        rp.expand_anim = None;
        self.browser.release_focus();
        for tab in &self.browser.tabs {
            if let Some(page) = &tab.native {
                page.set_resizing(false);
                page.set_shown(false);
            }
        }
        self.composer.update(cx, |s, cx| s.focus(window, cx));
        self.schedule_browser_park(cx);
        self.schedule_right_panel_settle(cx);
        cx.notify();
    }

    fn schedule_right_panel_settle(&self, cx: &mut Context<Self>) {
        let settle = self.right_panel_duration();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(settle + Duration::from_millis(20))
                .await;
            let _ = this.update(cx, |_, cx| {
                cx.notify();
            });
        })
        .detach();
    }

    /// Synchronize backing state and focus whenever the right panel opens or
    /// its active tab changes.
    pub(super) fn sync_active_right_tab_on_enter(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.end_right_panel_resize();
        self.normalize_right_tabs();
        let kind = self.right_panel_active_kind().cloned();
        let mut window = window;
        if kind != Some(RightTabKind::DesignFrames)
            && let Some((_, editor)) = &self.right_panel.design_editor
        {
            editor.update(cx, |editor, cx| {
                editor.end_interaction(window.as_deref_mut(), cx)
            });
        }
        let is_browser = matches!(kind, Some(RightTabKind::Browser(_)));
        if !is_browser {
            self.browser.release_focus();
            for tab in &self.browser.tabs {
                if let Some(native) = &tab.native {
                    native.set_shown(false);
                }
            }
        }
        match kind {
            Some(RightTabKind::Launcher) | None => {
                if let Some(window) = window {
                    window.focus(&self.right_panel.focus, cx);
                }
            }
            Some(RightTabKind::Changes) => {
                self.files.tab = FilesTab::Changes;
                self.files_sync_chat(cx);
                self.files_refresh(cx);
                if let Some(window) = window {
                    window.focus(&self.files.focus, cx);
                }
            }
            Some(RightTabKind::File) => {
                self.files.tab = FilesTab::Files;
                self.files_sync_chat(cx);
                self.files_refresh(cx);
                if let Some(window) = window {
                    window.focus(&self.files.focus, cx);
                }
            }
            Some(RightTabKind::DesignFrames) => {
                if let Some(window) = window
                    && let Some(editor) = self.design_editor(window, cx)
                {
                    editor.update(cx, |editor, cx| editor.focus(window, cx));
                }
            }
            Some(RightTabKind::Subagents) => {
                if let Some(window) = window {
                    window.focus(&self.right_panel.focus, cx);
                }
            }
            Some(RightTabKind::Sidechat(id)) => {
                if let Some(window) = window {
                    self.focus_sidechat(&id, window, cx);
                }
            }
            Some(RightTabKind::Plan(row_id)) => {
                self.plan_panel.row_id = Some(row_id);
                if let Some(window) = window {
                    window.focus(&self.right_panel.focus, cx);
                }
            }
            Some(RightTabKind::Browser(id)) => {
                if let Some(b_ix) = self.browser.tab_ix(id) {
                    if let Some(window) = window {
                        self.activate_tab(b_ix, window, cx);
                    } else {
                        self.browser.active = b_ix;
                        self.sync_browser_address_deferred(b_ix, cx);
                    }
                }
            }
            Some(RightTabKind::Terminal(id)) => {
                if let Some(t_ix) = self.terminal.tab_ix(&id) {
                    self.terminal.active = t_ix;
                }
                if let Some(window) = window {
                    window.focus(&self.terminal.focus, cx);
                }
            }
        }
    }

    fn sync_browser_address_deferred(&mut self, b_ix: usize, cx: &mut Context<Self>) {
        let Some(id) = self.browser.tabs.get(b_ix).map(|tab| tab.id) else { return; };
        let handle = self.browser.handle;
        let weak = cx.entity().downgrade();
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, cx| {
                let _ = weak.update(cx, |this, cx| {
                    // The tab may have moved, been closed, or yielded the window to
                    // another conversation before this callback runs.
                    let Some(ix) = this.browser.tab_ix(id) else { return; };
                    if this.browser.active != ix || !this.is_browser_tab_showing(ix) { return; }
                    let url = this.browser.tabs[ix].page.url.clone().unwrap_or_default();
                    this.browser.address.update(cx, |s, cx| s.set_value(url, window, cx));
                    this.unpark_tab(ix, window, cx);
                    cx.notify();
                });
            });
        });
    }

    /// True if `tabs` holds only the single initial untouched Launcher.
    fn has_only_untouched_launcher(&self) -> bool {
        self.right_panel.tabs.len() == 1 && self.right_panel.tabs[0].kind == RightTabKind::Launcher
    }

    /// Ensure `kind` has a tab in `right_panel.tabs`; returns its `RightTab.id`.
    /// When `replace_launcher` is true, replaces an active Launcher (or the
    /// lone untouched Launcher) instead of accumulating extra Launcher pills.
    pub(super) fn right_ensure_kind(
        &mut self,
        kind: RightTabKind,
        activate: bool,
        replace_launcher: bool,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> u64 {
        if self.teammate_artifacts.owner.as_deref()
            .is_some_and(|owner| !self.teammate_tab_allowed(owner, &kind))
        {
            return 0;
        }
        self.normalize_right_tabs();
        let active_is_launcher = self
            .right_panel
            .tabs
            .get(self.right_panel.active)
            .is_some_and(|t| t.kind == RightTabKind::Launcher);
        let can_replace =
            replace_launcher && (active_is_launcher || self.has_only_untouched_launcher());

        if let Some(existing_ix) = self.right_panel.tabs.iter().position(|t| t.kind == kind) {
            let existing_id = self.right_panel.tabs[existing_ix].id;
            if can_replace && self.right_panel.active != existing_ix {
                let drop_ix = if active_is_launcher {
                    self.right_panel.active
                } else {
                    0
                };
                if drop_ix < self.right_panel.tabs.len()
                    && self.right_panel.tabs[drop_ix].kind == RightTabKind::Launcher
                {
                    self.right_panel.tabs.remove(drop_ix);
                    if drop_ix < self.right_panel.active {
                        self.right_panel.active -= 1;
                    }
                }
            }
            if activate {
                let target_ix = self.right_panel.tab_pos(existing_id).unwrap_or(0);
                self.right_panel.active = target_ix;
                self.sync_active_right_tab_on_enter(window, cx);
            }
            cx.notify();
            return existing_id;
        }

        let id = if can_replace {
            let slot = if active_is_launcher {
                self.right_panel.active
            } else {
                0
            };
            self.right_panel.tabs[slot].kind = kind;
            if activate {
                self.right_panel.active = slot;
            }
            self.right_panel.tabs[slot].id
        } else {
            let tab = self.right_panel.alloc_tab(kind);
            let id = tab.id;
            self.right_panel.tabs.push(tab);
            if activate {
                self.right_panel.active = self.right_panel.tabs.len() - 1;
            }
            id
        };

        if activate {
            self.right_panel.nav_seq = self.right_panel.nav_seq.wrapping_add(1);
            self.sync_active_right_tab_on_enter(window, cx);
        }
        cx.notify();
        id
    }

    /// Open the right side panel (if shut) directly onto `kind`, running tab
    /// entry setup once for `kind` cleanly.
    pub(super) fn open_right_tab(
        &mut self,
        kind: RightTabKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dm = self.teammate_artifact_owner();
        if !self.right_panel_allowed()
            && !dm.is_some_and(|owner| self.teammate_tab_allowed(owner, &kind))
        {
            return;
        }
        let replace_launcher = dm.is_none();
        if !self.right_panel.open {
            self.right_ensure_kind(kind, true, replace_launcher, None, cx);
            self.open_right_panel(window, cx);
        } else {
            self.right_ensure_kind(kind, true, replace_launcher, Some(window), cx);
        }
    }

    /// A transcript click is still dispatching; switch the pane after it
    /// has completed, in the same window as the clicked tag.
    pub(super) fn defer_open_design_frame(
        owner: gpui::WeakEntity<Self>,
        handle: gpui::AnyWindowHandle,
        frame: keel_proto::design_frames::FrameRef,
        cx: &mut gpui::App,
    ) {
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, cx| {
                owner.update(cx, |view, cx| {
                    view.open_design_frame_result(&frame, window, cx)
                })
            });
        });
    }

    pub(super) fn open_design_frame_result(
        &mut self,
        frame: &keel_proto::design_frames::FrameRef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.right_panel_surface_allowed() {
            self.report(
                "Could not open the design frame",
                "the right panel is unavailable here.",
            );
            cx.notify();
            return;
        }
        if frame.board_chat_id.is_none() {
            if self.teammate_artifact_owner().is_some() {
                self.report("Could not open the design frame", "This frame is not on this conversation’s board.");
                cx.notify();
                return;
            }
            self.show_shared_board_archive(window, cx);
            return;
        }
        if !self
            .current_chat
            .as_deref()
            .is_some_and(|chat| frame.belongs_to_chat(chat))
        {
            self.report(
                "Could not open the design frame",
                "This frame belongs to another chat’s board.",
            );
            cx.notify();
            return;
        }
        let Some(editor) = self.design_editor(window, cx) else {
            return;
        };
        if let Err(reason) =
            editor.update(cx, |editor, cx| editor.open_design_frame(frame, window, cx))
        {
            self.report("Could not open the design frame", reason);
            cx.notify();
            return;
        }
        self.right_panel.pending_terminal_launcher = None;
        self.open_right_tab(RightTabKind::DesignFrames, window, cx);
    }

    fn show_shared_board_archive(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if !crate::design_frames::shared_board_exists(&self.state.data_dir) {
            self.report(
                "Could not open the design frame",
                "This link belonged to the old shared board, which isn’t available here.",
            );
            cx.notify();
            return;
        }
        let archive = crate::design_frames::shared_board_path(&self.state.data_dir);
        self.confirm_reveal_shared_board_archive(archive, cx);
    }

    /// Open or focus the right side panel's Subagents tab.
    pub(super) fn open_subagents_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_right_tab(RightTabKind::Subagents, window, cx);
    }

    /// Open the right side panel directly onto a specific subagent's detail
    /// session (e.g. when clicking an inline subagent row in the main chat).
    pub(super) fn open_subagent_in_panel(
        &mut self,
        subagent_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let was_open_on_subagents = self.right_panel.open
            && matches!(
                self.right_panel_active_kind(),
                Some(RightTabKind::Subagents)
            );
        if !was_open_on_subagents {
            self.open_right_tab(RightTabKind::Subagents, window, cx);
            // Panel itself is sliding in; jump straight to the selected detail.
            self.subagent_open = Some(subagent_id.to_string());
            self.subagent_drill = None;
            cx.notify();
        } else {
            self.open_subagent_session(subagent_id, cx);
        }
    }

    /// Ensure an existing visible Browser tab or claim/push one, then activate.
    pub(super) fn right_open_or_focus_browser(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.normalize_right_tabs();
        let chat = self.current_chat.as_deref();
        // Prefer an already visible browser tab for this chat (agent first if any).
        let existing_browser = self
            .right_panel
            .tabs
            .iter()
            .filter_map(|t| match t.kind {
                RightTabKind::Browser(id) if self.right_tab_visible(t, chat) => {
                    if self.browser.tab_ix(id).is_some_and(|ix| self.browser.tabs[ix].modeling_chat.is_some()) {
                        return None;
                    }
                    let is_agent = self
                        .browser
                        .tab_ix(id)
                        .is_some_and(|ix| self.browser.tabs[ix].is_agent());
                    Some((id, is_agent))
                }
                _ => None,
            })
            .max_by_key(|(_, is_agent)| *is_agent)
            .map(|(id, _)| id);

        let browser_id = existing_browser.unwrap_or_else(|| self.acquire_user_browser_tab());
        self.open_right_tab(RightTabKind::Browser(browser_id), window, cx);
    }

    pub(super) fn acquire_user_browser_tab(&mut self) -> u64 {
        if let Some(ix) = self
            .browser
            .tabs
            .iter()
            .position(|t| t.is_empty_scratch() && !self.has_right_browser_tab(t.id))
        {
            return self.browser.tabs[ix].id;
        }
        let ix = self.browser.push_tab();
        self.browser.tabs[ix].id
    }

    /// + button and ⌘T inside the right panel: focus or open a Launcher tab.
    pub(super) fn right_new_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.right_panel_surface_allowed() {
            return;
        }
        let was_open = self.right_panel.open;
        if !was_open {
            self.open_right_panel(window, cx);
        }
        self.normalize_right_tabs();
        if matches!(self.right_panel_active_kind(), Some(RightTabKind::Launcher)) {
            window.focus(&self.right_panel.focus, cx);
            cx.notify();
            return;
        }
        let chat = self.current_chat.as_deref();
        if let Some(ix) = self
            .right_panel
            .tabs
            .iter()
            .position(|t| t.kind == RightTabKind::Launcher && self.right_tab_visible(t, chat))
        {
            self.right_panel.active = ix;
        } else {
            let tab = self.right_panel.alloc_tab(RightTabKind::Launcher);
            self.right_panel.tabs.push(tab);
            self.right_panel.active = self.right_panel.tabs.len() - 1;
        }
        if !was_open {
            self.right_panel.settled_tab_id = self.right_panel.next_id;
        }
        self.right_panel.nav_seq = self.right_panel.nav_seq.wrapping_add(1);
        self.sync_active_right_tab_on_enter(Some(window), cx);
        cx.notify();
    }

    /// Only the user-opened launcher can enter a teammate workbench.
    /// Window-global browser/terminal shortcuts keep the regular-chat policy.
    fn teammate_launcher_unavailable(&self, action: LauncherAction) -> Option<&'static str> {
        let owner = self.teammate_artifact_owner()?;
        match action {
            LauncherAction::Terminal if !self.can_launch_teammate_terminal() =>
                Some("A terminal requires this conversation’s local working folder."),
            LauncherAction::File if !self.state.chats.get(owner)
                .is_some_and(|row| std::path::Path::new(&row.cwd).is_absolute()) =>
                    Some("This conversation has no local working folder."),
            _ => None,
        }
    }

    /// Activate a row in the right panel launcher.
    pub(super) fn right_launch(
        &mut self,
        action: LauncherAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.right_panel_surface_allowed() {
            return;
        }
        if !action.visible_in(self.teammate_artifact_drawer_active(), true) {
            return;
        }
        if let Some(reason) = self.teammate_launcher_unavailable(action) {
            self.report("Unavailable in this conversation", reason);
            cx.notify();
            return;
        }
        let was_open = self.right_panel.open;
        if !was_open {
            self.open_right_panel(window, cx);
        }
        match action {
            LauncherAction::DesignFrames => {
                self.right_panel.pending_terminal_launcher = None;
                self.right_ensure_kind(RightTabKind::DesignFrames, true, true, Some(window), cx);
            }
            LauncherAction::Modeling => {
                self.right_panel.pending_terminal_launcher = None;
                self.open_modeling_canvas(window, cx);
            }
            LauncherAction::Changes => {
                self.right_panel.pending_terminal_launcher = None;
                self.right_ensure_kind(RightTabKind::Changes, true, true, Some(window), cx);
            }
            LauncherAction::File => {
                self.right_panel.pending_terminal_launcher = None;
                self.right_ensure_kind(RightTabKind::File, true, true, Some(window), cx);
            }
            LauncherAction::Browser => {
                self.right_panel.pending_terminal_launcher = None;
                let bid = if let Some(owner) = self.teammate_artifact_owner().map(str::to_owned) {
                    let Some(id) = self.acquire_teammate_user_browser_tab(&owner) else { return; };
                    id
                } else {
                    self.acquire_user_browser_tab()
                };
                self.right_ensure_kind(RightTabKind::Browser(bid), true, true, Some(window), cx);
            }
            LauncherAction::Sidechat => {
                self.right_panel.pending_terminal_launcher = None;
                self.launch_sidechat(window, cx);
            }
            LauncherAction::Terminal if self.teammate_artifact_owner().is_some() => {
                self.launch_teammate_terminal(window, cx);
            }
            LauncherAction::Terminal => {
                let replace_id = self
                    .right_panel
                    .tabs
                    .get(self.right_panel.active)
                    .filter(|t| t.kind == RightTabKind::Launcher)
                    .map(|t| t.id);
                self.right_panel.pending_terminal_launcher = replace_id;
                self.new_terminal(cx);
            }
        }
        if !was_open {
            self.right_panel.settled_tab_id = self.right_panel.next_id;
        }
    }

    pub(super) fn right_activate_tab_id(
        &mut self,
        tab_id: u64,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let Some(ix) = self.right_panel.tab_pos(tab_id) else {
            return;
        };
        self.right_panel.active = ix;
        self.right_panel.nav_seq = self.right_panel.nav_seq.wrapping_add(1);
        self.sync_active_right_tab_on_enter(window, cx);
        cx.notify();
    }

    pub(super) fn right_close_tab_id(
        &mut self,
        tab_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pos) = self.right_panel.tab_pos(tab_id) else {
            return;
        };
        let kind = self.right_panel.tabs[pos].kind.clone();
        match kind {
            RightTabKind::File => {
                if self.files.dirty() {
                    self.files
                        .mark_selected_dirty_error("Save or discard your edits first.");
                    self.right_activate_tab_id(tab_id, Some(window), cx);
                    return;
                }
            }
            RightTabKind::Browser(bid) => {
                if let Some(b_ix) = self.browser.tab_ix(bid) {
                    self.teardown_browser_tab(b_ix, window, cx);
                }
            }
            RightTabKind::Terminal(tid) => {
                if let Some(t_ix) = self.terminal.tab_ix(&tid) {
                    self.teardown_terminal_tab(t_ix, cx);
                }
            }
            RightTabKind::Launcher
            | RightTabKind::Changes
            | RightTabKind::DesignFrames
            | RightTabKind::Subagents
            | RightTabKind::Plan(_)
            | RightTabKind::Sidechat(_) => {}
        }

        let was_active = pos == self.right_panel.active;
        let chat = self.current_chat.as_deref();
        let vis_before = self.visible_right_indices(chat);
        let vis_pos = vis_before.iter().position(|&i| i == pos);

        self.right_panel.tabs.remove(pos);
        self.browser.spinners.remove(&tab_id);
        if pos < self.right_panel.active {
            self.right_panel.active -= 1;
        }

        let chat = self.current_chat.as_deref();
        let vis_after = self.visible_right_indices(chat);
        if vis_after.is_empty() {
            self.close_right_panel(window, cx);
            return;
        }

        if was_active || self.right_panel.active >= self.right_panel.tabs.len() {
            let next_vis_ix = vis_pos.map(|vp| vp.min(vis_after.len() - 1)).unwrap_or(0);
            self.right_panel.active = vis_after[next_vis_ix];
            self.right_panel.nav_seq = self.right_panel.nav_seq.wrapping_add(1);
            self.sync_active_right_tab_on_enter(Some(window), cx);
        }
        cx.notify();
    }

    pub(super) fn right_close_active_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.normalize_right_tabs();
        let chat = self.current_chat.as_deref();
        let visible = self.visible_right_indices(chat);
        let Some(tab) = self.right_panel.tabs.get(self.right_panel.active) else {
            return;
        };
        // On the lone Launcher home screen there is no close pill; keep the panel intact.
        if visible.len() == 1 && tab.kind == RightTabKind::Launcher {
            return;
        }
        let id = tab.id;
        self.right_close_tab_id(id, window, cx);
    }

    /// Aggregated background activity indicator for the closed header button:
    /// `(color, bright, tooltip_hint)`.
    pub(super) fn right_panel_activity(&self, t: Tokens) -> Option<(u32, bool, &'static str)> {
        if self.teammate_artifact_drawer_active() {
            // Only this room's own agent browser tab lights up the dot.
            return self
                .teammate_artifact_owner()
                .and_then(|owner| self.browser_in_background_for(Some(owner)))
                .map(|recent| (t.info, recent, "Agent using browser"));
        }
        if self.active_subagent_count() > self.running_subagent_count() {
            return Some((t.warning, true, "Subagent waiting for input"));
        }
        if self.running_subagent_count() > 0 {
            return Some((t.accent, true, "Subagents running"));
        }
        if self.terminal.busy {
            return Some((t.accent, true, "Terminal command running"));
        }
        self.browser_in_background()
            .map(|recent| (t.info, recent, "Agent using browser"))
    }

    /// Render the unified right side panel: spacer + sliding/expanding surface
    /// containing top tabs, actions, resize handle, and active tab body.
    pub(super) fn render_right_panel(
        &mut self,
        t: Tokens,
        dark: bool,
        design_dock: Option<bool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        // Don't insert a launcher while the last tab's empty panel slides away.
        // Opening the panel again will normalize the tabs as usual.
        let closing_empty = !self.right_panel.open && self.right_panel_active_kind().is_none();
        if !closing_empty {
            if !self.teammate_artifact_drawer_active() {
                self.follow_chat_tab(window, cx);
            }
            self.normalize_right_tabs();
        }

        use super::main_route::MainRoute;
        let route = self.main_route();
        let allowed = self.right_panel_surface_allowed();
        let open = self.right_panel.open && allowed;
        // The regular chat-to-hero handoff may animate the outgoing drawer;
        // standalone workspaces must never paint that conversation's shell.
        let toggling =
            (matches!(route, MainRoute::Chat | MainRoute::NewChat) || self.teammate_artifact_owner().is_some()) && self.right_panel_toggling();
        if !open {
            self.end_right_panel_resize();
        }

        let expanding = self.right_panel_expanding();
        let motion = self.right_panel.expand_anim.filter(|_| expanding);
        let animate_browser = open && !self.reduced();
        let native_allowed = allowed && !self.has_blocking_overlay();
        let active_browser_id = match self.right_panel_active_kind() {
            Some(RightTabKind::Browser(id)) => Some(*id),
            _ => None,
        };
        for tab in &self.browser.tabs {
            if let Some(native) = &tab.native {
                let shown = native_allowed
                    && active_browser_id == Some(tab.id)
                    && (open || toggling)
                    && tab.page.url.is_some()
                    && tab.error.is_none();
                native.set_panel_motion(
                    shown && animate_browser,
                    motion.map(|(at, _)| at),
                    expanding && self.right_panel.browser_expand_reversed,
                );
                // Background agents can keep a page alive while the panel is
                // hidden. They do not retain native input ownership.
                if !native_allowed {
                    native.focus_parent();
                }
                native.set_shown(shown);
            }
        }

        if !open && !toggling {
            self.sync_quick_look_visibility(0.);
            return Vec::new();
        }

        let fraction = self.right_panel_expanded_fraction();
        let expanded = self.right_panel.expanded;
        let viewport = f32::from(window.viewport_size().width);
        let full = self.right_panel_width(window);
        let current_w = (full + (viewport - full) * fraction).round();

        let (pad_side, pad_full) = (8., f32::from(self.traffic_lights_inset()));
        let pad_left = if self.teammate_panel_compact(viewport) { pad_full } else {
            (pad_side + (pad_full - pad_side) * fraction).round()
        };

        let content_w = if expanding || expanded {
            current_w
        } else {
            full
        };
        let kind = self
            .right_panel_active_kind()
            .cloned()
            .unwrap_or(RightTabKind::Launcher);
        let animate = open && !toggling && !expanding && !self.reduced();
        let transition = if closing_empty {
            None
        } else {
            let tab = TabPresence {
                id: self.right_panel.tabs[self.right_panel.active].id,
                kind: kind.clone(),
                chat: self.current_chat.clone(),
            };
            self.right_panel.observe_tab(tab, Instant::now(), animate)
        };
        if transition.is_some() {
            window.request_animation_frame();
        }
        self.sync_quick_look_visibility(content_w);
        let header = (!closing_empty).then(|| {
            self.render_right_panel_header(current_w, pad_left, self.teammate_panel_compact(viewport), transition, t, cx)
                .pl(px(pad_left))
        });

        // Only the active chat canvas can host the composer. The outgoing
        // tab kept for animation never gets its own input or overlay.
        let outgoing = transition
            .filter(|frame| frame.exit > 0.)
            .and_then(|frame| {
                let from = self.right_panel.tab_transition.as_ref()?.from.kind.clone();
                // A browser or terminal renderer can change the active native surface.
                // Changes and Files also share the same viewer. Never mount two
                // renderers that would compete for those resources.
                if matches!(from, RightTabKind::Browser(_) | RightTabKind::Terminal(_))
                    || (matches!(from, RightTabKind::Changes | RightTabKind::File)
                        && matches!(kind, RightTabKind::Changes | RightTabKind::File))
                {
                    return None;
                }
                Some(
                    div()
                        .id("right-tab-exit")
                        .absolute()
                        .top_0()
                        .left(zpx(frame.exit_x))
                        .size_full()
                        .flex()
                        .flex_col()
                        .opacity(frame.exit)
                        .child(
                            self.render_right_tab_body(from, content_w, t, dark, None, window, cx),
                        ),
                )
            });
        let body_content = div()
            .id("right-tab-viewport")
            .relative()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .children(outgoing)
            .child(
                // Keep the incoming hitbox stationary and above the outgoing
                // layer, even when the incoming content is still translucent.
                div().size_full().occlude().child(
                    div()
                        .size_full()
                        .flex()
                        .flex_col()
                        .when_some(transition, |d, frame| {
                            d.relative().left(zpx(frame.enter_x)).opacity(frame.enter)
                        })
                        .children((!closing_empty).then(|| {
                            self.render_right_tab_body(
                                kind,
                                content_w,
                                t,
                                dark,
                                design_dock,
                                window,
                                cx,
                            )
                        })),
                ),
            );

        let body = div()
            .size_full()
            .flex()
            .flex_col()
            .bg(c(t.window))
            .border_l_1()
            // Fade the seam with the same geometry as the panel; don't cut
            // the border at the last frame.
            .border_color(c(t.border).opacity(1. - fraction))
            .children(header)
            .child(body_content)
            .children(self.render_right_tip(t, window));

        let slide_k = if toggling {
            self.right_panel_open_now()
        } else if open {
            1.
        } else {
            return Vec::new();
        };
        let (spacer_w, right_offset) = panel_slide_geometry(full, slide_k);

        // Keep `pane` as one persistent element across toggling/settled states so
        // descendant `GlobalElementId`s (animations, hover states, scroll handles)
        // never reset when the slide finishes.
        let pane = div()
            .id("right-panel")
            // A press on panel chrome or blank space would otherwise anchor
            // window selection to the nearest text, possibly in the main chat.
            .on_mouse_down(MouseButton::Left, |event, window, cx| {
                if !gpui_base::TextSelection::is_selectable_at(event.position, window, cx) {
                    gpui_base::GlobalState::suppress_text_selection(cx);
                }
            })
            .track_focus(&self.right_panel.focus)
            .key_context(crate::keys::RIGHT_PANEL)
            .absolute()
            .top_0()
            .bottom_0()
            .right(px(right_offset))
            .w(px(current_w))
            .child(body)
            .when(!expanded && !expanding && !self.teammate_panel_compact(viewport), |d| {
                d.child(self.render_right_panel_edge(t, cx))
            })
            .into_any_element();

        let spacer = div()
            .h_full()
            .flex_none()
            .w(px(spacer_w))
            .into_any_element();

        vec![spacer, pane]
    }

    #[cfg(target_os = "macos")]
    pub(super) fn quick_look_tab_ready(&self) -> bool {
        self.right_panel_open()
            && !self.right_panel_toggling()
            && self.right_panel.tab_transition.is_none()
            && matches!(self.right_panel_active_kind(), Some(RightTabKind::File))
    }

    /// Read the instance for the exact chat without opening a new board or
    /// falling back to whichever Design Frames editor rendered last.
    pub(super) fn existing_design_editor(&self, owner: &str) -> Option<DesignEditorHandle> {
        self.right_panel
            .design_editor
            .as_ref()
            .and_then(|(chat, editor)| (chat == owner).then(|| editor.clone()))
            .or_else(|| self.right_panel.unsaved_design_editors.get(owner).cloned())
    }

    pub(super) fn design_editor(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<DesignEditorHandle> {
        let chat = self.current_chat.as_deref()?;
        if let Some((owner, editor)) = &self.right_panel.design_editor
            && owner == chat
        {
            return Some(editor.clone());
        }
        let editor = self
            .right_panel
            .unsaved_design_editors
            .remove(chat)
            .unwrap_or_else(|| {
                let dir = self.state.data_dir.clone();
                cx.new(|cx| {
                    crate::design_frames::DesignEditor::new_for_chat(&dir, chat, window, cx)
                })
            });
        self.right_panel.design_editor = Some((chat.to_owned(), editor.clone()));
        let sub_chat = chat.to_owned();
        let sub = cx.subscribe(&editor, move |this, _, event: &crate::design_frames::DesignEditorEvent, cx| {
            if this.current_chat.as_deref() != Some(sub_chat.as_str()) {
                return;
            }
            match event {
                crate::design_frames::DesignEditorEvent::ReferenceNodes {
                    nodes,
                    focus_composer,
                } => {
                    this.push_design_refs(nodes.clone(), *focus_composer, cx);
                }
                crate::design_frames::DesignEditorEvent::SelectionChanged => {
                    cx.notify();
                }
            }
        });
        self.right_panel.design_editor_sub = Some(sub);
        Some(editor)
    }

    fn render_right_tab_body(
        &mut self,
        kind: RightTabKind,
        content_w: f32,
        t: Tokens,
        dark: bool,
        design_dock: Option<bool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match kind {
            RightTabKind::Launcher => self.render_right_launcher(t, cx).into_any_element(),
            RightTabKind::DesignFrames => {
                let Some(editor) = self.design_editor(window, cx) else {
                    return div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(c(t.text_muted))
                        .t_small()
                        .child("Open a chat to use its Design Frames board.")
                        .into_any_element();
                };
                let state = editor.read(cx);
                let configure = !state.matches_panel(content_w, t, dark);
                let reduced = self.reduced();
                if configure || state.reduced_motion() != reduced {
                    editor.update(cx, |editor, cx| {
                        editor.set_reduced_motion(reduced, cx);
                        if configure {
                            editor.configure_panel(content_w, t, dark, cx);
                        }
                    });
                }
                let chat = design_dock.map(|show_question| {
                    let anchor = editor.read(cx).canvas_anchor();
                    let dock = self.render_design_chat(show_question, t, window, cx);
                    super::design_chat::float_over_canvas(dock, Some(anchor))
                });
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .child(editor)
                    .children(chat)
                    .into_any_element()
            }
            RightTabKind::Changes => div()
                .id("right-files-scope")
                .track_focus(&self.files.focus)
                .key_context(crate::keys::FILES)
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(self.render_changes_content(content_w, t, window, cx))
                .into_any_element(),
            RightTabKind::File => div()
                .id("right-files-scope")
                .track_focus(&self.files.focus)
                .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                    #[cfg(target_os = "macos")]
                    if !event.keystroke.modifiers.modified() {
                        let direction = match event.keystroke.key.as_str() {
                            "left" | "pageup" => -1,
                            "right" | "pagedown" => 1,
                            _ => return,
                        };
                        if this.quick_look_step(direction, false, cx) {
                            cx.stop_propagation();
                        }
                    }
                    #[cfg(not(target_os = "macos"))]
                    let _ = (this, event, cx);
                }))
                .key_context(crate::keys::FILES)
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(self.render_files_tree_content(content_w, t, window, cx))
                .into_any_element(),
            RightTabKind::Subagents => {
                self.render_subagents_panel_content(content_w, t, window, cx)
            }
            RightTabKind::Sidechat(id) => self.render_sidechat(&id, content_w, t, window, cx),
            RightTabKind::Plan(row_id) => {
                self.render_plan_panel(&row_id, content_w, t, window, cx)
            }
            RightTabKind::Browser(id) => {
                if let Some(b_ix) = self.browser.tab_ix(id)
                    && self.browser.active != b_ix
                {
                    self.browser.active = b_ix;
                }
                let viewport = div()
                    .id("right-browser-scope")
                    .track_focus(&self.browser.focus)
                    .when(self.teammate_artifact_owner().is_none() || self.browser.tab_ix(id)
                        .is_some_and(|ix| self.browser.tabs[ix].is_teammate_user_browser()),
                        |d| d.key_context(crate::keys::BROWSER))
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(self.render_browser_content(content_w, t, window, cx));
                let Some(show_question) = design_dock
                    .filter(|_| self.right_tab_hosts_chat(&RightTabKind::Browser(id)))
                else {
                    return viewport.into_any_element();
                };
                let dock = self.render_design_chat(show_question, t, window, cx);
                // CEF paints an offscreen image in GPUI, not a native child
                // view. Paint the dock later as a sibling, outside the browser's
                // keyboard scope. Only the card occludes; the viewport keeps
                // exactly the same layout, input bounds, and camera.
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .w_full()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child(viewport)
                    .child(super::design_chat::float_over_canvas(dock, None))
                    .into_any_element()
            }
            RightTabKind::Terminal(id) => {
                if let Some(t_ix) = self.terminal.tab_ix(&id) {
                    self.terminal.active = t_ix;
                }
                self.render_terminal_content(&id, t, dark, window, cx)
            }
        }
    }

    fn render_right_panel_header(
        &mut self,
        panel_w: f32,
        pad_left: f32,
        compact_dm: bool,
        transition: Option<TabFrame>,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let reduced = self.reduced();
        let chat = self.current_chat.as_deref();
        let visible = self.visible_right_indices(chat);
        let lone_launcher =
            visible.len() == 1 && self.right_panel.tabs[visible[0]].kind == RightTabKind::Launcher;
        let show_bottom_border = !lone_launcher;

        let available_strip = (panel_w - pad_left - 8. - 26. - 68. - 12.).max(120.);
        let needed_min =
            visible.len() as f32 * TAB_MIN_W + visible.len().saturating_sub(1) as f32 * TAB_SEP_W;
        let scroll_tabs = !lone_launcher && needed_min > available_strip;

        if !lone_launcher
            && let Some(vis_pos) = visible.iter().position(|&ix| ix == self.right_panel.active)
        {
            if !scroll_tabs {
                self.right_panel
                    .tab_scroll
                    .set_offset(gpui::point(px(0.), px(0.)));
                self.right_panel.last_scrolled_tab = None;
            } else {
                let key = (
                    self.right_panel.tabs[self.right_panel.active].id,
                    visible.len(),
                    self.right_panel.expanded,
                );
                if self.right_panel.last_scrolled_tab != Some(key) {
                    if self.right_panel.tab_scroll.bounds().size.width > px(0.) {
                        self.right_panel.last_scrolled_tab = Some(key);
                    }
                    self.right_panel.tab_scroll.scroll_to_item(vis_pos);
                }
            }
        } else {
            self.right_panel.last_scrolled_tab = None;
        }

        let changes_count = self.files.changes_count();
        let file_dirty = self.files.dirty();
        let selected_file_name = self.files.selected_file_name().map(str::to_string);
        let settled_tab_id = self.right_panel.settled_tab_id;

        let pills = if lone_launcher {
            Vec::new()
        } else {
            visible
                .iter()
                .enumerate()
                .map(|(vis_pos, &ix)| {
                    let tab = &self.right_panel.tabs[ix];
                    let id = tab.id;
                    let active = ix == self.right_panel.active;
                    let prev_active =
                        vis_pos > 0 && visible[vis_pos - 1] == self.right_panel.active;
                    let group = format!("right-tab-{id}");

                    let (icon, label, dot, subtle_tag, spin_icon): (
                        Option<Icon>,
                        SharedString,
                        Option<u32>,
                        Option<SharedString>,
                        bool,
                    ) = match &tab.kind {
                        RightTabKind::Launcher => {
                            (Some(Icon::Plus), "New Tab".into(), None, None, false)
                        }
                        RightTabKind::Changes => {
                            let badge = changes_count
                                .filter(|n| *n > 0)
                                .map(|n| SharedString::from(format!("{n}")));
                            (Some(Icon::GitCompare), "Changes".into(), None, badge, false)
                        }
                        RightTabKind::File => {
                            if let Some(name) = &selected_file_name {
                                (
                                    Some(Icon::for_path(name)),
                                    name.clone().into(),
                                    file_dirty.then_some(t.warning),
                                    None,
                                    false,
                                )
                            } else {
                                (
                                    Some(Icon::File),
                                    "File".into(),
                                    file_dirty.then_some(t.warning),
                                    None,
                                    false,
                                )
                            }
                        }
                        RightTabKind::DesignFrames => (
                            Some(Icon::DesignFramesOutline),
                            "Design Frames".into(),
                            None,
                            None,
                            false,
                        ),
                        RightTabKind::Subagents => {
                            let total = self.subagents.len();
                            (
                                Some(Icon::Network),
                                "Subagents".into(),
                                (!active && self.active_subagent_count() > 0).then_some(t.accent),
                                (total > 0).then(|| SharedString::from(total.to_string())),
                                false,
                            )
                        }
                        RightTabKind::Browser(bid) => {
                            if let Some(bt) =
                                self.browser.tab_ix(*bid).map(|bix| &self.browser.tabs[bix])
                            {
                                (
                                    Some(if bt.modeling_chat.is_some() { Icon::ModelingOutline } else { Icon::BrowserOutline }),
                                    bt.label().into(),
                                    (bt.agent_in_control(Instant::now())
                                        || bt
                                            .modeling_chat
                                            .as_deref()
                                            .is_some_and(|chat| self.modeling_agent_active(chat)))
                                        .then_some(t.info),
                                    None,
                                    bt.page.loading,
                                )
                            } else {
                                (Some(Icon::BrowserOutline), "Browser".into(), None, None, false)
                            }
                        }
                        RightTabKind::Sidechat(_) => {
                            (Some(Icon::Comment), "Sidechat".into(), None, None, false)
                        }
                        RightTabKind::Plan(row_id) => {
                            let card = self.plan_cards.get(row_id);
                            let label = self
                                .plan_of(row_id)
                                .map(|p| {
                                    let ver = if p.version > 1 {
                                        format!(" v{}", p.version)
                                    } else {
                                        String::new()
                                    };
                                    let title = card
                                        .map(|c| c.title.as_str())
                                        .filter(|s| !s.trim().is_empty())
                                        .unwrap_or(&p.title);
                                    let short: String = title.chars().take(18).collect();
                                    format!("Plan{ver} · {short}")
                                })
                                .unwrap_or_else(|| "Plan".into());
                            let dirty = card.is_some_and(|c| c.dirty);
                            let ann = card.map_or(0, |c| c.annotations.len());
                            (
                                Some(Icon::ListChecks),
                                label.into(),
                                dirty.then_some(t.warning),
                                (ann > 0).then(|| SharedString::from(format!("{ann}"))),
                                false,
                            )
                        }
                        RightTabKind::Terminal(tid) => {
                            if let Some(tix) = self.terminal.tab_ix(tid) {
                                let tt = &self.terminal.tabs[tix];
                                (
                                    Some(Icon::Tool),
                                    tt.label(tix).into(),
                                    tt.busy.then_some(t.accent),
                                    tt.exited.map(|_| "exited".into()),
                                    false,
                                )
                            } else {
                                (Some(Icon::Tool), "Terminal".into(), None, None, false)
                            }
                        }
                    };

                    let close = reveal_on_hover(
                        "right-tab-close-reveal",
                        group.clone(),
                        if active { 1. } else { 0. },
                        1.,
                        div()
                            .id(("right-tab-close", id as usize))
                            .flex_none()
                            .size(zpx(16.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(zpx(4.))
                            .when(!active, |d| d.bg(c(t.hover)))
                            .text_color(c(t.text_faint))
                            .cursor_pointer()
                            .hover(|s| s.text_color(c(t.text)))
                            .hover_fade(c(t.hover), None)
                            .child(Icon::Close.sized(crate::icons::IconSize::Xs))
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                cx.stop_propagation();
                                this.right_close_tab_id(id, window, cx);
                            })),
                    );

                    let icon_el: Option<AnyElement> = if spin_icon {
                        Some(
                            div()
                                .flex_none()
                                .text_color(c(t.accent))
                                .child(self.browser.tab_spinner(id, reduced, cx))
                                .into_any_element(),
                        )
                    } else {
                        icon.map(|icon| {
                            hover_nav_icon(
                                "right-tab-icon",
                                group.clone(),
                                icon,
                                zpx(13.),
                                c(t.text_muted),
                                c(t.text),
                                active && !matches!(&tab.kind, RightTabKind::Launcher),
                            )
                            .into_any_element()
                        })
                    };

                    let pill =
                        div()
                            .id(("right-tab", id as usize))
                            .relative()
                            .hover_probe(group.clone())
                            .group(group)
                            .when(scroll_tabs, |d| d.flex_none().max_w(zpx(TAB_MAX_W)))
                            .when(!scroll_tabs, |d| {
                                d.flex_shrink(1.)
                                    .min_w(zpx(TAB_MIN_W))
                                    .max_w(zpx(TAB_MAX_W))
                            })
                            .h(zpx(26.))
                            .pl(zpx(8.))
                            // The close button stays in flow for every tab so
                            // its slot is reserved and the label truncates
                            // before it instead of running underneath it.
                            .pr(zpx(4.))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(zpx(5.))
                            .rounded(crate::style::r_md())
                            .border_1()
                            .t_small()
                            .map(|d| {
                                if active {
                                    d.bg(c(t.floating)
                                        .opacity(transition.map_or(1., |frame| frame.selection)))
                                        .border_color(c(t.border).opacity(
                                            transition.map_or(1., |frame| frame.selection),
                                        ))
                                        .text_color(c(t.text))
                                        .font_weight(FontWeight::MEDIUM)
                                } else {
                                    d.border_color(gpui::transparent_black())
                                        .text_color(c(t.text_muted))
                                        .cursor_pointer()
                                        .hover(|s| s.text_color(c(t.text)))
                                        .hover_fade(c(t.hover), None)
                                        .active(|s| s.bg(c(t.selected)))
                                }
                            })
                            .children(dot.map(|col| {
                                div().flex_none().size(zpx(6.)).rounded_full().bg(c(col))
                            }))
                            .children(icon_el)
                            .child(div().min_w_0().truncate().child(label))
                            .children(subtle_tag.map(|tag| {
                                div()
                                    .flex_none()
                                    .t_caption()
                                    .text_color(c(t.text_faint))
                                    .child(tag)
                            }))
                            .child(close)
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.right_activate_tab_id(id, Some(window), cx);
                            }));

                    let slot_extra = if vis_pos > 0 { TAB_SEP_W } else { 0. };
                    let show_sep = !active && !prev_active;
                    let slot = div()
                        .id(("right-tab-slot", id as usize))
                        .when(scroll_tabs, |d| {
                            d.flex_none().max_w(zpx(TAB_MAX_W + slot_extra))
                        })
                        .when(!scroll_tabs, |d| {
                            d.flex_shrink(1.)
                                .min_w(zpx(TAB_MIN_W + slot_extra))
                                .max_w(zpx(TAB_MAX_W + slot_extra))
                        })
                        .flex()
                        .flex_row()
                        .items_center()
                        .when(vis_pos > 0, |d| {
                            d.child(div().flex_none().px(zpx(2.)).flex().items_center().child(
                                div().w(px(1.)).h(zpx(14.)).rounded_full().bg(if show_sep {
                                    c(t.border)
                                } else {
                                    gpui::transparent_black()
                                }),
                            ))
                        })
                        .child(pill);

                    if id >= settled_tab_id {
                        stagger_in(slot, ("right-tab-in", id as usize), 0, reduced)
                    } else {
                        slot.into_any_element()
                    }
                })
                .collect::<Vec<_>>()
        };

        let new_tab_btn = (!lone_launcher).then(|| {
            self.right_tip_target(
                icon_button("right-new-tab", Icon::Plus, t).on_click(
                    cx.listener(|this, _: &ClickEvent, window, cx| this.right_new_tab(window, cx)),
                ),
                "right-new-tab",
                cx,
            )
        });

        let left_strip = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_row()
            .items_center()
            .gap(zpx(4.))
            .when(!pills.is_empty(), |d| {
                d.child(
                    div()
                        .id("right-tab-scroll")
                        .track_scroll(&self.right_panel.tab_scroll)
                        .min_w_0()
                        .flex()
                        .flex_row()
                        .items_center()
                        .overflow_x_scroll()
                        .children(pills),
                )
            })
            .children(new_tab_btn)
            .child(drag_region("right-panel-header-drag").min_w(zpx(8.)));

        let expand_btn = self.right_tip_target(
            icon_button(
                "right-panel-expand",
                if self.right_panel.expanded {
                    Icon::Shrink
                } else {
                    Icon::Expand
                },
                t,
            )
            .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                if event.is_keyboard() {
                    this.toggle_right_panel_expand_from_key(cx);
                } else {
                    this.toggle_right_panel_expand(cx);
                }
            })),
            "right-panel-expand",
            cx,
        );

        // Reserve the exact top-right slot occupied by the window-pinned
        // `toggle-right-panel-btn` so the drawer slides cleanly beneath it.
        let trigger_slot = div().flex_none().size(zpx(26.));

        div()
            .relative()
            .h(HEADER_HEIGHT)
            .flex_none()
            .pr_2()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .when(show_bottom_border, |d| {
                d.border_b_1().border_color(c(t.border).opacity(0.65))
            })
            .when(compact_dm, |d| d.pl(px(pad_left.max(8.))).child(
                icon_button("teammate-panel-back", Icon::Back, t)
                    .aria_label("Back to conversation")
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.close_right_panel(window, cx)))
            ))
            .child(left_strip)
            .when(!compact_dm, |d| d.child(expand_btn))
            .child(trigger_slot)
    }

    pub(super) fn open_teammate_file_result(
        &mut self, path: std::path::PathBuf, window: &mut Window, cx: &mut Context<Self>,
    ) {
        let Some(owner) = self.teammate_artifact_owner().map(str::to_owned) else { return };
        let normalized = crate::files::document_link_path(&path.to_string_lossy()).unwrap_or(path);
        let source = self.state.chats.get(&owner)
            .and_then(|chat| owned_teammate_file(std::path::Path::new(&chat.cwd), &normalized));
        let Some(source) = source else {
            self.report("Could not open artifact", "This file is missing or belongs to another workspace.");
            cx.notify();
            return;
        };
        use crate::files::{FileKind, is_office_preview, is_pdf};
        match FileKind::of(&source) {
            FileKind::Html => self.teammate_browser_preview(owner, source, window, cx),
            FileKind::Image | FileKind::Svg => self.open_inline_image(&source.to_string_lossy(), cx),
            _ if is_pdf(&source) || is_office_preview(&source) =>
                self.select_teammate_document(source, window, cx),
            FileKind::Text | FileKind::Code | FileKind::Markdown | FileKind::Json => {
                let root = self.state.chats.get(&owner).and_then(|chat| std::path::Path::new(&chat.cwd).canonicalize().ok());
                if let Some(path) = root.as_deref().and_then(|root| source.strip_prefix(root).ok())
                    && !path.to_string_lossy().starts_with('@')
                {
                    self.select_teammate_document(path.to_path_buf(), window, cx);
                } else {
                    self.report("Preview unavailable", "This file does not have a supported path in this conversation.");
                    cx.notify();
                }
            }
            _ => {
                super::controls::reveal_in_finder(&source.to_string_lossy());
                cx.notify();
            }
        }
    }

    fn render_right_launcher(&self, t: Tokens, cx: &mut Context<Self>) -> impl IntoElement {
        let actions = [
            (LauncherAction::Changes, Icon::GitCompare, "Changes"),
            (LauncherAction::Browser, Icon::BrowserOutline, "Browser"),
            (LauncherAction::Terminal, Icon::Tool, "Terminal"),
            (LauncherAction::File, Icon::File, "File"),
            (LauncherAction::Modeling, Icon::ModelingOutline, "3D canvas"),
            (
                LauncherAction::DesignFrames,
                Icon::DesignFramesOutline,
                "Design Frames",
            ),
            (LauncherAction::Sidechat, Icon::Comment, "Sidechat"),
        ];
        let teammate = self.teammate_artifact_drawer_active();
        let can_open_sidechat = self.sidechat_launcher_parent().is_some();

        div()
            .id("right-launcher-root")
            .role(gpui::Role::Group)
            .aria_label("Tools")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px_4()
            .py_3()
            .child(
                div()
                    .w_full()
                    .max_w(zpx(348.))
                    .mx_auto()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(
                        actions
                            .into_iter()
                            .filter(|(action, _, _)| {
                                action.visible_in(teammate, can_open_sidechat)
                            })
                            .map(|(action, icon, label)| {
                                let unavailable = self.teammate_launcher_unavailable(action);
                                let owner = self.teammate_artifact_owner().map(str::to_owned);
                                div()
                                    .id(("right-launcher-row", action as usize))
                                    .w_full()
                                    .h(zpx(38.))
                                    .px_2()
                                    .rounded(crate::style::r_md())
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .t_body()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(c(t.text))
                                    .cursor_pointer()
                                    .hover_fade(c(t.hover), Some(c(t.selected)))
                                    .child(icon.el(zpx(16.)).text_color(c(t.text_muted)))
                                    .role(gpui::Role::Button).focusable().tab_stop(true)
                                    .aria_label(match unavailable {
                                        Some(reason) => format!("{label}. {reason}"),
                                        None => label.to_owned(),
                                    })
                                    .when(unavailable.is_some(), |d| d.opacity(0.60))
                                    .child(div().flex_1().min_w_0().truncate().child(label))
                                    .when(unavailable.is_some(), |d| d.child(div().t_small().text_color(c(t.text_muted)).child("Unavailable")))
                                    .when(unavailable.is_none(), |d| d.child(Icon::Forward.el(zpx(13.)).text_color(c(t.text_faint))))
                                    .on_click(cx.listener(
                                        move |this, _: &ClickEvent, window, cx| {
                                            if owner.as_deref() == this.teammate_artifact_owner() {
                                                this.right_launch(action, window, cx);
                                            }
                                        },
                                    ))
                            }),
                    ),
            )
    }

    /// Right side panel body for `RightTabKind::Subagents`: master-detail view
    /// that switches inside the right panel between the subagents list and the
    /// selected subagent's full session (with directional drill-in motion),
    /// keeping the main chat panel untouched on the left.
    fn render_subagents_panel_content(
        &mut self,
        content_w: f32,
        t: Tokens,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let reduced = self.reduced();
        let drill = self.subagent_drill.as_ref().and_then(|(at, leaving, id)| {
            let raw = (at.elapsed().as_secs_f32() / crate::motion::DETAIL_NAV.as_secs_f32())
                .clamp(0., 1.);
            if reduced || raw >= 1. {
                None
            } else {
                let eased = crate::motion::ease_out_strong(raw);
                Some((
                    crate::motion::drill_frame(eased, *leaving, reduced),
                    id.clone(),
                ))
            }
        });
        if drill.is_some() {
            window.request_animation_frame();
        } else if self.subagent_drill.is_some() {
            self.subagent_drill = None;
        }

        if let Some((frame, drill_id)) = drill {
            let list_el = self.render_subagents_list(t, cx);
            let detail_el = self.render_subagent_detail(&drill_id, content_w, t, window, cx);
            return div()
                .id("right-subagents-scope")
                .relative()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .child(
                    div()
                        .relative()
                        .size_full()
                        .flex()
                        .flex_col()
                        .left(px(frame.parent_x))
                        .opacity(0.65 + 0.35 * frame.child_shift)
                        .child(list_el),
                )
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .left(px(content_w * frame.child_shift))
                        .flex()
                        .flex_col()
                        .bg(c(t.window))
                        .border_l_1()
                        .border_color(c(t.border).opacity(0.75))
                        .child(detail_el),
                )
                .into_any_element();
        }

        if let Some(open_id) = self.subagent_open.clone() {
            return div()
                .id("right-subagents-scope")
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(self.render_subagent_detail(&open_id, content_w, t, window, cx))
                .into_any_element();
        }

        div()
            .id("right-subagents-scope")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(self.render_subagents_list(t, cx))
            .into_any_element()
    }

    fn render_subagents_list(&mut self, t: Tokens, cx: &mut Context<Self>) -> AnyElement {
        let now_ms = crate::trace_view::now_ms();
        let active_open = self.subagent_open.clone();
        let subs = self.subagent_list();
        if subs.is_empty() {
            return div()
                .flex_1()
                .px_6()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_1p5()
                .child(
                    div()
                        .t_small()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(c(t.text_muted))
                        .child("No subagents in this chat"),
                )
                .child(
                    div()
                        .t_caption()
                        .text_color(c(t.text_faint))
                        .child("Subagents will appear here when they start."),
                )
                .into_any_element();
        }

        use crate::subagent_state::{
            ChildState, child_caption, child_duration, tool_count, tool_label,
        };
        let elapsed = self.clock_epoch.elapsed();
        let reduced = self.reduced();
        let mut rows = Vec::new();
        let mut previous_live = None;
        for sub in subs {
            let id = sub["id"].as_str().unwrap_or_default();
            let state = ChildState::parse(sub["status"].as_str().unwrap_or_default());
            if previous_live != Some(state.live()) {
                let section = if state.live() { "Active" } else { "History" };
                rows.push(
                    div()
                        .flex_none()
                        .px_2p5()
                        .pt_2()
                        .pb_1()
                        .t_caption()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(c(t.text_muted))
                        .child(section)
                        .into_any_element(),
                );
                previous_live = Some(state.live());
            }
            let stopping = state.live() && self.subagent_stops.contains(id);
            let caption = child_caption(
                state,
                stopping,
                sub["last_summary"].as_str().unwrap_or_default(),
            );
            let title = sub["description"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Subagent")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            let time = child_duration(
                state,
                sub["created_at"].as_i64().unwrap_or(0),
                sub["duration_ms"].as_u64(),
                now_ms,
            );
            let tools = tool_count(sub);
            let mut detail = vec![caption.to_owned()];
            if state == ChildState::Running
                && !stopping
                && let Some(tool) = sub["active_tool"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && *s != title)
            {
                detail.push(tool.split_whitespace().collect::<Vec<_>>().join(" "));
            }
            if tools > 0 {
                detail.push(tool_label(tools));
            }
            if sub["worktree_branch"]
                .as_str()
                .is_some_and(|s| !s.is_empty())
            {
                detail.push("Worktree".into());
            } else if sub["read_only"].as_bool() == Some(true) {
                detail.push("Read-only".into());
            }
            let detail = detail.join(" · ");
            let open_id = id.to_owned();
            let ax_id = open_id.clone();
            let weak = cx.entity().downgrade();
            let is_selected = active_open.as_deref() == Some(id);
            let row = div()
                .id(ElementId::Name(format!("right-subagent-row-{id}").into()))
                .role(gpui::Role::Button)
                .aria_label(format!("Open {title}, {detail}"))
                .focusable()
                .tab_stop(true)
                .focus_visible(move |s| s.shadow(super::controls::settings_focus_outline(t)))
                .on_a11y_action(gpui::AccessibleAction::Click, move |_, _, cx| {
                    let _ = weak.update(cx, |this, cx| this.open_subagent_session(&ax_id, cx));
                })
                .w_full()
                .flex_none()
                .px_2p5()
                .py_2()
                .rounded(crate::style::r_md())
                .when(is_selected, |d| d.bg(c(t.selected)))
                .hover_fade(c(t.hover), Some(c(t.selected)))
                .cursor_pointer()
                .flex()
                .items_start()
                .gap_2()
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.open_subagent_session(&open_id, cx)
                }))
                .child(
                    div()
                        .flex_none()
                        .mt(zpx(2.))
                        .child(crate::trace_view::child_mark(
                            state,
                            t,
                            elapsed,
                            reduced || stopping,
                        )),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(zpx(2.))
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .t_small()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(c(t.text))
                                        .child(title),
                                )
                                .when_some(time, |d, time| {
                                    d.child(
                                        div()
                                            .flex_none()
                                            .t_caption()
                                            .text_color(c(t.text_muted))
                                            .child(time),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .truncate()
                                .t_caption()
                                .text_color(c(t.text_muted))
                                .child(detail),
                        ),
                );
            rows.push(row.into_any_element());
        }

        div()
            .id("right-subagents-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_2()
            .flex()
            .flex_col()
            .gap(zpx(2.))
            .children(rows)
            .into_any_element()
    }

    /// Full subagent session rendered inside the right side panel using Keel's
    /// exact main-chat pipeline (`turn::doc_steps` → `turn::push_rows` →
    /// `transcript::render_transcript_blocks`).
    fn render_subagent_detail(
        &mut self,
        subagent_id: &str,
        content_w: f32,
        t: Tokens,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(record) = self.subagents.get(subagent_id).cloned() else {
            return self.render_subagents_list(t, cx);
        };
        let reduced = self.reduced();
        let now_ms = crate::trace_view::now_ms();
        let description = record
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let status = record
            .get("status")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let blocked = record
            .get("blocked_question")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let model = record
            .get("model")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let effective_model = if !model.is_empty() {
            model.as_str()
        } else {
            self.current_chat
                .as_deref()
                .and_then(|id| self.state.chats.get(id))
                .map(|c| c.model.as_str())
                .filter(|m| !m.is_empty())
                .unwrap_or(self.selected_model.as_str())
        };
        let plain_thinking = crate::trace_view::is_openai_6_model(effective_model);
        let read_only = record
            .get("read_only")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let turns = record.get("turns").and_then(|v| v.as_u64()).unwrap_or(0);
        let input_tokens = record
            .get("input_tokens")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let output_tokens = record
            .get("output_tokens")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let created_at = record
            .get("created_at")
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        let duration_ms = record.get("duration_ms").and_then(|v| v.as_u64());
        let worktree_branch = record
            .get("worktree_branch")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let active_tool = record
            .get("active_tool")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let is_running = status == "running";

        let msg_id = format!("subagent-{subagent_id}");
        let doc_steps = crate::turn::doc_steps(&record);
        let mut steps = crate::turn::merge_doc(&msg_id, Vec::new(), doc_steps);
        for step in &mut steps {
            if let crate::turn::Step::Text(state) = step {
                state.reparse_tail();
            }
        }
        let mut blocks = Vec::new();
        {
            let expanded_tools = &self.expanded_tools;
            crate::turn::push_rows(
                &msg_id,
                &steps,
                &|id| expanded_tools.contains(id),
                &mut blocks,
            );
        }
        let has_live_tool_row = blocks.iter().any(|b| match b {
            crate::markdown::TranscriptBlock::ToolGroup { tools, .. } => {
                tools.iter().any(|tool| tool.is_live())
            }
            _ => false,
        });
        if is_running && !reduced {
            window.request_animation_frame();
        }

        let system_dark = matches!(
            window.appearance(),
            gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark
        );
        let syntax = keel_theme::resolve_syntax_theme(self.state.ui_settings.theme, system_dark);
        let weak = cx.entity().downgrade();
        let handle = window.window_handle();
        let zoom = crate::style::zoom();
        let inner_w = (content_w / zoom - 32.).clamp(1., crate::transcript::prose_max_w());
        let open_lines = self.open_lines_rc();
        let rc = crate::transcript::RowContext {
            tokens: t,
            syntax,
            reduced,
            diagram_menu: None,
            diagram_menu_exit: None,
            diagram_menu_ix: 0,
            diagram_menu_keyboard: false,
            toggles: std::rc::Rc::new(self.fold_toggles.clone()),
            copied: self.copied.as_ref().map(|(row, _)| row.clone()),
            copied_at: self.copied.as_ref().map(|(_, at)| *at),
            on_action: std::rc::Rc::new(move |action, cx| {
                use crate::transcript::RowAction;
                if let RowAction::OpenDesignFrame { frame } = action {
                    Self::defer_open_design_frame(weak.clone(), handle, frame, cx);
                    return;
                }
                if let RowAction::HoverDesignFrame { frame } = action {
                    let _ = weak.update(cx, |view, cx| {
                        view.set_design_hover_highlight(frame.as_ref(), cx);
                    });
                    return;
                }
                if let RowAction::MissingVideo { title } = action {
                    let weak = weak.clone();
                    cx.defer(move |cx| {
                        let _ = weak.update(cx, |view, cx| {
                            view.show_missing_video_modal(title, cx)
                        });
                    });
                    return;
                }
                if let RowAction::OpenFile { path } = action {
                    let weak = weak.clone();
                    cx.defer(move |cx| {
                        let _ = handle.update(cx, |_, window, cx| {
                            weak.update(cx, |view, cx| {
                                view.open_file_result(path.into(), window, cx)
                            })
                        });
                    });
                    return;
                }
                if let RowAction::OpenFileAt { path, line } = action {
                    let weak = weak.clone();
                    cx.defer(move |cx| {
                        let _ = handle.update(cx, |_, window, cx| {
                            weak.update(cx, |view, cx| {
                                view.open_file_at(path.into(), line, window, cx)
                            })
                        });
                    });
                    return;
                }
                if let RowAction::OpenFileDiff { path } = action {
                    let weak = weak.clone();
                    cx.defer(move |cx| {
                        let _ = handle.update(cx, |_, window, cx| {
                            weak.update(cx, |view, cx| view.show_file_diff(path, window, cx))
                        });
                    });
                    return;
                }
                let _ = weak.update(cx, |view, cx| match action {
                    RowAction::Toggle { row_id } => view.toggle_row(&row_id, cx),
                    RowAction::ToggleInstant { row_id } => {
                        view.toggle_row_with_motion(&row_id, false, cx)
                    }
                    RowAction::Copy { row_id, content } => view.copy_code(row_id, content, cx),
                    RowAction::OpenImage { path } => {
                        view.open_inline_image(&path, cx);
                    }
                    RowAction::OpenImageGallery { paths, index } => {
                        let resolved = paths.iter().map(|p| view.resolve_image_path(p)).collect();
                        view.open_image_gallery(resolved, index, cx);
                    }
                    RowAction::OpenDiagram { row_id, source } => {
                        view.open_lightbox(
                            super::Lightbox::Diagram {
                                row_id,
                                source,
                                view: Default::default(),
                            },
                            cx,
                        );
                    }
                    RowAction::OpenSubagent { subagent_id } => {
                        view.open_subagent_session(&subagent_id, cx)
                    }
                    RowAction::OpenUrl { url } => cx.open_url(&url),
                    RowAction::OpenFullOutput {
                        title,
                        content,
                        error,
                    } => {
                        view.open_lightbox(
                            super::Lightbox::Output {
                                title,
                                content,
                                error,
                            },
                            cx,
                        );
                    }
                    _ => {}
                });
            }),
            order: 0,
            choice_turn: None,
            merges: Default::default(),
            mr_fetches: Default::default(),
            armed_runs: Default::default(),
            run_at: is_running.then_some(self.loader_seed.0),
            step_from: None,
            tool_from: Default::default(),
            muted: false,
            now: Instant::now(),
            now_ms,
            clock_epoch: self.clock_epoch,
            viewport_h: f32::from(window.viewport_size().height),
            open_lines,
            row_heights: self.transcript.row_heights.clone(),
            prose_max_w: inner_w,
            column_w: inner_w,
            bubble_max_w: Some(inner_w * crate::transcript::BUBBLE_MAX_FRAC),
            probe: None,
            plan_running: is_running,
            plan_cards: Default::default(),
            subagent_info: Default::default(),
            bubble_menu: false,
            bot_theme: None,
            dm_gutter: None,
            bot_messages: std::rc::Rc::new(std::collections::HashMap::new()),
            mention_bots: std::rc::Rc::new(Vec::new()),
            bot_avatars: std::rc::Rc::new(std::collections::HashMap::new()),
            plain_thinking,
        };

        let mut meta_items: Vec<String> = Vec::new();
        if !model.is_empty() { meta_items.push(model); }
        if let Some(branch) = &worktree_branch {
            meta_items.push(format!("worktree {branch}"));
        } else if read_only {
            meta_items.push("read-only".to_string());
        }
        if turns > 0 {
            meta_items.push(if turns == 1 {
                "1 turn".to_string()
            } else {
                format!("{turns} turns")
            });
        }
        if input_tokens > 0 || output_tokens > 0 {
            meta_items.push(format!(
                "{} in · {} out",
                super::main_pane::format_compact_tokens(input_tokens),
                super::main_pane::format_compact_tokens(output_tokens)
            ));
        }
        let state = crate::subagent_state::ChildState::parse(&status);
        if let Some(time) = crate::subagent_state::child_duration(state, created_at, duration_ms, now_ms) {
            meta_items.push(time);
        }

        let assignment_id = format!("{msg_id}-assignment");
        let assignment = crate::transcript::render_chat_message_blocks(
            &assignment_id,
            "user",
            subagent_assignment(&assignment_id, &description),
            &rc,
        );
        let response = crate::transcript::RowContext {
            order: 1 << 24,
            ..rc
        };
        let rows = crate::transcript::render_transcript_blocks(&msg_id, blocks, &response);

        let live_footer = (is_running && !has_live_tool_row).then(|| {
            let status_text = if !active_tool.is_empty() {
                active_tool.clone()
            } else if rows.is_empty() {
                "Starting subagent…".to_string()
            } else {
                "Working…".to_string()
            };
            div()
                .w_full()
                .px_4()
                .pt_2()
                .child(crate::trace_view::live_status_chrome(
                    &status_text,
                    None,
                    t,
                    reduced,
                    self.clock_epoch,
                    self.loader_seed.0,
                    "subagent-footer-relay",
                ))
                .into_any_element()
        });

        let reason = matches!(state, crate::subagent_state::ChildState::NotStarted | crate::subagent_state::ChildState::Failed | crate::subagent_state::ChildState::Interrupted | crate::subagent_state::ChildState::Unknown)
            .then(|| record["last_summary"].as_str().unwrap_or_default().trim())
            .filter(|s| !s.is_empty())
            .map(|s| if crate::subagent_state::round_limit(s) {
                "This run hit its model-round limit before it could finish. Each round can include several tool calls.".to_owned()
            } else { s.to_owned() });
        let stopping = self.can_stop_subagent(&record) && self.subagent_stops.contains(subagent_id);
        let stop = (self.can_stop_subagent(&record) && !stopping).then(|| {
            let id = subagent_id.to_owned();
            let accessible_id = id.clone();
            let weak = cx.entity().downgrade();
            div().id("right-stop-subagent").role(gpui::Role::Button)
                .aria_label("Stop this subagent").focusable().tab_stop(true)
                .focus_visible(move |s| s.shadow(super::controls::settings_focus_outline(t)))
                .cursor_pointer().px_2().h(zpx(24.)).flex().items_center()
                .rounded(crate::style::r_sm()).t_caption().text_color(c(t.text_muted))
                .hover_fade(c(t.hover), Some(c(t.selected)))
                .on_a11y_action(gpui::AccessibleAction::Click, move |_, _, cx| {
                    let _ = weak.update(cx, |this, cx| this.stop_subagent(&accessible_id, cx));
                })
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.stop_subagent(&id, cx)))
                .child("Stop")
        });
        let empty_done = (!state.live() && rows.is_empty() && reason.is_none()).then(|| {
            div()
                .w_full()
                .px_4()
                .py_4()
                .t_small()
                .text_color(c(t.text_faint))
                .child("No output recorded.")
                .into_any_element()
        });

        div()
            .id("right-subagent-detail")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .px_4()
                    .py_2()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .id("right-subagent-back")
                            .h(zpx(24.))
                            .px(zpx(6.))
                            .ml(zpx(-6.))
                            .rounded(crate::style::r_sm())
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1p5()
                            .t_small()
                            .text_color(c(t.text_muted))
                            .cursor_pointer()
                            .hover_fade(c(t.hover), Some(c(t.selected)))
                            .hover(|s| s.text_color(c(t.text)))
                            .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                            .child(Icon::Back.el(zpx(13.)))
                            .child("Subagents")
                            .child(
                                div()
                                    .ml_1()
                                    .t_caption()
                                    .text_color(c(t.text_faint))
                                    .child("Esc"),
                            )
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.close_subagent_session(cx)
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .t_caption()
                            .text_color(c(t.text_muted))
                            .child(crate::trace_view::child_mark(state, t, self.clock_epoch.elapsed(), reduced || stopping))
                            .child(crate::subagent_state::child_caption(state, stopping, ""))
                            .children(stop),
                    ),
            )
            .child(
                div()
                    .id(ElementId::Name(
                        format!("right-subagent-scroll-{subagent_id}").into(),
                    ))
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .max_w(zpx(inner_w + 32.))
                    .mx_auto()
                    .overflow_y_scroll()
                    .pt_2()
                    .pb_6()
                    .children(assignment)
                    .children(rows)
                    .children(empty_done)
                    .when_some(reason, |d, reason| d.child(div().px_4().pt_2().t_small().text_color(c(t.text_muted)).child(reason)))
                    .children(live_footer)
                    .when(!meta_items.is_empty(), |d| {
                        d.child(
                            div()
                                .px_4()
                                .pt_3()
                                .t_caption()
                                .text_color(c(t.text_faint))
                                .child(meta_items.join(" · ")),
                        )
                    })
                    .when(!blocked.is_empty(), |d| {
                        d.child(
                            div().w_full().px_4().pt_2().child(
                                div()
                                    .rounded(crate::style::r_md())
                                    .bg(c(t.surface))
                                    .border_1()
                                    .border_color(c(t.warning))
                                    .px_3()
                                    .py_2()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_2()
                                    .t_small()
                                    .text_color(c(t.text))
                                    .child(
                                        div()
                                            .text_color(c(t.warning))
                                            .child(Icon::Alert.el(zpx(13.))),
                                    )
                                    .child(format!("Waiting for input: {blocked}")),
                            ),
                        )
                    }),
            )
            .into_any_element()
    }

    pub(super) fn right_tip_label(&self, id: &str) -> Option<(String, Option<gpui::SharedString>)> {
        let key_for = |shortcut_id: &str| {
            crate::keys::display_for_tooltip(
                &self.state.ui_settings.shortcuts,
                shortcut_id,
                crate::keys::current_os(),
            )
            .map(gpui::SharedString::from)
        };
        let (text, key) = match id {
            "right-new-tab" => ("New tab", key_for("browser_new_tab")),
            "right-panel-expand" if self.right_panel.expanded => {
                ("Restore", key_for("browser_expand"))
            }
            "right-panel-expand" => ("Expand", key_for("browser_expand")),
            _ => return self.browser_tip_label(id),
        };
        Some((text.to_string(), key))
    }

    pub(super) fn render_right_tip(&mut self, t: Tokens, window: &Window) -> Option<AnyElement> {
        let reduced = self.reduced();
        let mut tips = std::mem::take(&mut self.right_panel.tips);
        let el = tips.render(|id| self.right_tip_label(id), t, window, reduced);
        self.right_panel.tips = tips;
        el
    }

    pub(super) fn right_tip_target(
        &self,
        button: gpui::Stateful<gpui::Div>,
        id: &'static str,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let bounds = self.right_panel.tips.bounds.clone();
        button
            .relative()
            .child(
                gpui::canvas(
                    move |b, _, _| {
                        bounds.borrow_mut().insert(id, b);
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .on_hover(cx.listener(move |this, on: &bool, _, cx| {
                let now = Instant::now();
                if let Some(delay) = this.right_panel.tips.hover(id, *on, now) {
                    cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(delay).await;
                        let _ = this.update(cx, |this, cx| {
                            if this.right_panel.tips.ripen(id, now, Instant::now()) {
                                cx.notify();
                            }
                        });
                    })
                    .detach();
                }
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                    this.right_panel.tips.press(id, Instant::now());
                    cx.notify();
                }),
            )
    }
}

fn subagent_assignment(id: &str, description: &str) -> Vec<crate::markdown::TranscriptBlock> {
    let text = description.trim();
    if text.is_empty() {
        return Vec::new();
    }
    vec![crate::markdown::TranscriptBlock::UserMessage {
        id: format!("{id}#bubble"),
        text: text.to_owned(),
        blocks: crate::markdown::parse_markdown_blocks(id, text),
    }]
}

#[cfg(test)]
mod tests {
    #[test]
    fn teammate_launcher_hides_changes_and_sidechat_but_keeps_workspace_tools() {
        use super::LauncherAction::*;
        let changes_and_sidechat = [Changes, Sidechat];
        for action in changes_and_sidechat {
            assert!(!action.visible_in(true, true));
            assert!(action.visible_in(false, true));
        }
        assert!(!Sidechat.visible_in(false, false));
        assert!(Changes.visible_in(false, false));
        for action in [DesignFrames, Modeling, Browser, Terminal, File] {
            assert!(action.visible_in(true, false));
            assert!(action.visible_in(false, false));
        }
    }

    #[test]
    fn teammate_tabs_do_not_restore_changes_or_sidechat() {
        use super::RightTabKind::*;
        assert!(!Changes.available_for_teammate());
        assert!(!Sidechat("sidechat-id".into()).available_for_teammate());
        for kind in [Launcher, File, DesignFrames, Browser(9), Terminal("terminal-id".into())] {
            assert!(kind.available_for_teammate());
        }
    }

    #[test]
    fn teammate_panel_uses_one_surface_when_a_split_would_cramp_the_conversation() {
        assert!(super::compact_teammate_panel(759., 0.));
        assert!(super::compact_teammate_panel(1000., 240.));
        assert!(!super::compact_teammate_panel(1020., 240.));
    }

    #[test]
    fn teammate_artifact_resolution_rejects_foreign_and_missing_files() {
        use std::fs;
        use std::path::Path;
        let tmp = std::env::temp_dir().join(format!("keel-artifact-{}", uuid::Uuid::new_v4()));
        let first = tmp.join("first");
        let second = tmp.join("second");
        fs::create_dir_all(&first).unwrap();
        fs::create_dir_all(&second).unwrap();
        fs::write(first.join("report.html"), "First").unwrap();
        fs::write(second.join("report.html"), "Second").unwrap();
        assert_eq!(
            super::owned_teammate_file(&first, Path::new("report.html")),
            Some(first.join("report.html").canonicalize().unwrap()),
        );
        assert!(super::owned_teammate_file(&first, &second.join("report.html")).is_none());
        assert!(super::owned_teammate_file(&first, Path::new("../second/report.html")).is_none());
        assert!(super::owned_teammate_file(&first, Path::new("missing.html")).is_none());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(second.join("report.html"), first.join("linked.html")).unwrap();
            assert!(super::owned_teammate_file(&first, Path::new("linked.html")).is_none());
        }
        fs::remove_dir_all(tmp).unwrap();
    }

    use super::*;

    #[test]
    fn chat_switch_finishes_only_the_outgoing_board() {
        let mut active = Some(("chat-a".into(), "editor A"));
        let mut unsaved = HashMap::new();
        assert!(!settle_design_editor(
            &mut active,
            &mut unsaved,
            Some("chat-a"),
            |_| panic!("re-rendering the same chat must not interrupt an edit"),
        ));
        let mut finished = None;
        assert!(!settle_design_editor(
            &mut active,
            &mut unsaved,
            Some("chat-b"),
            |editor| {
                finished = Some(*editor);
                false
            },
        ));
        assert_eq!(finished, Some("editor A"));
        assert!(active.is_none());
        assert!(unsaved.is_empty(), "a saved editor can be released");
    }

    #[test]
    fn failed_board_saves_stay_separate_and_survive_closing_the_last_chat() {
        let mut active = Some(("chat-a".into(), "unsaved A"));
        let mut unsaved = HashMap::new();
        assert!(settle_design_editor(
            &mut active,
            &mut unsaved,
            Some("chat-b"),
            |_| true,
        ));
        active = Some(("chat-b".into(), "unsaved B"));
        assert!(settle_design_editor(
            &mut active,
            &mut unsaved,
            None,
            |_| true,
        ));
        assert!(active.is_none());
        assert_eq!(unsaved.remove("chat-a"), Some("unsaved A"));
        assert_eq!(unsaved.remove("chat-b"), Some("unsaved B"));
        assert!(unsaved.is_empty());
    }

    #[test]
    fn subagent_assignment_uses_one_chat_bubble() {
        let prompt = "Check the docs.\n\nList the gaps.";
        let rows = subagent_assignment("task", prompt);
        let [crate::markdown::TranscriptBlock::UserMessage { id, text, blocks }] = rows.as_slice()
        else {
            panic!("expected a single assignment bubble");
        };
        assert_eq!(id, "task#bubble");
        assert_eq!(text, prompt);
        assert_eq!(blocks.len(), 2);
        assert!(subagent_assignment("empty", "  ").is_empty());
    }

    #[test]
    fn tab_presence_enters_and_exits_without_overshoot() {
        let started = Instant::now();
        let mut motion = TabTransition {
            from: TabPresence {
                id: 1,
                kind: RightTabKind::Launcher,
                chat: None,
            },
            started,
            direction: 1.,
            from_opacity: 1.,
            from_offset: 0.,
        };
        let first = motion.frame(started).unwrap();
        let midway = motion.frame(started + Duration::from_millis(80)).unwrap();
        assert_eq!(
            (first.enter, first.enter_x, first.exit, first.exit_x),
            (0.25, crate::motion::TAB_TRAVEL, 1., 0.)
        );
        assert!(midway.enter > first.enter && midway.enter < 1.);
        assert!(midway.enter_x > 0. && midway.enter_x < first.enter_x);
        assert!(midway.exit < first.exit && midway.exit_x < 0.);
        assert!(midway.selection > first.selection);
        assert!(motion.frame(started + crate::motion::TAB_SWITCH).is_none());

        // A reversal starts the outgoing layer at the interrupted entry pose.
        motion.started = started + Duration::from_millis(80);
        motion.direction = -1.;
        motion.from_opacity = midway.enter;
        motion.from_offset = midway.enter_x;
        let reversed = motion.frame(motion.started).unwrap();
        assert_eq!(
            (reversed.exit, reversed.exit_x),
            (midway.enter, midway.enter_x)
        );
        assert!(reversed.enter_x < 0.);
    }

    /// Minimal pure helper mirror for tab state invariants (no GPUI context needed).
    fn visible_ids<'a>(
        tabs: &'a [RightTab],
        visible_browsers: &[u64],
        visible_terminals: &[&str],
    ) -> Vec<u64> {
        tabs.iter()
            .filter(|t| match &t.kind {
                RightTabKind::Launcher
                | RightTabKind::Changes
                | RightTabKind::File
                | RightTabKind::DesignFrames
                | RightTabKind::Subagents => true,
                RightTabKind::Browser(id) => visible_browsers.contains(id),
                RightTabKind::Terminal(id) => visible_terminals.iter().any(|s| *s == id),
                RightTabKind::Sidechat(_) => false,
                RightTabKind::Plan(_) => false,
            })
            .map(|t| t.id)
            .collect()
    }

    #[test]
    fn launcher_singletons_and_multiple_tabs_invariants() {
        let mut next = 1u64;
        let mut alloc = |kind: RightTabKind| {
            let id = next;
            next += 1;
            RightTab { id, kind }
        };
        let mut tabs = vec![alloc(RightTabKind::Launcher)];
        let mut active = 0usize;

        // Replace untouched Launcher with Changes.
        tabs[active].kind = RightTabKind::Changes;
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs[0].kind, RightTabKind::Changes);

        // Open Launcher (+), then pick File -> adds beside Changes.
        tabs.push(alloc(RightTabKind::Launcher));
        active = 1;
        tabs[active].kind = RightTabKind::File;
        assert_eq!(tabs.len(), 2);

        // Add multiple Browser and Terminal tabs.
        tabs.push(alloc(RightTabKind::Browser(10)));
        tabs.push(alloc(RightTabKind::Browser(11)));
        tabs.push(alloc(RightTabKind::Terminal("term-1".into())));
        tabs.push(alloc(RightTabKind::Terminal("term-2".into())));
        assert_eq!(
            visible_ids(&tabs, &[10, 11], &["term-1", "term-2"]).len(),
            6
        );
        // Chat scoping hides another chat's agent browser tab (id 11).
        assert_eq!(visible_ids(&tabs, &[10], &["term-1", "term-2"]).len(), 5);
    }
}
