//! The keyboard view of the blocking layers painted by main_pane.
//! Popovers inside a modal are handled before its sheet; underlying routes
//! never receive the same Dismiss.
use std::collections::HashMap;

use gpui::{
    AnyElement, Context, FocusHandle, IntoElement, WeakFocusHandle, Window, div, prelude::*,
};

use super::KeelWindow;

pub(super) const MODAL_LAYER: usize = 3;
pub(super) const NOTICE_LAYER: usize = 4;

/// Settings is either interactive, paint-only, or gone. It cannot retain an
/// invisible old blocker after a route change, nor let an old timer unmount
/// a newer opening.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum SettingsSurface {
    #[default]
    Closed,
    Open,
    Leaving(u64),
}

impl SettingsSurface {
    pub(super) fn is_open(self) -> bool {
        self == Self::Open
    }

    pub(super) fn mounted(self) -> bool {
        self != Self::Closed
    }

    pub(super) fn leaving(self) -> Option<u64> {
        match self {
            Self::Leaving(generation) => Some(generation),
            _ => None,
        }
    }

    pub(super) fn begin_close(&mut self, animated_generation: Option<u64>) {
        match animated_generation {
            Some(generation) if self.is_open() => *self = Self::Leaving(generation),
            None => *self = Self::Closed,
            _ => {}
        }
    }

    pub(super) fn finish_close(&mut self, generation: u64) -> bool {
        if self.leaving() == Some(generation) {
            *self = Self::Closed;
            true
        } else {
            false
        }
    }
}

/// A cut must drop retained paint, not just hide it under the current policy:
/// resuming motion before the old timer expires cannot remount a canceled sheet.
/// Only retained state is passed here; interactive drafts and their focus stay owned.
pub(super) fn cut_settings_automation_tails<A, B, C>(
    was_reduced: bool,
    reduced: bool,
    settings: &mut SettingsSurface,
    settings_memory: &mut Option<A>,
    automation: &mut Option<B>,
    automation_memory: &mut Option<C>,
) {
    if was_reduced == reduced {
        return;
    }
    if settings.leaving().is_some() {
        settings.begin_close(None);
    }
    *settings_memory = None;
    *automation = None;
    *automation_memory = None;
}

/// True only when a dismissed snapshot was actually discarded. Owners
/// that keep a draft/sheet for paint can then perform their usual final cleanup.
fn cut_dismissed_tail<T>(live: bool, tail: &mut Option<T>) -> bool {
    !live && tail.take().is_some()
}

pub(super) fn cut_dismissed_tail_pub<T>(live: bool, tail: &mut Option<T>) -> bool {
    cut_dismissed_tail(live, tail)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum BlockingOverlay {
    Confirm,
    AutomationMemory,
    Automation,
    DeleteBot,
    SwitchBotAgent,
    BotInfo,
    BotCustomize,
    DeleteProjects,
    Project,
    Update,
    DeleteChats,
    DeleteSpace,
    Settings,
    Lightbox,
}

fn topmost(layers: &[(BlockingOverlay, bool)]) -> Option<BlockingOverlay> {
    layers
        .iter()
        .find_map(|&(overlay, visible)| visible.then_some(overlay))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum FocusLayer {
    Modal(BlockingOverlay),
    SettingsMemory,
}

#[derive(Default)]
pub(super) struct ModalFocus {
    active: Option<FocusLayer>,
    scope: Option<FocusHandle>,
    background: Option<(super::main_route::MainPage, u64, WeakFocusHandle)>,
    suspended: HashMap<FocusLayer, WeakFocusHandle>,
    generation: u64,
}

impl KeelWindow {
    /// Drop only already-dismissed paint snapshots across a Reduce Motion change.
    /// Leave the original generation-guarded expiry callbacks in place; empty
    /// tails are no-ops and reopening still gives any later tail a new generation.
    pub(super) fn cut_other_reduced_motion_modal_tails(&mut self) {
        self.cut_reduced_motion_confirm_tail();
        cut_dismissed_tail(
            self.bots.confirming_delete.is_some(),
            &mut self.bots.delete_leaving,
        );
        if cut_dismissed_tail(
            self.model_menu.acp.switch_confirm.is_some(),
            &mut self.model_menu.acp.switch_leaving,
        ) {
            if let Some(fx) = self.model_menu.acp.switch_fx.as_mut() {
                fx.cut();
            }
            self.model_menu.acp.switch_fx = None;
        }
        cut_dismissed_tail(self.bots.info_bot.is_some(), &mut self.bots.info_leaving);
        if cut_dismissed_tail(self.bots.customize_open, &mut self.bots.customize_leaving) {
            // Dismissal already pruned temporary avatars. This is the same
            // draft drop the settled exit would have performed.
            self.bots.customize_fx.cut();
            self.bots.customize = None;
        }
        if self.dm_find_fx.leaving(std::time::Instant::now()) {
            self.dm_find_fx.cut();
            self.dm_find = None;
        }
        cut_dismissed_tail(
            self.confirming_delete_projects.is_some(),
            &mut self.delete_projects_confirm_leaving,
        );
        if cut_dismissed_tail(self.project_modal_open, &mut self.project_modal_leaving) {
            // Finish the dismissed sheet in memory, including its close stamp.
            self.projects.close_sheet();
        }
        let update_open = self.update_confirm_open();
        cut_dismissed_tail(update_open, &mut self.updates.confirm_leaving);
        cut_dismissed_tail(
            self.confirming_delete_chats.is_some(),
            &mut self.delete_confirm_leaving,
        );
        cut_dismissed_tail(
            self.state.confirming_delete_space.is_some(),
            &mut self.delete_space_leaving,
        );
    }

    pub(super) fn topmost_blocking_overlay(&self) -> Option<BlockingOverlay> {
        use BlockingOverlay::*;
        // Front to back, matching root modal paint order. A normal exit
        // still blocks native children; applying Reduce Motion cuts it now.
        let keep_exits = !self.reduced();
        let mounted = |live, leaving| live || (keep_exits && leaving);
        let bot_info_id = self.bots.info_bot.as_ref().or_else(|| {
            keep_exits
                .then_some(self.bots.info_leaving.as_ref())
                .flatten()
                .map(|(_, id)| id)
        });
        topmost(&[
            (
                Confirm,
                mounted(self.confirm.is_open(), self.confirm.is_leaving()),
            ),
            (
                AutomationMemory,
                mounted(
                    self.automations.memory_draft.is_some(),
                    self.automations.memory_leaving.is_some(),
                ),
            ),
            (
                Automation,
                mounted(
                    self.automations.draft.is_some(),
                    self.automations.draft_leaving.is_some(),
                ),
            ),
            (
                DeleteBot,
                mounted(
                    self.bots.confirming_delete.is_some(),
                    self.bots.delete_leaving.is_some(),
                ),
            ),
            (
                SwitchBotAgent,
                mounted(
                    self.model_menu.acp.switch_confirm.is_some(),
                    self.model_menu.acp.switch_leaving.is_some(),
                ),
            ),
            (
                BotInfo,
                bot_info_id.is_some_and(|id| self.bots.store.by_id(id).is_some()),
            ),
            (
                BotCustomize,
                self.bots.customize.is_some()
                    && mounted(
                        self.bots.customize_open,
                        self.bots.customize_leaving.is_some(),
                    ),
            ),
            (
                DeleteProjects,
                mounted(
                    self.confirming_delete_projects.is_some(),
                    self.delete_projects_confirm_leaving.is_some(),
                ),
            ),
            (
                Project,
                self.projects.sheet_open()
                    && mounted(
                        self.project_modal_open,
                        self.project_modal_leaving.is_some(),
                    ),
            ),
            (
                Update,
                mounted(
                    self.update_confirm_open(),
                    self.updates.confirm_leaving.is_some(),
                ),
            ),
            (
                DeleteChats,
                mounted(
                    self.confirming_delete_chats.is_some(),
                    self.delete_confirm_leaving.is_some(),
                ),
            ),
            (
                DeleteSpace,
                mounted(
                    self.state.confirming_delete_space.is_some(),
                    self.delete_space_leaving.is_some(),
                ),
            ),
            (
                Settings,
                mounted(
                    self.settings_surface.is_open(),
                    self.settings_surface.mounted(),
                ),
            ),
            (
                Lightbox,
                self.lightbox.is_some()
                    && mounted(
                        self.lightbox_fx.shown(),
                        self.lightbox_fx.mounted(std::time::Instant::now()),
                    ),
            ),
        ])
    }

    /// Native AppKit children paint above GPUI, so hide them until a blocking
    /// layer is entirely out of the rendered scene.
    pub(super) fn has_blocking_overlay(&self) -> bool {
        self.topmost_blocking_overlay().is_some()
    }

    #[cfg(debug_assertions)]
    pub(super) fn dev_focus_within_blocking_scope(&self, window: &Window, cx: &gpui::App) -> bool {
        self.modal_focus
            .scope
            .as_ref()
            .is_some_and(|scope| scope.contains_focused(window, cx))
    }

    fn blocking_is_live(&self, overlay: BlockingOverlay) -> bool {
        use BlockingOverlay::*;
        match overlay {
            Confirm => self.confirm.is_open(),
            AutomationMemory => self.automations.memory_draft.is_some(),
            Automation => self.automations.draft.is_some(),
            DeleteBot => self.bots.confirming_delete.is_some(),
            SwitchBotAgent => self.model_menu.acp.switch_confirm.is_some(),
            BotInfo => self.bots.info_bot.is_some(),
            BotCustomize => self.bots.customize_open,
            DeleteProjects => self.confirming_delete_projects.is_some(),
            Project => self.project_modal_open,
            Update => self.update_confirm_open(),
            DeleteChats => self.confirming_delete_chats.is_some(),
            DeleteSpace => self.state.confirming_delete_space.is_some(),
            Settings => {
                self.settings_surface.is_open()
                    && (self.reduced()
                        || self.memory.modal_leaving.is_none()
                        || self.memory.modal.is_some())
            }
            Lightbox => self.lightbox_fx.shown(),
        }
    }

    fn focus_layer(&self, overlay: BlockingOverlay) -> FocusLayer {
        if overlay == BlockingOverlay::Settings
            && (self.memory.modal.is_some()
                || (!self.reduced() && self.memory.modal_leaving.is_some()))
        {
            FocusLayer::SettingsMemory
        } else {
            FocusLayer::Modal(overlay)
        }
    }

    pub(super) fn sync_modal_focus(
        &mut self,
        overlay: Option<BlockingOverlay>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let next = overlay.map(|layer| self.focus_layer(layer));
        let old = self.modal_focus.active;
        let focused = window.focused(cx);
        let page = self.main_page();
        let owner = self.chat_gen;
        if old.is_none() {
            // If a form already requested focus for a not-yet-rendered input,
            // retain the last valid background target rather than that input.
            if let Some(focus) = focused
                .as_ref()
                .filter(|f| self.focus_handle.contains(f, window))
            {
                self.modal_focus.background = Some((page, owner, focus.downgrade()));
            }
        }
        if old == next {
            // A control can disappear (for example, Cancel API key) without
            // dismissing the sheet. Keep focus in the visible sheet then too.
            if self
                .modal_focus
                .scope
                .as_ref()
                .is_none_or(|scope| scope.contains_focused(window, cx))
            {
                return;
            }
        } else {
            if let Some(old) = old
                && let Some(focus) = focused.as_ref()
                && self
                    .modal_focus
                    .scope
                    .as_ref()
                    .is_some_and(|scope| scope != focus && scope.contains(focus, window))
            {
                self.modal_focus.suspended.insert(old, focus.downgrade());
            }
            self.modal_focus.active = next;
            self.modal_focus.generation = self.modal_focus.generation.wrapping_add(1);
            // A fresh scope prevents an outgoing focus path from counting
            // as a new modal's. Deferred children keep their dispatch ancestry.
            self.modal_focus.scope = next.map(|_| cx.focus_handle());
        }
        let generation = self.modal_focus.generation;
        let this = cx.weak_entity();
        window.on_next_frame(move |window, cx| {
            let _ = this.update(cx, |this, cx| {
                if this.modal_focus.generation != generation
                    || this
                        .topmost_blocking_overlay()
                        .map(|layer| this.focus_layer(layer))
                        != this.modal_focus.active
                {
                    return;
                }
                if let Some(layer) = this.modal_focus.active {
                    let Some(scope) = this.modal_focus.scope.clone() else {
                        return;
                    };
                    if scope.contains_focused(window, cx) {
                        return;
                    }
                    if let Some(focus) = this
                        .modal_focus
                        .suspended
                        .remove(&layer)
                        .and_then(|f| f.upgrade())
                        && scope.contains(&focus, window)
                    {
                        focus.focus(window, cx);
                    } else {
                        scope.focus(window, cx);
                        this.step_modal_focus(false, window, cx);
                    }
                } else {
                    let restored = this
                        .modal_focus
                        .background
                        .take()
                        .filter(|(page, owner, _)| {
                            *page == this.main_page() && *owner == this.chat_gen
                        })
                        .and_then(|(_, _, previous)| previous.upgrade())
                        .filter(|focus| this.focus_handle.contains(focus, window));
                    this.modal_focus.suspended.clear();
                    if let Some(focus) = restored {
                        focus.focus(window, cx);
                    } else if !this.focus_handle.contains_focused(window, cx) {
                        this.focus_handle.focus(window, cx);
                    }
                }
            });
        });
    }

    pub(super) fn mount_blocking_scope(
        &self,
        overlay: BlockingOverlay,
        content: AnyElement,
    ) -> AnyElement {
        if self.focus_layer(overlay) == FocusLayer::SettingsMemory {
            // The nested memory editor, not the surrounding settings sheet,
            // owns the tab cycle while it is shown.
            return content;
        }
        self.modal_scope(content)
    }

    pub(super) fn mount_settings_memory_scope(&self, content: AnyElement) -> AnyElement {
        if self.modal_focus.active == Some(FocusLayer::SettingsMemory) {
            self.modal_scope(content)
        } else {
            content
        }
    }

    fn modal_scope(&self, content: AnyElement) -> AnyElement {
        let Some(scope) = &self.modal_focus.scope else {
            return content;
        };
        div()
            .id("active-modal-focus-scope")
            .absolute()
            .inset_0()
            .track_focus(scope)
            .tab_group()
            .role(gpui::Role::Dialog)
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .child(content)
            .into_any_element()
    }

    /// GPUI's tab group orders children but does not trap Tab. Traverse its
    /// real tab stops, accepting only a target inside the active dispatch
    /// subtree. No intermediate focus is painted; a no-stop modal keeps scope
    /// focus, so keyboard input cannot fall through to the old composer.
    pub(super) fn step_modal_focus(
        &self,
        reverse: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(scope) = self.modal_focus.scope.as_ref() else {
            return false;
        };
        if self
            .topmost_blocking_overlay()
            .is_some_and(|overlay| !self.blocking_is_live(overlay))
        {
            // Retained exit surfaces still occlude native views, but their
            // invisible controls must not receive the next Tab.
            scope.focus(window, cx);
            return true;
        }
        if self.topmost_blocking_overlay() == Some(BlockingOverlay::Automation)
            && self.step_automation_select_tab(reverse, window, cx)
        {
            return true;
        }
        let start = window.focused(cx);
        let mut first = None;
        for _ in 0..512 {
            if reverse {
                window.focus_prev(cx);
            } else {
                window.focus_next(cx);
            }
            let Some(candidate) = window.focused(cx) else {
                break;
            };
            if scope.contains(&candidate, window) {
                return true;
            }
            if start.as_ref() == Some(&candidate) || first.as_ref() == Some(&candidate) {
                break;
            }
            if first.is_none() {
                first = Some(candidate);
            }
        }
        scope.focus(window, cx);
        true
    }

    /// Dispatched ahead of focused editors' native Escape bindings. A rebound
    /// shortcut reaches this same path; the original Esc remains an editor key.
    pub(super) fn dismiss_overlay_from_key(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        use BlockingOverlay::*;
        self.menus_cut = true;
        match self.topmost_blocking_overlay() {
            Some(Confirm) => self.cut_confirm_modal(),
            Some(AutomationMemory) => {
                self.automations.memory_draft = None;
                self.automations.memory_leaving = None;
            }
            Some(Automation) => {
                if !self.dismiss_automation_select_from_key(window, cx) {
                    self.automations.draft = None;
                    self.automations.draft_leaving = None;
                }
            }
            Some(DeleteBot) => {
                self.dismiss_delete_bot(cx);
                self.bots.delete_leaving = None;
            }
            Some(SwitchBotAgent) => self.cut_switch_agent_modal(),
            Some(BotInfo) => {
                self.dismiss_bot_info(cx);
                self.bots.info_leaving = None;
            }
            Some(BotCustomize) => {
                self.dismiss_bot_customizer(cx);
                self.bots.customize_fx.cut();
                self.bots.customize_leaving = None;
                self.bots.customize = None;
            }
            Some(DeleteProjects) => {
                self.confirming_delete_projects = None;
                self.delete_projects_confirm_leaving = None;
            }
            Some(Project) => {
                self.project_modal_open = false;
                self.project_modal_leaving = None;
                self.projects.close_sheet();
            }
            Some(Update) => self.cut_update_confirm(),
            Some(DeleteChats) => {
                self.confirming_delete_chats = None;
                self.delete_confirm_leaving = None;
            }
            Some(DeleteSpace) => {
                self.state.confirming_delete_space = None;
                self.delete_space_leaving = None;
            }
            Some(Settings) => {
                if self.memory.confirm.take().is_some()
                    || self.shortcut_reset_confirm.take().is_some()
                {
                    // First back out of the confirmation nested in Settings.
                } else if self.memory.modal.is_some() || self.memory.modal_leaving.is_some() {
                    self.dismiss_memory_modal(cx);
                    self.memory.modal_leaving = None;
                } else if self.api_key_edit.is_some() {
                    self.cancel_api_key_edit(Some(window), cx);
                    self.api_key_closing = None;
                    if let Some(scope) = &self.modal_focus.scope {
                        scope.focus(window, cx);
                    }
                } else if self.account_confirm.is_some() {
                    self.cancel_account_confirm(cx);
                } else if self.show_sound_menu {
                    self.show_sound_menu = false;
                } else {
                    self.close_settings_from_key(cx);
                }
            }
            Some(Lightbox) => {
                if self.diagram_menu.take().is_none() {
                    self.close_lightbox_instant(cx);
                }
            }
            None => return self.dismiss_nonblocking_from_key(window, cx),
        }
        cx.notify();
        true
    }

    fn dismiss_nonblocking_from_key(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.summary_hover.dismiss() {
            cx.notify();
            return true;
        }
        if self.dismiss_dotify_from_key(window, cx) {
            return true;
        }
        if let Some(menu) = self.bubble_menu.take() {
            if let Some(focus) = menu.focus_return {
                focus.focus(window, cx);
            }
            cx.notify();
            return true;
        }
        if self.open_picker().is_some() {
            self.set_picker(None, cx);
            self.composer
                .update(cx, |input, cx| input.focus(window, cx));
            return true;
        }
        if self.mention.take().is_some() {
            cx.notify();
            return true;
        }
        if self.main_page() == crate::view::main_route::MainPage::Mcp {
            if self.dismiss_installed_mcp_overflow(window, cx) {
                return true;
            }
            if self.mcp.form.is_some() {
                self.close_mcp_form(cx);
            } else if self.mcp.detail.is_some() {
                self.dismiss_mcp_detail(cx);
            } else if !self.dismiss_installed_mcp_detail(true, window, cx) {
                self.close_pages();
                cx.notify();
            }
            return true;
        }
        if self.cancel_project_title_edit(window, cx) {
            return true;
        }
        if self.renaming_chat.is_some() {
            self.cancel_chat_title_rename(window, cx);
            return true;
        }
        if self.main_page() == crate::view::main_route::MainPage::Skills {
            if self.skills.modal_catalog.is_some() || self.skills.modal_catalog_leaving.is_some() {
                self.dismiss_catalog_modal(cx);
                self.skills.modal_catalog_leaving = None;
                cx.notify();
                return true;
            }
            if self.skills.modal_skill.is_some() || self.skills.modal_leaving.is_some() {
                self.dismiss_skill_modal(cx);
                self.skills.modal_leaving = None;
                cx.notify();
                return true;
            }
        }
        // Do not call the route-change cleanup here: short-circuit at the
        // first actual open menu so the next Dismiss backs out the next layer.
        if self.timer_close_menu()
            || self.diagram_menu.take().is_some()
            || self.automations.row_menu.take().is_some()
            || std::mem::take(&mut self.automations.run_menu)
            || self.bots.card_menu_bot.take().is_some()
            || std::mem::take(&mut self.bots.show_header_menu)
            || self.projects.close_scope()
            || self.projects.close_sheet()
            || self.sidebar_chat_menu.take().is_some()
            || std::mem::take(&mut self.sidebar_plus_menu)
            || self.state.space_menu.take().is_some()
            || std::mem::take(&mut self.state.show_overflow_menu)
            || std::mem::take(&mut self.show_permission_menu)
            || std::mem::take(&mut self.show_chat_menu)
            || std::mem::take(&mut self.show_sound_menu)
            || std::mem::take(&mut self.show_projects_menu)
        {
            cx.notify();
            return true;
        }
        if self.dm_history_back(window, cx) {
            return true;
        }
        if self.project_select_mode || !self.selected_projects.is_empty() {
            self.exit_project_select_mode(cx);
            return true;
        }
        if self.select_mode || !self.selected_chats.is_empty() {
            self.clear_selection(cx);
            return true;
        }
        use super::main_route::MainPage;
        if matches!(
            self.main_page(),
            MainPage::Skills | MainPage::ProjectHome | MainPage::Automations
        ) {
            self.close_pages();
        } else if self.main_page() == MainPage::Bots {
            use keel_proto::ChatStatus;
            if matches!(
                self.active_status(),
                Some(ChatStatus::Running | ChatStatus::AwaitingInput)
            ) {
                return false;
            }
            self.return_to_chats(cx);
        } else {
            return false;
        }
        cx.notify();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_cut_never_retains_an_invisible_blocker() {
        let mut settings = SettingsSurface::Open;
        settings.begin_close(Some(1));
        assert!(settings.mounted());
        assert!(!settings.is_open());
        settings.begin_close(None);
        assert!(!settings.mounted());
        assert!(!settings.finish_close(1));
    }

    #[test]
    fn stale_settings_close_timer_cannot_cut_a_reopened_sheet() {
        let mut settings = SettingsSurface::Open;
        settings.begin_close(Some(1));
        settings = SettingsSurface::Open;
        assert!(!settings.finish_close(1));
        assert!(settings.is_open());
        settings.begin_close(Some(2));
        assert!(!settings.finish_close(1));
        assert!(settings.finish_close(2));
        assert!(!settings.mounted());
    }

    #[test]
    fn reducing_motion_discards_retained_paint_before_normal_motion_returns() {
        let mut settings = SettingsSurface::Open;
        settings.begin_close(Some(11));
        let mut note = Some(12);
        let mut automation = Some(13);
        let mut automation_note = Some(14);
        cut_settings_automation_tails(
            false,
            false,
            &mut settings,
            &mut note,
            &mut automation,
            &mut automation_note,
        );
        assert_eq!(settings.leaving(), Some(11));
        assert_eq!((note, automation, automation_note), (Some(12), Some(13), Some(14)));

        cut_settings_automation_tails(
            false,
            true,
            &mut settings,
            &mut note,
            &mut automation,
            &mut automation_note,
        );
        cut_settings_automation_tails(
            true,
            false,
            &mut settings,
            &mut note,
            &mut automation,
            &mut automation_note,
        );
        assert!(!settings.mounted());
        assert_eq!((note, automation, automation_note), (None, None, None));

        // A timer from the discarded exit cannot close a fresh Settings sheet.
        settings = SettingsSurface::Open;
        assert!(!settings.finish_close(11));
        assert!(settings.is_open());
    }

    #[test]
    fn reducing_motion_keeps_an_interactive_settings_sheet_open() {
        let mut settings = SettingsSurface::Open;
        let mut note = Some(9);
        cut_settings_automation_tails(
            false,
            true,
            &mut settings,
            &mut note,
            &mut None::<u64>,
            &mut None::<u64>,
        );
        assert!(settings.is_open());
        assert_eq!(note, None);
    }

    #[test]
    fn restoring_motion_discards_tails_queued_while_reduced() {
        let mut settings = SettingsSurface::Open;
        settings.begin_close(Some(17));
        let mut closed_note = Some(18);
        let mut closed_automation = Some(19);
        let mut closed_automation_note = Some(20);
        cut_settings_automation_tails(
            true,
            false,
            &mut settings,
            &mut closed_note,
            &mut closed_automation,
            &mut closed_automation_note,
        );
        assert!(!settings.mounted());
        assert_eq!((closed_note, closed_automation, closed_automation_note), (None, None, None));
    }

    #[test]
    fn only_a_dismissed_tail_can_trigger_owner_cleanup() {
        let mut tail = Some((9, "paint-only draft"));
        assert!(!cut_dismissed_tail(true, &mut tail));
        assert_eq!(tail, Some((9, "paint-only draft")));
        assert!(cut_dismissed_tail(false, &mut tail));
        assert_eq!(tail, None);
        assert!(!cut_dismissed_tail(false, &mut tail));
    }

    #[test]
    fn a_dismiss_targets_one_frontmost_visible_layer() {
        use BlockingOverlay::*;
        assert_eq!(
            topmost(&[(Automation, true), (DeleteSpace, true), (Settings, true)]),
            Some(Automation)
        );
        assert_eq!(
            topmost(&[(Automation, false), (DeleteSpace, true), (Settings, true)]),
            Some(DeleteSpace)
        );
        assert_eq!(
            topmost(&[(Automation, false), (DeleteSpace, false), (Settings, true)]),
            Some(Settings)
        );
        assert_eq!(topmost(&[(DeleteSpace, false), (Settings, false)]), None);
    }
}
