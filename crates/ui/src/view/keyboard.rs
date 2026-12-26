//! Window-level keyboard actions and the hold-⌘ key-cap hints.

use gpui::{Context, Div, Focusable as _, prelude::*};
use keel_proto::ChatStatus;

use super::KeelWindow;
use crate::keys::{self, *};

impl KeelWindow {
    /// Find belongs to the visible direct conversation, never an editor in the
    /// side panel, the sidebar filter, or a teammate left behind by navigation.
    fn find_in_visible_dm(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) -> bool {
        if self.is_recording_shortcut()
            || self.has_blocking_overlay()
            || self.floating_chat_full_view()
            || self.browser_viewport_focused(window)
            || self.right_panel.focus.contains_focused(window, cx)
            || self.chats_filter.read(cx).focus_handle(cx).is_focused(window)
            || self.bots_filter.read(cx).focus_handle(cx).is_focused(window)
            || self.current_dm_header_bot().is_none()
        {
            return false;
        }
        self.open_dm_find(false, window, cx);
        true
    }

    /// Attach every window action to the root element.
    pub(super) fn bind_actions(&mut self, root: Div, cx: &mut Context<Self>) -> Div {
        root.key_context(keys::CONTEXT)
            .child(self.menu_click_lifecycle(cx))
            // InputState binds Cmd-F itself. Capture the semantic action before
            // the multiline draft can consume it; bare transcript focus uses
            // the raw key fallback below.
            .capture_action(cx.listener(|this, _: &gpui_base::input::Search, window, cx| {
                if this.find_in_visible_dm(window, cx) {
                    cx.stop_propagation();
                }
            }))
            // Before a focused input's own Cmd-C, which swallows it even when
            // empty: selected transcript text wins (unless the browser page has focus).
            .capture_action(cx.listener(|this, _: &gpui_base::input::Copy, window, cx| {
                if this.has_blocking_overlay()
                    || this.browser_viewport_focused(window)
                    || this.design_inline_text_focused(window, cx)
                    || this.floating_chat_focused(window, cx)
                {
                    return;
                }
                let text = gpui_base::TextSelection::selected_text(window, cx);
                if !text.trim().is_empty() {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                    cx.stop_propagation();
                }
            }))
            .on_action(cx.listener(|this, _: &NewChat, _, cx| {
                this.start_new_chat(cx);
            }))
            .on_action(cx.listener(|this, _: &RefreshApp, window, cx| {
                this.refresh_app(window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenSettings, _, cx| this.toggle_settings(cx)))
            .on_action(cx.listener(|this, _: &ZoomIn, _, cx| {
                this.set_zoom(crate::style::zoom_step(crate::style::zoom(), true), cx)
            }))
            .on_action(cx.listener(|this, _: &ZoomOut, _, cx| {
                this.set_zoom(crate::style::zoom_step(crate::style::zoom(), false), cx)
            }))
            .on_action(cx.listener(|this, _: &ZoomReset, _, cx| this.set_zoom(1.0, cx)))
            .on_action(cx.listener(|this, _: &FocusComposer, window, cx| {
                this.composer.update(cx, |s, cx| s.focus(window, cx));
            }))
            .on_action(cx.listener(|this, _: &AcceptPromptSuggestion, window, cx| {
                this.accept_suggestion(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ExpandSteps, _, cx| this.toggle_expand_steps(cx)))
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| {
                this.toggle_sidebar(cx);
            }))
            .on_action(
                cx.listener(|this, _: &ToggleTerminal, window, cx| {
                    this.toggle_terminal(window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &ToggleBrowser, window, cx| this.toggle_browser(window, cx)),
            )
            .on_action(cx.listener(|this, _: &ToggleRightPanel, window, cx| {
                this.toggle_right_panel(window, cx)
            }))
            .on_action(cx.listener(|this, _: &BrowserAddress, window, cx| {
                this.focus_browser_address(window, cx)
            }))
            .on_action(cx.listener(|this, _: &BrowserReload, _, cx| this.browser_reload(cx)))
            .on_action(cx.listener(|this, _: &BrowserBack, _, _| this.browser_history(false)))
            .on_action(cx.listener(|this, _: &BrowserForward, _, _| this.browser_history(true)))
            .on_action(cx.listener(|this, _: &BrowserExpand, _, cx| {
                this.toggle_right_panel_expand_from_key(cx)
            }))
            .on_action(cx.listener(|this, _: &BrowserEndSession, window, cx| {
                this.end_browser_session(window, cx)
            }))
            .on_action(cx.listener(|this, _: &BrowserNewTab, window, cx| {
                this.right_panel.skip_tab_transition();
                this.right_new_tab(window, cx);
            }))
            .on_action(
                cx.listener(|this, _: &ToggleFiles, window, cx| this.toggle_files(window, cx)),
            )
            .on_action(cx.listener(|this, _: &FilesSave, _, cx| this.files_save(false, cx)))
            .on_action(cx.listener(|this, _: &ReferenceDesignSelection, _, cx| {
                if this.design_frames_panel_visible()
                    && let Some(owner) = this.current_chat.clone()
                    && let Some(editor) = this.existing_design_editor(&owner)
                {
                    editor.update(cx, |editor, cx| editor.reference_selection(cx));
                }
            }))
            .on_action(cx.listener(|this, _: &BrowserCloseTab, window, cx| {
                this.right_panel.skip_tab_transition();
                this.browser_close_active_tab(window, cx)
            }))
            .on_action(cx.listener(|this, _: &TimerStartPause, _, cx| this.timer_start_pause(cx)))
            .on_action(cx.listener(|this, _: &TimerReset, _, cx| this.timer_reset(cx)))
            .on_action(cx.listener(|this, _: &ToggleTimer, _, cx| {
                this.timer_set_hidden(!this.timer.hidden, cx)
            }))
            .on_action(cx.listener(|this, _: &NextChat, _, cx| this.step_chat(1, cx)))
            .on_action(cx.listener(|this, _: &PrevChat, _, cx| this.step_chat(-1, cx)))
            .on_action(cx.listener(|this, _: &CloseTab, _, cx| {
                if let Some(id) = this.state.active_tab.clone() {
                    this.close_menus(cx);
                    this.close_pages();
                    this.state.close_tab(&id);
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &ArchiveChat, _, cx| {
                if let Some(id) = this.state.active_tab.clone() {
                    this.archive_chat(id, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ApprovePlan, window, cx| {
                if !this.design_chat_full_view() {
                    this.approve_pending_plan(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &TogglePlanMode, window, cx| {
                if !this.has_blocking_overlay()
                    && !this.browser_viewport_focused(window)
                    && this.selected_harness_supports_plan()
                {
                    this.toggle_plan_mode(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &StopRun, _, cx| {
                let busy = matches!(
                    this.active_status(),
                    Some(ChatStatus::Running | ChatStatus::AwaitingInput)
                );
                if busy {
                    this.handle_interrupt(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Dismiss, window, cx| {
                if this.dismiss_overlay_from_key(window, cx) {
                    return;
                }
                if this.right_panel_expanded() {
                    this.toggle_right_panel_expand_from_key(cx);
                } else if this.right_panel.open
                    && matches!(
                        this.right_panel_active_kind(),
                        Some(super::right_panel::RightTabKind::Subagents)
                    )
                    && this.subagent_open.is_some()
                {
                    this.close_subagent_session(cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &JumpTab1, _, cx| this.jump_tab(1, cx)))
            .on_action(cx.listener(|this, _: &JumpTab2, _, cx| this.jump_tab(2, cx)))
            .on_action(cx.listener(|this, _: &JumpTab3, _, cx| this.jump_tab(3, cx)))
            .on_action(cx.listener(|this, _: &JumpTab4, _, cx| this.jump_tab(4, cx)))
            .on_action(cx.listener(|this, _: &JumpTab5, _, cx| this.jump_tab(5, cx)))
            .on_action(cx.listener(|this, _: &JumpTab6, _, cx| this.jump_tab(6, cx)))
            .on_action(cx.listener(|this, _: &JumpTab7, _, cx| this.jump_tab(7, cx)))
            .on_action(cx.listener(|this, _: &JumpTab8, _, cx| this.jump_tab(8, cx)))
            .on_action(cx.listener(|this, _: &JumpTab9, _, cx| this.jump_tab(9, cx)))
            .on_modifiers_changed(cx.listener(
                |this, event: &gpui::ModifiersChangedEvent, _, cx| {
                    if this.is_recording_shortcut() {
                        this.update_shortcut_held_modifiers(event.modifiers, cx);
                    }
                },
            ))
            // Feature-specific keys; the configured Dismiss is handled before input actions.
            .capture_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if this.is_recording_shortcut() {
                    return;
                }
                let key = event.keystroke.key.as_str();
                let m = event.keystroke.modifiers;
                if key == "f"
                    && m.secondary(cx)
                    && !m.shift && !m.alt && !m.function && !(m.control && m.platform)
                    && this.find_in_visible_dm(window, cx)
                {
                    cx.stop_propagation();
                } else if !this.has_blocking_overlay() && this.dotify_key(event, window, cx) {
                    cx.stop_propagation();
                } else if let Some(super::Lightbox::Images { .. }) =
                    this.lightbox.as_ref().filter(|_| this.lightbox_fx.shown())
                    && !m.modified()
                    && matches!(key, "left" | "right")
                {
                    let delta = if key == "left" { -1 } else { 1 };
                    this.lightbox_step_from_key(delta, cx);
                    cx.stop_propagation();
                } else if let Some(super::Lightbox::Diagram { source, view, .. }) =
                    this.lightbox.as_ref().filter(|_| this.lightbox_fx.shown())
                    && !m.secondary(cx)
                    && matches!(key, "=" | "+" | "-" | "0")
                {
                    let natural = crate::mermaid::size(source).unwrap_or((1., 1.));
                    match key {
                        "0" => view.borrow_mut().reset(),
                        "-" => view.borrow_mut().zoom_center(1. / 1.25, natural),
                        _ => view.borrow_mut().zoom_center(1.25, natural),
                    }
                    cx.stop_propagation();
                    cx.notify();
                } else if this.diagram_menu.is_some() && (key == "down" || key == "up") {
                    this.diagram_menu_ix = (this.diagram_menu_ix + 1) % 2;
                    cx.stop_propagation();
                    cx.notify();
                } else if let Some(row_id) = this.diagram_menu.clone().filter(|_| key == "enter") {
                    this.diagram_menu = None;
                    let ix = this.diagram_menu_ix;
                    let dark = matches!(
                        window.appearance(),
                        gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark
                    );
                    let tokens = this.state.effective_tokens(dark);
                    if let Some(super::Lightbox::Diagram {
                        row_id: d_row,
                        source,
                        ..
                    }) = &this.lightbox
                    {
                        if *d_row == row_id {
                            let (c_row, c_src) = (d_row.clone(), source.clone());
                            if ix == 0 {
                                this.copy_code(c_row, c_src, cx);
                            } else {
                                this.copy_image(c_row, c_src, tokens, cx);
                            }
                        }
                    } else if let Some(item) =
                        this.transcript.items.iter().find(|i| i.row_id() == row_id)
                    {
                        if let crate::markdown::TranscriptBlock::Code { content, .. } = &item.block
                        {
                            if ix == 0 {
                                this.copy_code(row_id.clone(), content.clone(), cx);
                            } else {
                                this.copy_image(row_id.clone(), content.clone(), tokens, cx);
                            }
                        } else if let crate::markdown::TranscriptBlock::Chart { chart, .. } =
                            &item.block
                        {
                            if ix == 0 {
                                let csv = chart.to_csv();
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(csv));
                                this.mark_copied(row_id.clone(), cx);
                            } else {
                                this.copy_chart_image(row_id.clone(), chart.clone(), tokens, cx);
                            }
                        }
                    }
                    cx.stop_propagation();
                    cx.notify();
                } else if key == "v"
                    && m.secondary(cx)
                    && !m.shift
                    && !m.alt
                    && !this.has_blocking_overlay()
                    && !this.browser_viewport_focused(window)
                    && (!this.floating_chat_full_view() || this.floating_chat_focused(window, cx))
                    && this.paste_images(cx)
                {
                    // An image paste attaches; text pastes reach the field as usual.
                    cx.stop_propagation();
                }
            }))
    }

    fn step_chat(&mut self, delta: isize, cx: &mut Context<Self>) {
        let team = self.team_sidebar_active();
        let (rows, current) = if team {
            let mut ids = Vec::new();
            if self.bots_filter.read(cx).value().trim().is_empty() {
                ids.push(keel_proto::bots::DR_KEELEE_ID.to_owned());
            }
            ids.extend(self.team_rooms(cx).into_iter().map(|bot| bot.id));
            let selected = self
                .bots
                .selected_bot
                .as_ref()
                .or_else(|| self.active_bot().map(|bot| &bot.id));
            (ids, selected)
        } else {
            let query = self.chats_filter.read(cx).value().trim().to_lowercase();
            let ids = if query.is_empty() {
                self.sidebar_row_ids()
            } else {
                self.matching_chats(&query)
                    .into_iter()
                    .map(|(chat, _)| chat.id)
                    .collect()
            };
            (ids, self.state.active_tab.as_ref())
        };
        if rows.is_empty() {
            return;
        }
        let len = rows.len() as isize;
        let next = match current.and_then(|id| rows.iter().position(|r| r == id)) {
            Some(ix) => (ix as isize + delta).rem_euclid(len),
            None if delta < 0 => len - 1,
            None => 0,
        };
        let id = &rows[next as usize];
        if team {
            self.open_bot(id, cx);
        } else {
            self.close_menus(cx);
            self.close_pages();
            self.state.open_or_focus_tab(id);
            cx.notify();
        }
    }

    fn jump_tab(&mut self, n: usize, cx: &mut Context<Self>) {
        if let Some(id) = self.state.tab_at(n) {
            self.close_menus(cx);
            self.close_pages();
            self.state.active_tab = Some(id);
            cx.notify();
        }
    }

    /// Close every menu and picker. True when one was open.
    pub(super) fn close_menus(&mut self, cx: &mut Context<Self>) -> bool {
        if self.update_confirm_open() {
            self.dismiss_update_confirm(cx);
            if self.menus_cut {
                self.cut_update_confirm();
            }
            return true;
        }
        if self.skills.modal_skill.is_some() {
            self.dismiss_skill_modal(cx);
            if self.menus_cut {
                // Escape: the modal goes at once.
                self.skills.modal_leaving = None;
            }
            return true;
        }
        if self.skills.modal_catalog.is_some() {
            self.dismiss_catalog_modal(cx);
            if self.menus_cut {
                self.skills.modal_catalog_leaving = None;
            }
            return true;
        }
        if self.projects.sheet_open() {
            self.projects.close_sheet();
            cx.notify();
            return true;
        }
        let timer_menu = self.timer_close_menu();
        let diagram_menu = self.diagram_menu.take().is_some();
        let mut plan_menus = self.plan_panel.show_mode_menu;
        self.plan_panel.show_mode_menu = false;
        for card in self.plan_cards.values_mut() {
            if card.close_menus() {
                plan_menus = true;
            }
        }
        let scope_menu = self.projects.close_scope();
        let project_sheet = self.projects.close_sheet();
        // Close transient Find bar on menu dismissal, leaving the docked
        // Contact info side panel open when opening Customize or menus.
        let dm_find = self.dm_find.take().is_some();
        self.dm_find_fx.cut();
        let open = dm_find
            || timer_menu
            || diagram_menu
            || plan_menus
            || scope_menu
            || project_sheet
            || self.state.space_menu.is_some()
            || self.state.show_overflow_menu
            || self.open_picker().is_some()
            || self.show_permission_menu
            || self.show_chat_menu
            || self.show_sound_menu
            || self.confirming_delete_chats.is_some()
            || self.delete_confirm_leaving.is_some()
            || self.select_mode
            || !self.selected_chats.is_empty()
            || self.project_modal_open
            || self.automations.draft.is_some()
            || self.automations.memory_draft.is_some()
            || self.automations.row_menu.is_some()
            || self.automations.run_menu
            || self.bots.customize_open
            || self.bots.info_bot.is_some()
            || self.confirm.is_open()
            || self.bots.confirming_delete.is_some()
            || self.model_menu.acp.switch_confirm.is_some()
            || self.bots.show_header_menu
            || self.bots.card_menu_bot.is_some()
            || self.confirming_delete_projects.is_some()
            || self.delete_projects_confirm_leaving.is_some()
            || self.project_select_mode
            || !self.selected_projects.is_empty()
            || self.sidebar_chat_menu.is_some()
            || self.sidebar_plus_menu
            || self.show_projects_menu;
        // Escape backs out of modals/selection in orderly fashion.
        if self.bots.customize_open {
            self.dismiss_bot_customizer(cx);
        }
        if self.bots.info_bot.is_some() {
            self.dismiss_bot_info(cx);
        }
        if self.confirm.is_open() {
            self.dismiss_confirm_modal(cx);
        }
        if self.bots.confirming_delete.is_some() {
            self.dismiss_delete_bot(cx);
        }
        if self.model_menu.acp.switch_confirm.is_some() {
            self.dismiss_switch_agent_modal(cx);
        }
        self.bots.show_header_menu = false;
        self.bots.card_menu_bot = None;
        self.automations.row_menu = None;
        self.automations.run_menu = false;
        if self.project_modal_open {
            self.dismiss_project_modal(cx);
        }
        if self
            .automations
            .draft
            .as_ref()
            .is_some_and(|d| d.open_select.is_some())
        {
            self.close_automation_select(cx);
        } else if self.automations.draft.is_some() || self.automations.memory_draft.is_some() {
            self.automations.draft = None;
            self.automations.memory_draft = None;
        }
        if self.confirming_delete_projects.is_some() {
            self.dismiss_delete_projects_confirm(cx);
        } else if self.project_select_mode || !self.selected_projects.is_empty() {
            self.exit_project_select_mode(cx);
        }
        self.sidebar_chat_menu = None;
        self.sidebar_plus_menu = false;
        self.show_projects_menu = false;
        if self.confirming_delete_chats.is_some() {
            self.dismiss_delete_confirm(cx);
        } else {
            self.clear_selection(cx);
        }
        self.select_mode = false;
        self.state.space_menu = None;
        self.state.show_overflow_menu = false;
        self.composer_picker = None;
        self.show_permission_menu = false;
        self.show_chat_menu = false;
        self.show_sound_menu = false;
        if self.menus_cut {
            // Escape: modals go at once, without their leave fade.
            self.delete_confirm_leaving = None;
            self.delete_projects_confirm_leaving = None;
            if self.project_modal_leaving.take().is_some() {
                self.projects.close_sheet();
            }
        }
        if open {
            cx.notify();
        }
        open
    }
}
