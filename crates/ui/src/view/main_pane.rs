//! Window layout: sidebar | (tab strip, transcript, notice, composer).

use crate::hover_fade::HoverFadeExt;
use crate::style::zpx;
use crate::view::tooltip::TooltipExt;
use gpui::{
    AnyElement, ClickEvent, Context, ElementId, IntoElement, Render, Window,
    WindowAppearance, div, prelude::*, px,
};
use keel_proto::ChatStatus;
use keel_theme::{SyntaxPaintMap, Tokens, resolve_syntax_theme};

use super::main_route::MainRoute;
use super::overlay_routing::{BlockingOverlay, MODAL_LAYER, NOTICE_LAYER};

/// A panel can consume the release or lose it to a native view. End the
/// stale drag before TextSelectionLayer handles the next move in bubble.
/// Ending preserves the selected text for Copy.
fn selection_drag_guard() -> impl IntoElement {
    gpui::canvas(
        |_, _, _| {},
        |_, _, window, _| {
            window.on_mouse_event(|event: &gpui::MouseMoveEvent, phase, window, cx| {
                if phase == gpui::DispatchPhase::Capture
                    && event.pressed_button != Some(gpui::MouseButton::Left)
                {
                    gpui_base::TextSelection::end(window, cx);
                }
            });
        },
    )
    .absolute()
    .size_0()
}

fn image_toolbar_bottom(
    stage_height: gpui::Pixels,
    image_bottom: gpui::Pixels,
    toolbar_height: gpui::Pixels,
    inset: gpui::Pixels,
) -> gpui::Pixels {
    (stage_height - image_bottom + inset).min((stage_height - toolbar_height).max(px(0.)))
}

/// Snapshot of every input that [`super::transcript_list::TranscriptListView`] and
/// [`crate::transcript::RowContext`] depend on. When the transcript is idle and
/// nothing in this key changed, [`KeelWindow`] skips rebuilding `RowContext` and
/// skips writing `transcript_list`, keeping GPUI-Fast view retention and list scroll layers warm.
#[derive(PartialEq)]
pub(super) struct TranscriptSyncKey {
    items_gen: u64,
    tokens: Tokens,
    syntax: SyntaxPaintMap,
    reduced: bool,
    diagram_menu: Option<String>,
    diagram_menu_exit: Option<(String, u64)>,
    diagram_menu_ix: usize,
    diagram_menu_keyboard: bool,
    fold_gen: u64,
    copied: Option<(String, std::time::Instant)>,
    choice_turn: Option<crate::choices::ChoiceTurn>,
    merges: std::collections::HashMap<String, crate::transcript::MergeUi>,
    mr_fetches: std::collections::HashMap<String, crate::transcript::CardFetchUi>,
    armed_runs: std::collections::HashSet<String>,
    run_at: Option<std::time::Instant>,
    step_shown: Option<String>,
    tool_lines_len: usize,
    clock_epoch: std::time::Instant,
    viewport_h_bits: u32,
    column_bits: u32,
    dock_h_bits: u32,
    prose_max_w_bits: u32,
    column_w_bits: u32,
    dm_gutter_bits: Option<u32>,
    bubble_max_w_bits: Option<u32>,
    open_lines_ptr: usize,
    plan_running: bool,
    plan_cards: std::collections::HashMap<String, crate::plan::CardState>,
    subagents_gen: u64,
    geo_trace_on: bool,
    loader_row: Option<usize>,
    handoff_row: Option<usize>,
    loader_seed: (std::time::Instant, usize),
    loader_verbs_ptr: usize,
    loader_look: Option<crate::motion::RowLook>,
    loader_bot_id: Option<String>,
    dm_find_open: bool,
    dm_find_row: Option<String>,
    loader_extra_bot_ids: Vec<String>,
    bot_theme: Option<crate::transcript::BotChatTheme>,
    bot_messages_gen: u64,
    mention_bots: Vec<keel_proto::bots::Bot>,
    plain_thinking: bool,
}

use super::{KeelWindow, drag_region, editor_style};
use crate::icons::Icon;
use crate::style::{HEADER_HEIGHT, KeelStyled, SANS, apply_base_theme, c};
use crate::transcript::{RowAction, RowContext};

impl Render for KeelWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.set_rem_size(crate::style::ui_rem_size());
        if let Some((target_chat, text)) = self.pending_composer_restore.take() {
            if self.current_chat.as_ref() == Some(&target_chat) {
                self.composer.update(cx, |s, cx| {
                    s.set_value(text, window, cx);
                    s.focus(window, cx);
                });
            }
        }
        self.frame_now.set(Some(std::time::Instant::now()));
        self.menus_cut_now = std::mem::take(&mut self.menus_cut);
        self.sync_active_chat(window, cx);
        self.apply_teammate_starter(window, cx);
        self.sync_prompt_suggestion(window, cx);
        self.fullscreen = window.is_fullscreen();

        let system_dark = matches!(
            window.appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        );
        let t = self.state.effective_tokens(system_dark);
        // Live: the OS value is cached, and the user's override takes precedence.
        self.transcript.reduced_motion = self.effective_reduced_motion();
        super::tooltip::set_reduced(self.transcript.reduced_motion);

        if self.input_style_for != Some(t) {
            self.input_style_for = Some(t);
            apply_base_theme(t, cx);
            let style = editor_style(t);
            for input in [
                &self.composer,
                &self.question_input,
                &self.dotify_desc,
                &self.memory_body,
                &self.mcp_env_input,
                &self.mcp_headers_input,
            ] {
                input.update(cx, |s, cx| {
                    s.set_editor_style(style.clone());
                    cx.notify();
                });
            }
            if let Some(editor) = self.files.editor() {
                let code = super::files_panel::code_editor_style(
                    t,
                    resolve_syntax_theme(self.state.ui_settings.theme, system_dark),
                );
                editor.update(cx, |s, cx| {
                    s.set_editor_style(code);
                    cx.notify();
                });
            }
            self.picker_filter.update(cx, |s, cx| {
                s.set_editor_style(style.clone());
                cx.notify();
            });
            for input in [
                &self.rename_input,
                &self.chat_title_input,
                &self.browser_sites,
                &self.dotify_token,
                &self.api_key_input,
                &self.dotify_search,
                &self.skills_filter,
                &self.shortcuts_filter,
                &self.chats_filter,
                &self.bots_filter,
                &self.memory_desc,
                &self.browser.address,
            ] {
                input.update(cx, |s, cx| {
                    s.set_editor_style(style.clone());
                    cx.notify();
                });
            }
            if let Some(sheet) = &self.projects.sheet {
                sheet.name.update(cx, |s, _cx| {
                    s.set_editor_style(style.clone());
                });
                for row in &sheet.rows {
                    row.alias.update(cx, |s, _cx| {
                        s.set_editor_style(style.clone());
                    });
                    row.letter.update(cx, |s, _cx| {
                        s.set_editor_style(style.clone());
                    });
                }
            }
        }

        let route = self.main_route();
        let panel_needs_text = self.current_panel().map(|panel| panel.needs_text());
        let show_question =
            (route.uses_message_dock() || route == MainRoute::Bots) && self.question_dock_visible();
        if self.focus_question && show_question && !self.has_blocking_overlay() {
            self.focus_question = false;
            if panel_needs_text == Some(true) {
                self.question_input.update(cx, |s, cx| s.focus(window, cx));
            } else {
                window.focus(&self.focus_handle, cx);
            }
        }

        let reduced = self.reduced();

        // New-chat hero: on entry its animations replay; on exit the composer
        // drops from the middle to its dock while the transcript fills in.
        let hero = route == MainRoute::NewChat;
        if hero != (self.rendered_route == MainRoute::NewChat) {
            self.hero_gen += 1;
            let composer_drop = self.rendered_route == MainRoute::NewChat
                && route == MainRoute::Chat
                && !reduced;
            self.hero_exit = composer_drop.then(|| (0., std::time::Instant::now()));
            self.hero_from = composer_drop.then(|| self.hero_panel.get()).flatten();
            self.dock_slot.set(None);
            if matches!(self.rendered_route, MainRoute::Chat | MainRoute::NewChat)
                && matches!(route, MainRoute::Chat | MainRoute::NewChat)
            {
                self.sync_right_panel_hero_transition(hero);
            }
        } else if route != MainRoute::Chat {
            self.hero_exit = None;
        }
        // Hero and ordinary chat have their own composer motion and share a
        // page rank; do not also replay a full-page slide on that transition.
        if route.motion_rank() != self.rendered_route.motion_rank() {
            self.page_from = self.rendered_route;
            self.page_at = (!reduced).then(|| (0., std::time::Instant::now()));
        }
        if reduced {
            self.page_at = None;
        }
        self.rendered_route = route;
        // Progress advances at most one 60 Hz frame per frame: the new page's
        // slow first build delays the glide rather than skipping half of it.
        let page_look = self.page_at.and_then(|(t, last)| {
            let t =
                t + last.elapsed().as_secs_f32().min(1. / 60.) / crate::motion::SLOW.as_secs_f32();
            self.page_at = (t < 1.).then(|| (t, std::time::Instant::now()));
            let e = crate::motion::ease_out(t.min(1.));
            let side = if route.motion_rank() > self.page_from.motion_rank() {
                1.
            } else {
                -1.
            };
            (t < 1.).then_some((e, side * 16. * (1. - e)))
        });
        if page_look.is_some() {
            window.request_animation_frame();
        }
        let hero_t = if !reduced && self.hero_exiting() {
            self.hero_exit_progress()
        } else if self.hero_exit.is_some() {
            // Reduced motion: finish at once.
            self.hero_exit = None;
            1.
        } else {
            1.
        };
        let exiting = !reduced && hero_t < 1.;
        if exiting {
            window.request_animation_frame();
        }
        // Landing dock height once the drop knows its rest slot, so the
        // transcript's tail padding is right before the chat fades in (cold
        // launch used to keep dock_h at 0 for the whole exit, then snap).
        if exiting {
            if let Some(slot) = self.dock_slot.get() {
                let h = f32::from(slot.size.height);
                if h > 1. && (self.dock_h.get() - h).abs() > 0.5 {
                    self.dock_h.set(h);
                }
            }
        }
        let hero_gen = self.hero_gen;

        // The timer's corner layer: over the transcript when there is one
        // (so bottom corners clear the composer), else under the header.
        let page_timer = hero
            .then(|| self.render_timer_corners(t, HEADER_HEIGHT, cx))
            .flatten();

        self.sync_dm_shared_motion(window);
        let floating_chat = self.floating_chat_full_view();
        let question_dock = self.prepare_question_dock(show_question, exiting, window);
        let card_moving = question_dock.moving;
        let sliding = self.sidebar_toggling();
        let now = std::time::Instant::now();
        self.sidebar_folds
            .retain(|_, fold| !reduced && !fold.done(now));
        if self.peek_motion.is_some_and(|m| reduced || m.done(now)) {
            self.peek_motion = None;
        }
        if !self.sidebar_folds.is_empty() || self.peek_motion.is_some() {
            window.request_animation_frame();
        }
        let right_sliding = self.right_panel_toggling();
        let expanding = self.right_panel_expanding();
        if sliding || right_sliding || expanding {
            window.request_animation_frame();
        }
        let dotify_entering = self.dotify.open
            && super::dotify::ms_since(self.dotify.open_at) < crate::dotify::ENTRY_DONE_MS + 100.;
        let boxing = self.lightbox_fx.animating(std::time::Instant::now());
        let probe = (crate::frame_probe::enabled()
            && (sliding || right_sliding || expanding || card_moving || dotify_entering || boxing))
            .then(|| {
                self.frame_probe.frame(if boxing {
                    "lightbox"
                } else if dotify_entering {
                    "dotify"
                } else if expanding {
                    if self.right_panel_expanded() {
                        "right-panel-expand"
                    } else {
                        "right-panel-restore"
                    }
                } else if sliding || right_sliding {
                    if self.state.ui_settings.sidebar_collapsed {
                        "collapse"
                    } else {
                        "expand"
                    }
                } else {
                    "card"
                })
            });
        if probe.is_none() {
            self.frame_probe.reset();
        }
        let (probe, probe_end) = probe.unzip();

        // Both title states use the same solid ink for the resolved theme.
        let hero_ink = c(t.text);
        let compact_artifacts = self.compact_artifact_split(window);
        let root = div();
        self.bind_actions(root, cx)
            .child(gpui_base::TextSelectionLayer)
            .child(selection_drag_guard())
            .children(probe)
            .relative()
            .size_full()
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .flex()
            .flex_row()
            .font_family(SANS)
            .t_body()
            .bg(c(t.window))
            .text_color(c(t.text))
            .child(self.right_panel_resize_listeners(cx))
            .when(self.resizing_sidebar || self.right_panel_resize_active(), |d| {
                d.cursor_col_resize()
            })
            .on_mouse_move(cx.listener(|this, event: &gpui::MouseMoveEvent, _, cx| {
                if this.resizing_sidebar {
                    this.state.set_sidebar_width(f32::from(event.position.x));
                    cx.notify();
                }
            }))
            .on_mouse_up(
                gpui::MouseButton::Left,
                cx.listener(|this, _: &gpui::MouseUpEvent, _, cx| {
                    if this.resizing_sidebar {
                        this.resizing_sidebar = false;
                        this.state.save_settings();
                        cx.notify();
                    }
                }),
            )
            .when(!compact_artifacts, |d| d.children(self.render_sidebar_animated(t, window, cx)))
            .child(
                // The still layer: an opaque backing and the hero's picture, which
                // must not ride the page glide (a sliding full-pane image
                // reads as the screen shaking).
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .bg(c(t.window))
                    .when(hero || exiting, |d| {
                        let u = if hero { 0. } else { hero_t };
                        d.child(self.render_hero_backdrop(t, u, window))
                    })
                    .when(exiting, |d| {
                        d.children(self.render_hero_title_exit(hero_gen, reduced, hero_ink))
                    })
                    .child(
                        div()
                            .relative()
                            .size_full()
                            .flex()
                            .flex_col()
                            .when_some(page_look, |d, (opacity, dx)| {
                                d.opacity(opacity).left(zpx(dx))
                            })
                            .map(|d| {
                                let active_bot = self.active_bot().cloned();
                                if route == MainRoute::ProjectHome {
                                    d.child(self.render_project_home(t, window, cx)).child(
                                        self.render_header(t, window, true, false, false, cx),
                                    )
                                } else if route == MainRoute::Skills {
                                    d.child(self.render_skills_page(t, cx)).child(
                                        self.render_header(t, window, true, false, false, cx),
                                    )
                                } else if route == MainRoute::Mcp {
                                    d.child(self.render_mcp_page(t, cx)).child(
                                        self.render_header(t, window, true, false, false, cx),
                                    )
                                } else if route == MainRoute::Automations {
                                    d.child(self.render_automations_page(t, window, cx)).child(
                                        self.render_header(t, window, true, false, false, cx),
                                    )
                                } else if route == MainRoute::Bots {
                                    d.child(self.render_bots_page(t, question_dock, window, cx))
                                } else if hero {
                                    let composer = self
                                        .render_composer(t, window, true, cx)
                                        .into_any_element();
                                    d.child(self.render_hero_center(composer, hero_gen, reduced, hero_ink))
                                        .child(
                                            self.render_header(t, window, true, false, false, cx),
                                        )
                                } else if route == MainRoute::BotChat
                                    && let Some(bot) = active_bot
                                {
                                    d.child(self.render_dm_session(bot, question_dock, t, window, cx))
                                } else {
                                    d.child(
                                        self.render_transcript(t, window, cx).into_any_element(),
                                    )
                                    // The loader rides inline after the newest row; with
                                    // no rows yet there is nothing to sit under.
                                    .children(
                                        self.transcript
                                            .items
                                            .is_empty()
                                            .then(|| self.render_thinking(t, window))
                                            .flatten(),
                                    )
                                    .child(self.render_header(t, window, false, exiting, false, cx))
                                }
                            })
                            .children(page_timer)
                            .when(!floating_chat && route == MainRoute::Chat, |d| {
                                self.sync_chat_timeline(t, cx);
                                let composer = (!question_dock.show_card || question_dock.moving)
                                    .then(|| {
                                        let composer = self.render_composer(t, window, false, cx).into_any_element();
                                        let composer = if exiting {
                                            self.render_composer_drop(
                                                composer, window, hero_gen, reduced,
                                            )
                                        } else {
                                            composer
                                        };
                                        div()
                                            .children(self.render_queued_sends(t, false, None))
                                            .child(composer)
                                            .into_any_element()
                                    });
                                d.child(self.render_chat_dock(
                                    question_dock,
                                    composer,
                                    exiting,
                                    t,
                                    window,
                                    cx,
                                ))
                            })
                            .children(self.render_chat_menu(t, cx)),
                    ),
            )
            .children(self.render_right_panel(
                t,
                t == keel_theme::Tokens::dark(),
                floating_chat.then_some(show_question),
                window,
                cx,
            ))
            // Last children: paint over the content.
            .when(!compact_artifacts, |d| d.children(self.render_sidebar_trigger(t, window, cx)))
            .children(self.render_right_panel_trigger(t, !self.right_panel_surface_allowed(), window, cx))
            .when(!compact_artifacts, |d| d.children(self.render_sidebar_peek(t, cx)))
            .children(
                self.render_zoom_toast(t)
                    .map(|notice| gpui::deferred(notice).with_priority(NOTICE_LAYER)),
            )
            // A link tooltip fading out (gpui drops the real one at once).
            .children(crate::transcript::url_tip_ghosts(window))
            .children(
                self.render_notice(t, cx)
                    .map(|notice| gpui::deferred(notice).with_priority(NOTICE_LAYER)),
            )
            .children(self.render_timer_menu(t, cx))
            .children(if self.dotify_visible() {
                self.render_dotify_overlay(t, window, cx)
            } else {
                Vec::new()
            })
            .children(self.render_timer_drag(t, cx))
            .children(self.render_session_summary_card(t, window, cx))
            .children(self.render_project_folder_card(t, window, cx))
            .children(
                (!self.has_blocking_overlay())
                    .then(|| self.render_bubble_menu(t, cx))
                    .flatten(),
            )
            .children(self.render_blocking_overlay(t, window, cx))
            .children(self.render_app_refresh_bar(t, window))
            .children(probe_end)
    }
}

impl KeelWindow {
    /// Only the highest blocking surface is mounted. Lower sheets keep their
    /// draft/state but contribute no scrim, tab stops or deferred popovers.
    fn render_blocking_overlay(
        &mut self,
        t: Tokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        use BlockingOverlay::*;
        let active = self.topmost_blocking_overlay();
        self.sync_modal_focus(active, window, cx);
        let active = active?;
        let modal = match active {
            Confirm => self.render_confirm_modal(t, window, cx).map(|modal| {
                gpui::deferred(modal)
                    .with_priority(MODAL_LAYER)
                    .into_any_element()
            }),
            AutomationMemory => self
                .render_automation_memory_modal_overlay(t, window, cx)
                .map(|modal| {
                    gpui::deferred(modal)
                        .with_priority(MODAL_LAYER)
                        .into_any_element()
                }),
            Automation => self
                .render_automation_modal_overlay(t, window, cx)
                .map(|modal| {
                    gpui::deferred(modal)
                        .with_priority(MODAL_LAYER)
                        .into_any_element()
                }),
            DeleteBot => self.render_delete_bot_modal(t, cx).map(|modal| {
                gpui::deferred(modal)
                    .with_priority(MODAL_LAYER)
                    .into_any_element()
            }),
            SwitchBotAgent => self.render_switch_agent_modal(t, window, cx).map(|modal| {
                gpui::deferred(modal)
                    .with_priority(MODAL_LAYER)
                    .into_any_element()
            }),
            BotInfo => self.render_bot_info_modal(t, cx).map(|modal| {
                gpui::deferred(modal)
                    .with_priority(MODAL_LAYER)
                    .into_any_element()
            }),
            BotCustomize => self.render_bot_customize_modal(t, window, cx).map(|modal| {
                gpui::deferred(modal)
                    .with_priority(MODAL_LAYER)
                    .into_any_element()
            }),
            DeleteProjects => self
                .render_delete_projects_modal(t, cx)
                .map(IntoElement::into_any_element),
            Project => self
                .render_project_modal(t, window, cx)
                .map(IntoElement::into_any_element),
            Update => self
                .render_update_confirm(t, cx)
                .map(IntoElement::into_any_element),
            DeleteChats => self
                .render_delete_chats_modal(t, cx)
                .map(IntoElement::into_any_element),
            DeleteSpace => self
                .render_delete_space_modal(t, cx)
                .map(IntoElement::into_any_element),
            Settings => Some(
                gpui::deferred(self.render_settings_modal(t, window, cx))
                    .with_priority(MODAL_LAYER)
                    .into_any_element(),
            ),
            Lightbox => self
                .render_lightbox(t, window, cx)
                .map(IntoElement::into_any_element),
        };
        modal.map(|modal| self.mount_blocking_scope(active, modal))
    }

    fn open_bubble_menu(
        &mut self,
        position: gpui::Point<gpui::Pixels>,
        row_id: &str,
        keyboard_window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let items = &self.transcript.items;
        let Some(item) = items.iter().find(|item| item.row_id() == row_id) else {
            return;
        };
        let dm_bot = self.active_bot();
        let author_bot = self
            .messages
            .get(&item.message_id)
            .and_then(|message| message.bot_id.as_deref())
            .and_then(|id| self.bots.store.by_id(id));
        let author = if item.role == "user" {
            "You".to_string()
        } else if let Some(bot) = dm_bot.or(author_bot) {
            bot.name.clone()
        } else {
            "Main agent".to_string()
        };
        let bot_id = author_bot.map(|bot| bot.id.clone());
        let (text, image) = if dm_bot.is_some() {
            (
                crate::transcript::block_markdown(&item.block),
                crate::transcript::bubble_image(&item.block),
            )
        } else {
            let Some(ix) = items
                .iter()
                .rposition(|row| row.message_id == item.message_id)
            else {
                return;
            };
            (
                crate::transcript::message_text(items, ix),
                crate::transcript::bubble_image(&item.block)
                    .or_else(|| crate::transcript::message_image(items, ix)),
            )
        };
        let text = text.filter(|text| !text.trim().is_empty());
        if text.is_some() || image.is_some() {
            self.diagram_menu = None;
            self.bubble_menu = Some(super::BubbleMenu {
                position,
                focus_return: keyboard_window
                    .as_ref()
                    .and_then(|window| window.focused(cx)),
                author,
                bot_id,
                text,
                image,
            });
            if let Some(window) = keyboard_window {
                self.bubble_copy_focus.focus(window, cx);
            }
            cx.notify();
        }
    }

    /// Context actions close immediately: the transcript anchor may be recycled,
    /// and Copy/Reply must not keep a selectable stale message or steal composer focus.
    fn render_bubble_menu(&self, t: Tokens, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let menu = self.bubble_menu.as_ref()?;
        let mut items = vec![
            super::menu_action("bubble-copy", Icon::Copy.el(zpx(14.)), false, t)
                .track_focus(&self.bubble_copy_focus)
                .tab_stop(true)
                .focus_visible(|s| s.bg(c(t.selected)))
                .child("Copy")
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    if let Some(menu) = this.bubble_menu.take() {
                        if let Some(focus) = menu.focus_return {
                            focus.focus(window, cx);
                        }
                        if let Some(text) = menu.text {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                        } else if let Some(image) = menu.image {
                            let path = this.resolve_image_path(&image);
                            this.copy_local_image_file("bubble-image".into(), path, cx);
                        }
                    }
                    cx.notify();
                }))
                .into_any_element(),
        ];
        items.push(
            super::menu_action("bubble-reply", Icon::Comment.el(zpx(14.)), false, t)
                .focusable()
                .tab_stop(true)
                .focus_visible(|s| s.bg(c(t.selected)))
                .child("Reply")
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    if let Some(menu) = this.bubble_menu.take() {
                        let mut excerpt = menu
                            .text
                            .as_deref()
                            .map(|text| {
                                keel_proto::command::split_reply(text)
                                    .map_or(text, |(_, _, body)| body)
                            })
                            .filter(|text| !text.trim().is_empty())
                            .unwrap_or("[Image attachment]")
                            .to_string();
                        if let Some((end, _)) = excerpt.char_indices().nth(4000) {
                            excerpt.truncate(end);
                            excerpt.push('…');
                        }
                        this.reply_draft = Some(super::ReplyDraft {
                            author: menu.author,
                            excerpt,
                            bot_id: menu.bot_id,
                        });
                        this.composer
                            .update(cx, |input, cx| input.focus(window, cx));
                    }
                    cx.notify();
                }))
                .into_any_element(),
        );
        Some(super::floating_menu_positioned(
            "bubble-menu",
            t,
            124.,
            gpui::Anchor::TopLeft,
            Some(menu.position),
            false,
            None,
            self.reduced() || menu.focus_return.is_some(),
            cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
                this.bubble_menu = None;
                cx.notify();
            }),
            items,
        ))
    }

    /// Sleek non-blocking hairline sweep along the top edge of the window when
    /// the user triggers ⌘R (`RefreshApp`). Fast ease-out-strong travel with a
    /// luminous leading edge that dissolves smoothly before settling.
    fn render_app_refresh_bar(
        &mut self,
        t: Tokens,
        window: &mut Window,
    ) -> Option<gpui::AnyElement> {
        let (started, _gen) = self.app_refresh?;
        let elapsed_ms = started.elapsed().as_secs_f32() * 1000.;
        if self.reduced() || elapsed_ms >= 460. {
            self.app_refresh = None;
            return None;
        }
        window.request_animation_frame();
        let sweep_u = (elapsed_ms / 320.).clamp(0., 1.);
        let width_frac = crate::motion::ease_out_strong(sweep_u);
        let fade_u = ((elapsed_ms - 240.) / 220.).clamp(0., 1.);
        let opacity = 1.0 - crate::motion::ease_out(fade_u);

        if opacity <= 0.004 {
            return None;
        }

        let accent = c(t.accent);
        let tip = gpui::hsla(
            accent.h,
            (accent.s * 0.85).clamp(0., 1.),
            (accent.l + 0.18).min(0.96),
            opacity,
        );
        let tail = gpui::hsla(accent.h, accent.s, accent.l, opacity * 0.72);
        let soft = gpui::hsla(accent.h, accent.s, accent.l, opacity * 0.22);

        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .h(px(3.))
                .overflow_hidden()
                .child(
                    div()
                        .relative()
                        .h(px(2.))
                        .w(gpui::relative(width_frac.max(0.02)))
                        .rounded_r(px(2.))
                        .bg(gpui::linear_gradient(
                            90.,
                            gpui::linear_color_stop(soft, 0.),
                            gpui::linear_color_stop(tail, 0.72),
                        ))
                        .child(
                            div()
                                .absolute()
                                .top_0()
                                .right_0()
                                .bottom_0()
                                .w(px(56.))
                                .rounded_r(px(2.))
                                .bg(gpui::linear_gradient(
                                    90.,
                                    gpui::linear_color_stop(gpui::transparent_black(), 0.),
                                    gpui::linear_color_stop(tip, 1.),
                                )),
                        ),
                )
                .into_any_element(),
        )
    }
}

/// New-session headline words split into groups for their staggered entrance.
const HERO_LEAD_WORDS: &[&str] = &["What", "you", "will", "be"];
const HERO_FOCAL_WORDS: &[&str] = &["working", "on?"];

#[derive(Clone, Copy)]
enum HeroStyle {
    Lead,
    Focal,
}

/// A single display word shaped with OpenType kerning and optical tracking.
struct HeroWord {
    text: &'static str,
    style: HeroStyle,
    ink: gpui::Hsla,
}

impl HeroWord {
    fn spec(&self) -> (&'static str, f32, f32, f32, gpui::FontWeight, f32, gpui::Hsla) {
        let (weight, tracking) = match self.style {
            HeroStyle::Lead => (gpui::FontWeight::NORMAL, -0.038),
            HeroStyle::Focal => (gpui::FontWeight::MEDIUM, -0.044),
        };
        (SANS, 40., 48., 37., weight, tracking, self.ink)
    }
}

impl gpui::IntoElement for HeroWord {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl gpui::Element for HeroWord {
    type RequestLayoutState = (
        gpui::ShapedLine,
        gpui::Pixels,
        gpui::Pixels,
        gpui::Pixels,
        gpui::Hsla,
    );
    type PrepaintState = ();

    fn id(&self) -> Option<gpui::ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut gpui::App,
    ) -> (gpui::LayoutId, Self::RequestLayoutState) {
        let (family, size_px, line_h_px, baseline_px, weight, tracking_em, color) = self.spec();
        let font_size = zpx(size_px);
        let line_height = zpx(line_h_px);
        let baseline = zpx(baseline_px);
        let tracking = font_size * tracking_em;
        let run = gpui::TextRun {
            len: self.text.len(),
            font: gpui::Font {
                weight,
                ..gpui::font(family)
            },
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let shaped = window
            .text_system()
            .shape_line(self.text.into(), font_size, &[run], None);
        let glyph_count: usize = shaped.runs.iter().map(|r| r.glyphs.len()).sum();
        let tracked_w =
            (shaped.width + tracking * glyph_count.saturating_sub(1) as f32).max(px(0.));
        let mut style = gpui::Style::default();
        style.size.width = tracked_w.into();
        style.size.height = line_height.into();
        let layout_id = window.request_layout(style, [], cx);
        (layout_id, (shaped, font_size, baseline, tracking, color))
    }

    fn prepaint(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        _bounds: gpui::Bounds<gpui::Pixels>,
        _state: &mut Self::RequestLayoutState,
        _window: &mut Window,
        _cx: &mut gpui::App,
    ) {
    }

    fn paint(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: gpui::Bounds<gpui::Pixels>,
        (shaped, font_size, baseline, tracking, color): &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        _cx: &mut gpui::App,
    ) {
        let baseline_y = bounds.origin.y + *baseline;
        let mut k = 0usize;
        for run in &shaped.runs {
            for glyph in &run.glyphs {
                let origin = gpui::point(
                    bounds.origin.x + glyph.position.x + *tracking * k as f32,
                    baseline_y + glyph.position.y,
                );
                let _ = window.paint_glyph(origin, run.font_id, glyph.id, *font_size, *color);
                k += 1;
            }
        }
    }
}

fn hero_title_word(text: &'static str, style: HeroStyle, ink: gpui::Hsla) -> gpui::Div {
    div().relative().flex_none().child(HeroWord { text, style, ink })
}

fn hero_focal_group(words: impl IntoIterator<Item = gpui::AnyElement>) -> gpui::Div {
    div()
        .relative()
        .flex_none()
        .flex()
        .flex_col()
        .items_center()
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_x(zpx(9.))
                .children(words),
        )
        // Preserve the measured title geometry without painting an underline.
        .child(div().h(px(1.)).mt(zpx(-4.)))
}

/// Sleek centered single-line Geist display sentence.
fn hero_title_row(
    lead: impl IntoIterator<Item = gpui::AnyElement>,
    focal: gpui::AnyElement,
) -> gpui::Div {
    div()
        .relative()
        .w_full()
        .px(zpx(24.))
        .flex()
        .flex_wrap()
        .justify_center()
        .items_center()
        .gap_x(zpx(9.))
        .children(lead)
        .child(focal)
}

/// Space under the newest message, on top of the composer dock's own padding.
/// Tight enough that the newest turn stays anchored to the composer.
pub(super) const TAIL_ROOM: f32 = 28.;

/// The Team inbox and a separately opened teammate conversation use the same
/// reading measure, including when Shared is docked beside the conversation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct TeammateMessageRail {
    pub(super) gutter: gpui::Pixels,
    pub(super) content_w: gpui::Pixels,
}

fn teammate_message_rail_for(pane_w: f32, column_cap: f32, zoom: f32) -> TeammateMessageRail {
    let gutter = (if pane_w < 420. * zoom { 12. } else { 16. }) * zoom;
    let column = pane_w.min(column_cap).round();
    TeammateMessageRail {
        gutter: px(gutter),
        content_w: px((column - 2. * gutter).max(1.)),
    }
}
/// The longest a switched-to chat stays hidden waiting for its history.
const CHAT_REVEAL_WAIT: std::time::Duration = std::time::Duration::from_millis(400);
/// A history load shorter than this shows no skeleton.
const SKELETON_DELAY: std::time::Duration = std::time::Duration::from_millis(150);
/// How long each loader verb stays up.
const VERB_SECS: u64 = 3;
/// Loader verbs per phase: before output and while reasoning, while a tool
/// runs, while answer text streams.
pub(super) const THINKING_VERBS: &[&str] = &[
    "Thinking",
    "Formulating",
    "Pondering",
    "Reasoning",
    "Considering",
    "Mulling it over",
    "Connecting dots",
];
pub(super) const WORKING_VERBS: &[&str] = &[
    "Working",
    "Investigating",
    "Digging in",
    "Exploring",
    "Inspecting",
    "Running checks",
    "Tinkering",
];
pub(super) fn dm_find_clearance() -> gpui::Pixels {
    // The bar sits below the 54px contact header and can include a one-line
    // match snippet. Keep a found row cleanly below both without per-frame layout.
    zpx(82.)
}

/// A room-local transition. Its amount may retarget mid-flight and never
/// retains an outgoing gallery or its controls.
pub(super) struct DmSharedMotion {
    owner: String,
    open: bool,
    amount: f32,
    flight: Option<(std::time::Instant, f32, std::time::Duration)>,
}

impl DmSharedMotion {
    fn settled(owner: String, open: bool) -> Self {
        Self {
            owner,
            open,
            amount: f32::from(u8::from(open)),
            flight: None,
        }
    }

    fn advance(&mut self, now: std::time::Instant) {
        let Some((at, from, duration)) = self.flight else {
            return;
        };
        let target = f32::from(u8::from(self.open));
        let elapsed = now.saturating_duration_since(at);
        if elapsed >= duration {
            self.amount = target;
            self.flight = None;
            return;
        }
        let eased = crate::motion::drawer_curve(elapsed.as_secs_f32() / duration.as_secs_f32());
        self.amount = from + (target - from) * eased;
    }

    fn retarget(&mut self, open: bool, now: std::time::Instant, instant: bool) {
        if instant {
            self.open = open;
            self.amount = f32::from(u8::from(open));
            self.flight = None;
            return;
        }
        self.advance(now);
        if self.open == open {
            return;
        }
        self.open = open;
        let full_duration = if open {
            crate::motion::SHEET_OPEN
        } else {
            crate::motion::SHEET_CLOSE
        };
        let delta = (f32::from(u8::from(open)) - self.amount).abs();
        self.flight = (delta > f32::EPSILON)
            .then(|| (now, self.amount, full_duration.mul_f32(delta.max(0.35))));
    }
}

/// Work in the actual center pane: a large window with a wide roster can
/// still require the same single-pane navigation as a small window.
fn dm_shared_drawer_width(pane: f32, zoom: f32) -> Option<f32> {
    let min_gallery = 300. * zoom;
    let min_chat = 440. * zoom;
    (pane >= min_gallery + min_chat)
        .then(|| (pane * 0.32).clamp(min_gallery, 376. * zoom).min(pane - min_chat).floor())
}

/// Loader verbs while a tool runs: its kind, never its target (the tool row
/// already names the file or command).
pub(super) fn tool_verbs(name: &str, kind: &str) -> &'static [&'static str] {
    use crate::trace::StepKind::*;
    match crate::trace::step_kind(name, kind) {
        Read => &["Reading files"],
        Edit => &["Editing code"],
        Delete => &["Deleting files"],
        Move => &["Moving files"],
        Search => &["Searching"],
        Execute => &["Running a command"],
        Fetch => &["Fetching from the web"],
        Browser => &["Using the browser"],
        Subagent => &["Waiting on a subagent"],
        Plan => &["Planning"],
        Think => THINKING_VERBS,
        Memory => {
            if crate::trace::memory_writes(name) {
                &["Writing memory"]
            } else {
                &["Reading memory"]
            }
        }
        SwitchMode | Sources | Other => WORKING_VERBS,
    }
}
pub(super) const WRITING_VERBS: &[&str] = &[
    "Writing",
    "Composing",
    "Drafting",
    "Putting it together",
    "Phrasing",
];

impl KeelWindow {
    /// A chat with nothing in it yet, or no chat at all (first run too): the
    /// composer sits mid-window over the landscape.
    pub(super) fn hero_visible(&self) -> bool {
        match &self.current_chat {
            // A never-used chat needs no history load, so it skips the skeleton.
            // Once a first prompt is queued, in flight, or running, never bounce
            // back to the hero while waiting for the first row echo.
            Some(id) => {
                self.transcript.items.is_empty()
                    && self.queued_sends.count == 0
                    && self.submitted_sends.is_empty()
                    && self
                        .pending_first_message
                        .as_ref()
                        .is_none_or(|(chat, ..)| chat != id)
                    && !self.awaiting_first_output
                    && self.active_status() != Some(ChatStatus::Running)
                    && (self.chat_stream.is_some()
                        || self
                            .state
                            .chats
                            .get(id)
                            .is_some_and(|chat| chat.last_message_at == 0))
            }
            None => !self.creating_chat,
        }
    }

    /// When the native viewer takes over a compact window it owns the Back
    /// action. Leave the user's stored sidebar preference alone.
    fn compact_artifact_split(&self, window: &Window) -> bool {
        (self.right_panel_open() || self.right_panel_toggling())
            && self.teammate_panel_compact(f32::from(window.viewport_size().width))
    }

    fn center_pane_width(&self, window: &Window) -> f32 {
        let viewport = f32::from(window.viewport_size().width);
        let sidebar = if self.compact_artifact_split(window) {
            0.
        } else {
            self.state.sidebar_width() * self.sidebar_open_now()
        };
        let viewer = if self.right_panel_surface_allowed() {
            self.right_panel_width(window) * self.right_panel_open_now()
        } else {
            0.
        };
        (viewport - sidebar - viewer).max(1.)
    }

    /// Only the native workbench covers conversation controls. Shared uses
    /// its own layout and must leave this toolbar available.
    pub(super) fn teammate_workbench_covers_titlebar(&self) -> bool {
        self.teammate_artifact_owner().is_some()
            && (self.right_panel_open() || self.right_panel_toggling())
    }

    fn dm_history_visible(&self) -> bool {
        self.current_dm_header_bot().is_some()
            && !self.right_panel_open()
            && !self.right_panel_toggling()
    }

    fn sync_dm_shared_motion(&mut self, window: &mut Window) {
        let owner = self
            .current_dm_header_bot()
            .and_then(|bot| bot.chat_id.as_ref())
            .filter(|_| self.dm_history_visible());
        // Opening a native viewer parks Shared; changing rooms ends the old
        // motion immediately. Never show a leaving drawer from another room.
        let Some(owner) = owner.cloned() else {
            self.dm_shared_motion = None;
            return;
        };
        let open = self.dm_shared_open();
        let instant = self.reduced() || window.last_input_was_keyboard();
        let now = self.frame_now.get().unwrap_or_else(std::time::Instant::now);
        let motion = self
            .dm_shared_motion
            .get_or_insert_with(|| DmSharedMotion::settled(owner.clone(), open));
        if motion.owner != owner {
            *motion = DmSharedMotion::settled(owner, open);
        }
        motion.retarget(open, now, instant);
        if motion.flight.is_some() {
            window.request_animation_frame();
        }
    }

    fn dm_shared_amount(&self) -> f32 {
        self.dm_shared_motion.as_ref().map_or(0., |motion| motion.amount)
    }

    /// Reading width, not the outer workspace width: the dock, transcript
    /// and on-screen hit regions move with the same visible divider.
    pub(super) fn pane_width(&self, window: &Window) -> Option<f32> {
        let pane = self.center_pane_width(window);
        let visible_gallery = dm_shared_drawer_width(pane, crate::style::zoom())
            .map_or(0., |width| crate::motion::panel_slide_geometry(width, self.dm_shared_amount()).0);
        Some((pane - visible_gallery).max(1.))
    }

    pub(super) fn render_dm_session(
        &mut self,
        bot: keel_proto::bots::Bot,
        question_dock: super::question::DockFrame,
        t: Tokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // Focus may outlive a native surface. Don't mount offscreen chat
        // inputs while the compact viewer occupies the entire window.
        if self.compact_artifact_split(window) && self.right_panel_open() && !self.right_panel_toggling() {
            return div().flex_1().min_w_0().into_any_element();
        }
        let is_bound = self.current_dm_header_bot().is_some_and(|owner| owner.id == bot.id)
            && self.dm_history_visible();
        let now = self.frame_now.get().unwrap_or_else(std::time::Instant::now);
        let shared = is_bound && self.dm_shared_open();
        let finding = is_bound && self.dm_find_mounted(now);
        let amount = if is_bound { self.dm_shared_amount() } else { 0. };
        let drawer_width = dm_shared_drawer_width(self.center_pane_width(window), crate::style::zoom());
        let compact_shared = drawer_width.is_none();
        let shared_panel_w = drawer_width.unwrap_or_else(|| self.center_pane_width(window));
        // In compact mode, show the conversation + Find overlay while keeping Contact info
        // parked open so closing Find restores Contact info right where the user left it.
        let show_shared_surface = shared && (!compact_shared || !finding);
        let find_surface = finding
            .then(|| self.render_dm_find(&bot, t, window, cx))
            .flatten();
        let surface = show_shared_surface
            .then(|| self.render_dm_history(&bot, compact_shared, shared_panel_w, t, window, cx))
            .flatten();

        let mut frame = div()
            .id("dm-session-frame")
            .relative()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_row()
            .overflow_hidden();
        // Compact Shared replaces the conversation visually, not its
        // entities. Back does not rebind the chat or touch its reader position.
        if !show_shared_surface || drawer_width.is_some() || surface.is_none() {
            frame = frame.child(
                div()
                    .id("dm-conversation-column")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child(self.render_teammate_chat(bot, question_dock, t, window, cx))
                    .when_some(find_surface, |d, bar| {
                        d.child(
                            div()
                                .absolute()
                                .top(super::bots::dm_header_height() + zpx(8.))
                                .right(zpx(12.))
                                .left(zpx(12.))
                                .flex()
                                .justify_center()
                                .child(bar),
                        )
                    }),
            );
        }
        if (show_shared_surface && surface.is_some()) || (amount > 0. && (!compact_shared || !finding)) {
            let live = show_shared_surface && surface.is_some();
            let gallery_visible = live && drawer_width.is_none_or(|width| {
                crate::motion::panel_slide_geometry(width, amount).0 >= 8.
            });
            let shell = div()
                .id("dm-shared-pane")
                .h_full()
                .min_h_0()
                .min_w_0()
                .flex()
                .flex_col()
                .bg(c(t.window))
                .when(drawer_width.is_some(), |d| {
                    d.border_l_1().border_color(c(t.border).opacity(0.65))
                })
                // On exit, controls and media unmount immediately. Only a
                // neutral pane backing completes the spatial transition.
                .children(surface.filter(|_| gallery_visible))
                .when(!gallery_visible, |d| {
                    d.child(div().w_full().flex_none().h(HEADER_HEIGHT).bg(c(t.window)))
                });
            frame = match drawer_width {
                Some(width) => {
                    let (visible, offset) = crate::motion::panel_slide_geometry(width, amount);
                    frame.child(
                        div()
                            .relative()
                            .h_full()
                            .flex_none()
                            .w(px(visible))
                            .overflow_hidden()
                            .child(shell.absolute().top_0().right(px(offset)).w(px(width))),
                    )
                }
                None => frame.child(
                    shell
                        .absolute()
                        .top_0()
                        .right(-zpx(12. * (1. - amount)))
                        .w_full()
                        // The outgoing chat is already unmounted. Paint the
                        // incoming gallery immediately, even on the first frame.
                        .opacity(if live { 1. } else { amount * 0.55 }),
                ),
            };
        }
        frame.into_any_element()
    }

    pub(super) fn teammate_message_rail(
        &self,
        window: &Window,
        floating_canvas: bool,
    ) -> Option<TeammateMessageRail> {
        self.current_dm_header_bot()?;

        let pane = if floating_canvas {
            f32::from(window.viewport_size().width)
        } else {
            self.pane_width(window)?
        };
        Some(teammate_message_rail_for(
            pane,
            f32::from(self.column_max()),
            crate::style::zoom(),
        ))
    }

    fn render_sidebar_animated(
        &mut self,
        t: Tokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let collapsed = self.state.ui_settings.sidebar_collapsed;
        if collapsed && !self.sidebar_toggling() {
            return None;
        }
        let (hash, animating) = self.sidebar_sync_key(cx);
        if animating {
            window.request_animation_frame();
        }
        let key = (t, hash);
        let unlatch = self.sidebar_latched.replace(false);
        if unlatch || animating || self.sidebar_sync_key != Some(key) {
            self.sidebar_sync_key = (!animating).then_some(key);
            let element = self.render_sidebar(t, cx).into_any_element();
            // Do not call `cx.notify()` here: during `KeelWindow::render`,
            // `invalidate_view` queues `sidebar_view` into `dirty_views` for
            // the *next* frame, after `pending` is already consumed, causing
            // a perpetual fallback ping-pong. Updating inside render already
            // records a foreign write that rebuilds `SidebarView` this frame.
            self.sidebar_view.update(cx, |view, _cx| {
                view.set_rendered(t, element);
            });
        }
        if !self.sidebar_toggling() {
            return Some(self.sidebar_view.clone().into_any_element());
        }
        // The sidebar pushes the pane: its in-flow width follows the same
        // clock as the reading column (`sidebar_open_now`), so the chat moves
        // 1:1 with its edge. Clip a stationary list in both directions.
        let width = self.state.sidebar_width();
        let open = crate::motion::unit(self.sidebar_open_now());
        Some(
            div()
                .relative()
                .h_full()
                .flex_none()
                .overflow_hidden()
                .w(px(width * open))
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .w(px(width))
                        .h_full()
                        .child(self.sidebar_view.clone()),
                )
                .into_any_element(),
        )
    }

    /// Fixed top-left toggle matching the right-panel trigger, anchored right
    /// after the window traffic lights so it never shifts across sidebar
    /// toggles or new-session navigation.
    pub(super) fn render_sidebar_trigger(
        &mut self,
        t: Tokens,
        _window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        if self.right_panel_expanded() && self.right_panel_open() {
            return None;
        }
        let open = if self.sidebar_toggling() {
            self.sidebar_open_now()
        } else if self.state.ui_settings.sidebar_collapsed {
            0.0
        } else {
            1.0
        };
        let shortcut = crate::keys::display_for_id(
            &self.state.ui_settings.shortcuts,
            "toggle_sidebar",
            crate::keys::current_os(),
        );
        let tip_text = match (open > 0.5, shortcut) {
            (true, Some(k)) => format!("Collapse sidebar ({k})"),
            (true, None) => "Collapse sidebar".to_string(),
            (false, Some(k)) => format!("Expand sidebar ({k})"),
            (false, None) => "Expand sidebar".to_string(),
        };
        let btn = super::controls::toggle_icon_button(
            "sidebar-toggle-btn",
            Icon::PanelLeft,
            !self.state.ui_settings.sidebar_collapsed,
            t,
        )
            .aria_label(tip_text.clone())
            .keel_tooltip(move |_, cx| {
                cx.new(|_| super::tooltip::Tip::new(tip_text.clone(), t))
                    .into()
            })
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                this.peek_hover(*hovered, cx);
            }))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_sidebar(cx)));

        Some(
            div()
                .absolute()
                .top((HEADER_HEIGHT - zpx(26.)) * 0.5)
                .left(self.traffic_lights_inset() + zpx(6.))
                .child(btn)
                .into_any_element(),
        )
    }

    /// Fixed top-right toggle matching `render_sidebar_trigger`, anchored at
    /// the window's top-right corner so opening or closing the right panel
    /// glides underneath one persistent button instead of swapping triggers.
    pub(super) fn render_right_panel_trigger(
        &mut self,
        t: Tokens,
        hide_on_page: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let dm_contact = self.current_dm_header_bot().cloned();
        let cover_chat_actions = self.teammate_workbench_covers_titlebar();
        if cover_chat_actions {
            // A deferred overflow menu can paint above the panel, so leave
            // neither live state nor an exit tail when the panel takes over.
            self.bots.show_header_menu = false;
            self.menus_open.remove("bot-header-menu");
            self.menus_leaving.remove("bot-header-menu");
        }
        // Keep teammate header actions glued to the conversation pane when
        // Shared slides in beside it, and hide them under compact Shared takeover.
        let shared_amount = if dm_contact.is_some() && self.dm_history_visible() {
            self.dm_shared_amount()
        } else {
            0.
        };
        let shared_drawer_w = dm_shared_drawer_width(self.center_pane_width(window), crate::style::zoom());
        if dm_contact.is_some()
            && self.dm_history_visible()
            && self.dm_shared_open()
            && shared_drawer_w.is_none()
        {
            self.bots.show_header_menu = false;
            self.menus_open.remove("bot-header-menu");
            self.menus_leaving.remove("bot-header-menu");
            return None;
        }
        let shared_shift = shared_drawer_w
            .map_or(0., |w| crate::motion::panel_slide_geometry(w, shared_amount).0);
        let open_now = self.right_panel_open_now();
        let vis = if hide_on_page && dm_contact.is_none() { open_now } else { 1.0 };
        if vis <= 0.001 {
            return None;
        }
        let open = if self.right_panel_toggling() {
            open_now > 0.5
        } else {
            self.right_panel_open()
        };
        let teammate = self.teammate_artifact_owner().is_some();
        let activity = (!teammate).then(|| self.right_panel_activity(t)).flatten();
        let dot_vis = crate::motion::right_panel_trigger_vis(open_now);
        let panel_key = crate::keys::display_for_id(
            &self.state.ui_settings.shortcuts,
            "toggle_right_panel",
            crate::keys::current_os(),
        );
        let suffix = panel_key.map(|k| format!(" ({k})")).unwrap_or_default();
        let tip_text = if open {
            format!("Hide panel{suffix}")
        } else {
            activity
                .as_ref()
                .map(|(_, _, hint)| format!("Open side panel — {hint}{suffix}"))
                .unwrap_or_else(|| format!("Open side panel{suffix}"))
        };
        let btn = super::controls::toggle_icon_button(
            "toggle-right-panel-btn",
            Icon::PanelRight,
            self.right_panel_open(),
            t,
        )
            .aria_label(tip_text.clone())
            .relative()
            .when(teammate, |b| {
                b.focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.shadow(super::controls::settings_focus_outline(t)))
            })
            .when(vis > 0.25, |b| {
                b.keel_tooltip(move |_, cx| {
                    cx.new(|_| super::tooltip::Tip::new(tip_text.clone(), t))
                        .into()
                })
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.toggle_right_panel(window, cx)
                }))
            })
            .when(dot_vis > 0.001, |b| {
                b.when_some(activity, |b, (col, bright, _)| {
                    b.child(
                        div()
                            .absolute()
                            .top(zpx(5.))
                            .right(zpx(5.))
                            .size(zpx(6.))
                            .rounded_full()
                            .bg(c(col))
                            .opacity(dot_vis * if bright { 1. } else { 0.7 }),
                    )
                })
            });

        let trigger = div()
            .absolute()
            .top((HEADER_HEIGHT - zpx(26.)) * 0.5)
            .right(zpx(8.) + px(shared_shift))
            .opacity(vis);
        Some(
            if let Some(bot) = dm_contact {
                // The panel toggle keeps its right-edge slot and focus id.
                // Do not mount the chat controls while the panel covers them:
                // opacity alone would leave their click and Tab targets live.
                trigger
                    .id("dm-titlebar-controls")
                    .flex()
                    .items_center()
                    .gap(zpx(4.))
                    .when(!cover_chat_actions, |d| {
                        d.child(self.render_dm_header_actions(&bot, true, t, cx))
                    })
                    .children((!hide_on_page).then_some(btn))
                    .into_any_element()
            } else {
                trigger.child(btn).into_any_element()
            },
        )
    }

    /// Fade the new-chat picture fully into the theme window color on exit.
    /// The picture is laid out window-wide and pinned to the pane's right
    /// edge, so a sidebar toggle only uncovers or covers its left part.
    fn render_hero_backdrop(&self, t: Tokens, u: f32, window: &Window) -> gpui::AnyElement {
        let window_color = c(t.window);
        let frame_w = f32::from(window.viewport_size().width);
        let dim = self
            .state
            .ui_settings
            .background_dim
            .unwrap_or(0.)
            .clamp(0., keel_proto::MAX_BACKGROUND_DIM);
        let built_in = crate::background::chat_asset(t, self.state.ui_settings.background.as_deref());
        div()
            .absolute()
            .inset_0()
            .overflow_hidden()
            .child({
                let image = gpui::img(built_in)
                    .size_full()
                    .object_fit(gpui::ObjectFit::Cover);
                // Static: no drift, so nothing redraws while the pane sits idle.
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right_0()
                    .w(px(frame_w))
                    .child(image)
                    .when(dim > 0., |d| {
                        d.child(div().absolute().inset_0().bg(gpui::hsla(0., 0., 0., dim)))
                    })
            })
            .when(u > 0., |d| {
                let wash = window_color.opacity(crate::motion::glide_curve(u));
                d.child(div().absolute().inset_0().bg(wash))
            })
            .into_any_element()
    }

    /// Advance the hero → chat exit by at most one 60 Hz frame and return
    /// its 0..1 progress. Cleared when finished.
    pub(super) fn hero_exit_progress(&mut self) -> f32 {
        let Some((t, last)) = self.hero_exit else {
            return 1.;
        };
        let t = (t + last.elapsed().as_secs_f32().min(1. / 60.)
            / crate::motion::SPATIAL.as_secs_f32())
        .min(1.);
        self.hero_exit = (t < 1.).then_some((t, std::time::Instant::now()));
        t
    }

    /// Current hero → chat exit progress without advancing (1 when idle).
    pub(super) fn hero_exit_t(&self) -> f32 {
        self.hero_exit.map_or(1., |(t, _)| t)
    }

    /// Whether the hero → chat exit is still gliding.
    pub(super) fn hero_exiting(&self) -> bool {
        self.hero_exit.is_some()
    }

    /// The composer leaving the hero: it glides from the exact spot the hero
    /// panel was painted to its dock, widening from the hero width to the
    /// transcript width on the way and interpolating both X and Y coordinates
    /// so the shift to the reading column (left of the session card) is seamless.
    fn render_composer_drop(
        &self,
        composer: gpui::AnyElement,
        window: &Window,
        _n: u64,
        reduced: bool,
    ) -> gpui::AnyElement {
        let (from, slot) = (self.hero_from, self.dock_slot.clone());
        let record = self.dock_slot.clone();
        let composer_slot = self.composer_slot.clone();
        let viewport_h = f32::from(window.viewport_size().height);
        // Timestamp-driven, styled on a plain div: an animation wrapper would
        // put its id into the composer's identity, and dropping it at the end
        // re-keyed every chip in the panel (their state reset: the flicker).
        let delta = if reduced {
            1.
        } else {
            let t = self.hero_exit_t();
            if t >= 1. {
                1.
            } else {
                crate::motion::glide_curve(t)
            }
        };
        let moved = from.map(|from| {
            let rest = slot.get();
            // Bottom edges: the panel shrinks into place from its top
            // (see render_composer), so its bottom is what travels.
            let rest_bottom =
                rest.map_or(viewport_h, |r| f32::from(r.bottom())) - f32::from(zpx(16.));
            let dy = f32::from(from.bottom()) - rest_bottom;

            // Horizontal transition: the hero composer was centered in the full pane,
            // while the docked composer is centered in the reading column. We track
            // both centers so the 2D path glides continuously with zero horizontal snap.
            let sidebar_w = self.state.sidebar_width() * self.sidebar_open_now();
            let viewport_w = f32::from(window.viewport_size().width);
            let browser_w = if self.right_panel_allowed() {
                self.right_panel_width(window) * self.right_panel_open_now()
            } else {
                0.
            };
            let col_left = sidebar_w;
            let col_w = (viewport_w - sidebar_w - browser_w).max(0.);
            let fallback_center_x = col_left + col_w / 2.;
            let rest_center_x = rest.map_or(fallback_center_x, |r| {
                f32::from(r.origin.x) + f32::from(r.size.width) / 2.
            });
            let from_center_x = f32::from(from.origin.x) + f32::from(from.size.width) / 2.;
            let dx = from_center_x - rest_center_x;

            // + the px_4 gutters on both sides.
            let gutters = 2. * f32::from(gpui::rems(1.).to_pixels(window.rem_size()));
            let from_w = f32::from(from.size.width) + gutters;
            // Aim at the docked panel's own cap (the transcript width, less
            // the usage meter's room): past it the widening would finish
            // early and stall, short of it the panel would jump at the end.
            let dock_w = self.composer_max.get() + gutters;
            let rest_w = rest.map_or(dock_w, |r| f32::from(r.size.width).min(dock_w));
            (
                dy * (1. - delta),
                dx * (1. - delta),
                from_w + (rest_w - from_w) * delta,
            )
        });
        div()
            .relative()
            .w_full()
            .flex_none()
            .flex()
            .justify_center()
            .child(
                gpui::canvas(
                    move |bounds, window, _| {
                        record.set(Some(bounds));
                        // The composer can't measure its slot while squeezed; this is it.
                        super::composer_view::record_slot(&composer_slot, bounds, window);
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .child(
                div()
                    .w_full()
                    .child(composer)
                    .children(super::dev::GeoTrace::probe(&self.geo_trace, |g| &g.dock))
                    .when_some(moved, |el, (top, left, max_w)| {
                        el.relative().top(px(top)).left(px(left)).max_w(px(max_w))
                    }),
            )
            .into_any_element()
    }

    /// "110%", top center. Repeated zoom changes renew the reading hold.
    fn render_zoom_toast(&self, t: Tokens) -> Option<gpui::AnyElement> {
        use gpui::AnimationExt as _;
        let (generation, continuing) = self.zoom_toast?;
        let percent = (crate::style::zoom() * 100.).round() as u32;
        let pill = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_3()
            .py_1p5()
            .floating_surface(t)
            .rounded_full()
            .child(
                div()
                    .t_body()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .tabular_figures()
                    .child(format!("{percent}%")),
            )
            .when_some(
                (percent != 100)
                    .then(|| {
                        crate::keys::display_for_id(
                            &self.state.ui_settings.shortcuts,
                            "zoom_reset",
                            crate::keys::current_os(),
                        )
                    })
                    .flatten(),
                |d, key| {
                    d.child(
                        div()
                            .t_caption()
                            .text_color(c(t.text_faint))
                            .child(format!("{key} resets")),
                    )
                },
            );
        let pill: gpui::AnyElement = if self.reduced() {
            pill.into_any_element()
        } else {
            pill.with_animation(
                ("zoom-toast", generation as usize),
                gpui::Animation::new(super::ZOOM_TOAST),
                move |el, p| {
                    let (opacity, dy) = crate::motion::notice_at(super::ZOOM_TOAST, p, continuing);
                    el.opacity(opacity).relative().top(zpx(dy))
                },
            )
            .into_any_element()
        };
        Some(
            div()
                .absolute()
                .top(HEADER_HEIGHT + px(8.))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(pill)
                .into_any_element(),
        )
    }

    /// The top bar, no tabs: a floating pill with the sidebar toggle; in a
    /// chat, its merge request and the pane toggles. Everything else drags
    /// the window. `bare` is the Settings header: no
    /// clock in / clock out. That stays off through the exit, when
    /// Settings is already closed for input.
    fn render_header(
        &mut self,
        t: Tokens,
        window: &Window,
        hero: bool,
        _entering: bool,
        bare: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        // The timer rides beside the sidebar toggle.
        let timer = (!bare).then(|| self.render_timer_header(t, cx)).flatten();
        let left_pad = self.workspace_titlebar_left(10.);
        let right_spacer_w = if hero {
            0.
        } else {
            let full = self.right_panel_width(window);
            crate::motion::panel_slide_geometry(full, self.right_panel_open_now()).0
        };
        let right_pad = if hero {
            f32::from(zpx(8.))
        } else {
            f32::from(zpx(8.)) + (f32::from(zpx(30.)) - right_spacer_w).max(0.)
        };
        let chat_title = (!bare && !hero)
            .then(|| self.render_chat_title(t, cx))
            .flatten();
        let header_context = (!bare && !hero && chat_title.is_some())
            .then(|| self.render_header_context(t))
            .flatten();
        if bare || hero {
            return div()
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .h(HEADER_HEIGHT)
                .flex()
                .flex_row()
                .items_center()
                .pr(px(right_pad))
                .gap_1()
                .pl(px(left_pad))
                .children(timer)
                .child(drag_region("header-drag"))
                .into_any_element();
        }
        // Align the breadcrumb's left edge flush with the centered chat column
        // (matching the diagram card, prose, and composer rail), keeping the
        // opaque minimal header and soft scroll fade below.
        let pane_w = self.pane_width(window).unwrap_or(1100.);
        let col_w = f32::from(self.column_max()).min(pane_w);
        let col_left = (pane_w - col_w) * 0.5 + f32::from(zpx(crate::style::COLUMN_PAD));
        let gap = f32::from(zpx(4.));
        let timer_reserve = if timer.is_some() {
            f32::from(zpx(116.)) + gap
        } else {
            0.
        };
        let bar_spacer = (col_left - (left_pad + timer_reserve + gap)).max(0.);
        div()
            .id("header-top-bar")
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .h(HEADER_HEIGHT)
            .occlude()
            .flex()
            .flex_row()
            .items_center()
            .pr(px(right_pad))
            .gap_1()
            .pl(px(left_pad))
            .bg(c(t.window))
            .border_b_1()
            .border_color(c(t.border).opacity(0.55))
            .children(timer)
            .when(chat_title.is_some() && bar_spacer > 1., |d| {
                d.child(
                    drag_region("header-drag-left")
                        .flex_none()
                        .w(px(bar_spacer)),
                )
            })
            .child(
                div()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .children(header_context.map(|ctx| {
                        div()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .child(ctx)
                            .child(render_breadcrumb_chevron(t))
                    }))
                    .children(chat_title),
            )
            .child(drag_region("header-drag-right"))
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(HEADER_HEIGHT)
                    .h(zpx(18.))
                    .bg(gpui::linear_gradient(
                        180.,
                        gpui::linear_color_stop(c(t.window), 0.),
                        gpui::linear_color_stop(c(t.window).opacity(0.), 1.),
                    )),
            )
            .into_any_element()
    }

    fn render_chat_title(&mut self, t: Tokens, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let (chat_id, display_title, is_placeholder) = self.active_chat_title()?;
        if self.renaming_chat.as_deref() == Some(chat_id.as_str()) {
            return Some(
                div()
                    .id("header-chat-title-edit")
                    .flex_none()
                    .w(zpx(280.))
                    .h(zpx(26.))
                    .px_2()
                    .flex()
                    .items_center()
                    .rounded(crate::style::r_md())
                    .bg(c(t.surface))
                    .border_1()
                    .border_color(c(t.focus))
                    .text_size(zpx(13.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(self.chat_title_input.clone())
                    .into_any_element(),
            );
        }
        let anim_rev = match &mut self.chat_title_anim {
            Some((prev_chat, prev_title, rev)) if *prev_chat == chat_id => {
                if *prev_title != display_title {
                    *prev_title = display_title.clone();
                    *rev += 1;
                }
                Some(*rev).filter(|r| *r > 0)
            }
            slot => {
                *slot = Some((chat_id.clone(), display_title.clone(), 0));
                None
            }
        };
        let tip = display_title.clone();
        let group = "header-chat-title-hover";
        let menu_open = self.show_chat_menu;
        let anchor_cell = self.chat_menu_anchor.clone();
        let more_btn = div()
            .id("header-chat-title-more-btn")
            .relative()
            .flex_none()
            .size(zpx(22.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(crate::style::r_md())
            .text_color(c(if menu_open { t.text } else { t.text_muted }))
            .when(menu_open, |b| b.bg(c(t.selected)))
            .cursor_pointer()
            .hover(|s| s.text_color(c(t.text)))
            .hover_fade(c(t.hover), Some(c(t.selected)))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                cx.stop_propagation();
                if !this.menu_just_dismissed("chat-title-menu") {
                    this.show_chat_menu = !this.show_chat_menu;
                    cx.notify();
                }
            }))
            .child(Icon::Ellipsis.el(zpx(13.)))
            .child(
                gpui::canvas(
                    move |bounds, _, _| anchor_cell.set(Some(bounds)),
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            );
        let more_trigger = crate::motion::reveal_on_hover(
            "header-chat-title-more",
            group,
            if menu_open { 1. } else { 0.36 },
            1.,
            more_btn,
        );
        let label = div()
            .id("header-chat-title-label")
            .min_w_0()
            .truncate()
            .text_size(zpx(13.))
            .font_weight(if is_placeholder {
                gpui::FontWeight::MEDIUM
            } else {
                gpui::FontWeight::SEMIBOLD
            })
            .text_color(c(if is_placeholder { t.text_muted } else { t.text }))
            .keel_tooltip(move |_, cx| cx.new(|_| super::tooltip::Tip::new(tip.clone(), t)).into())
            .child(display_title);
        let label_el = match anim_rev {
            Some(rev) => {
                crate::motion::fade_in(label, ("header-chat-title-fade", rev), self.reduced())
            }
            None => label.into_any_element(),
        };
        Some(
            div()
                .id("header-chat-title")
                .hover_probe(group)
                .min_w_0()
                .max_w(zpx(340.))
                .h(zpx(26.))
                .pr_1()
                .flex()
                .items_center()
                .gap_1p5()
                .rounded(crate::style::r_md())
                .child(label_el)
                .child(more_trigger)
                .into_any_element(),
        )
    }

    /// Secondary workspace context in the top bar formatted as a plain breadcrumb
    /// path (`folder / branch`) using the same font and size as the chat title.
    fn render_header_context(&self, t: Tokens) -> Option<gpui::AnyElement> {
        let id = self.current_chat.as_deref()?;
        let chat = self.state.chats.get(id)?;
        if self.state.is_scratch_chat(chat) {
            return None;
        }
        let project_name = self
            .projects
            .chat_project_id(id)
            .and_then(|pid| self.projects.store.project(&pid))
            .map(|p| p.name.clone())
            .filter(|n| !n.is_empty());
        let space_name = self
            .state
            .spaces
            .get(&chat.space_id)
            .map(|s| s.name.clone())
            .filter(|n| !n.is_empty());
        let project_label = self.projects.chat_project_label(id, &chat.cwd);
        let folder_display = match (project_name, project_label, space_name) {
            (Some(proj), Some(label), Some(space))
                if label == proj && !space.eq_ignore_ascii_case(&proj) =>
            {
                Some(format!("{proj} · {space}"))
            }
            (_, Some(label), _) => Some(label),
            (Some(proj), None, Some(space)) if !space.eq_ignore_ascii_case(&proj) => {
                Some(format!("{proj} · {space}"))
            }
            (Some(proj), None, _) => Some(proj),
            (None, None, Some(space)) => Some(space),
            (None, None, None) => None,
        };
        let branch = (!chat.branch.is_empty()).then(|| chat.branch.clone());
        let repo = self.issue_repo.as_ref().map(|(_, p)| p.name.clone());
        let folder_tip = if chat.cwd.is_empty() {
            folder_display.clone().unwrap_or_default()
        } else {
            chat.cwd.clone()
        };
        let mut items: Vec<(&'static str, String, String, f32)> = Vec::new();
        if let Some(label) = folder_display {
            items.push(("header-context-folder", label, folder_tip, 180.));
        }
        if let Some(br) = branch {
            let tip = br.clone();
            items.push(("header-context-branch", br, tip, 230.));
        }
        if let Some(name) = repo {
            let tip = name.clone();
            items.push(("header-context-repo", name, tip, 150.));
        }
        if items.is_empty() {
            return None;
        }
        let mut row = div().min_w_0().flex().items_center().overflow_hidden();
        for (ix, (seg_id, label, tip, max_w_px)) in items.into_iter().enumerate() {
            if ix > 0 {
                row = row.child(render_breadcrumb_chevron(t));
            }
            row = row.child(
                div()
                    .id(seg_id)
                    .min_w_0()
                    .max_w(zpx(max_w_px))
                    .h(zpx(26.))
                    .flex()
                    .items_center()
                    .text_size(zpx(12.))
                    .text_color(c(t.text_muted))
                    .keel_tooltip(move |_, cx| {
                        cx.new(|_| super::tooltip::Tip::new(tip.clone(), t)).into()
                    })
                    .child(div().min_w_0().truncate().child(label)),
            );
        }
        Some(row.into_any_element())
    }

    /// The composer dead center in the window, rising in as the screen opens.
    fn render_hero_center(
        &self,
        composer: gpui::AnyElement,
        n: u64,
        reduced: bool,
        ink: gpui::Hsla,
    ) -> impl IntoElement {
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .justify_center()
            .child(self.render_hero_title(n, reduced, ink))
            .child(crate::motion::travel(
                div().w_full().child(composer),
                ("hero-center-in", n),
                14.,
                reduced,
            ))
    }

    /// The hero's headline: slender Geist words glide smoothly into place.
    fn render_hero_title(&self, n: u64, reduced: bool, ink: gpui::Hsla) -> impl IntoElement {
        use gpui::AnimationExt as _;
        let bounds = self.hero_title.clone();
        let animate_part = move |el: gpui::Div, idx: usize, delay: f32, length: f32, travel: f32| {
            if reduced {
                return el.into_any_element();
            }
            let total = std::time::Duration::from_millis((delay + length) as u64);
            el.with_animation(
                ("hero-title-word", n * 16 + idx as u64),
                gpui::Animation::new(total).with_easing(move |t| {
                    crate::motion::ease_out_strong(
                        ((t * (delay + length) - delay) / length).clamp(0., 1.),
                    )
                }),
                move |el, d| el.opacity(d).top(zpx(travel * (1. - d))),
            )
            .into_any_element()
        };
        let lead = HERO_LEAD_WORDS.iter().enumerate().map(|(i, &word)| {
            animate_part(
                hero_title_word(word, HeroStyle::Lead, ink),
                i,
                i as f32 * 32.,
                480.,
                11.,
            )
        });
        let focal_words = HERO_FOCAL_WORDS
            .iter()
            .map(|&word| hero_title_word(word, HeroStyle::Focal, ink).into_any_element());
        let focal = animate_part(
            hero_focal_group(focal_words),
            HERO_LEAD_WORDS.len(),
            HERO_LEAD_WORDS.len() as f32 * 32.,
            520.,
            12.,
        );
        hero_title_row(lead, focal)
            .mb(zpx(26.))
            .child(
                gpui::canvas(move |b, _, _| bounds.set(Some(b)), |_, _, _, _| {})
                    .absolute()
                    .inset_0(),
            )
    }

    /// The headline leaving with the hero: fades and lifts away from the
    /// composer's drop, quicker than it came in.
    fn render_hero_title_exit(&self, n: u64, reduced: bool, ink: gpui::Hsla) -> Option<gpui::AnyElement> {
        use gpui::AnimationExt as _;
        if reduced {
            return None;
        }
        let at = self.hero_title.get()?;
        let lead = HERO_LEAD_WORDS
            .iter()
            .map(|&w| hero_title_word(w, HeroStyle::Lead, ink).into_any_element());
        let focal = hero_focal_group(
            HERO_FOCAL_WORDS
                .iter()
                .map(|&w| hero_title_word(w, HeroStyle::Focal, ink).into_any_element()),
        )
        .into_any_element();
        Some(
            div()
                .absolute()
                .left_0()
                .right_0()
                .top(at.top())
                .child(hero_title_row(lead, focal))
                .with_animation(
                    ("hero-title-out", n),
                    gpui::Animation::new(crate::motion::SLOW).with_easing(crate::motion::ease_out),
                    move |el, d| el.opacity(1. - d).mt(zpx(-8. * d)),
                )
                .into_any_element(),
        )
    }

    /// The live line's widths, once per wording: the swap glides between
    /// them. Shaped lines are cached by the text system.
    fn measure_step_line(&mut self, window: &mut Window) {
        let measure = |text: &str, weight: gpui::FontWeight, window: &mut Window| {
            let run = gpui::TextRun {
                len: text.len(),
                font: gpui::Font {
                    weight,
                    ..gpui::font(SANS)
                },
                color: gpui::black(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let size = crate::style::zpx(crate::trace_view::ACTIVITY_TITLE.size);
            f32::from(
                window
                    .text_system()
                    .shape_line(text.to_string().into(), size, &[run], None)
                    .width,
            )
            .ceil()
        };
        for (line, weight) in self
            .step_line
            .iter_mut()
            .map(|line| (line, gpui::FontWeight::NORMAL))
            .chain(
                self.tool_lines
                    .values_mut()
                    .map(|line| (line, gpui::FontWeight::MEDIUM)),
            )
        {
            let shown_w = *line
                .shown_w
                .get_or_insert_with(|| measure(&line.shown, weight, window));
            if let Some(swap) = line.from.as_mut() {
                if swap.from_w.is_none() {
                    swap.from_w = Some(measure(&swap.from, weight, window));
                }
                swap.to_w = Some(shown_w);
            }
        }
    }

    pub(super) fn render_transcript(
        &mut self,
        t: Tokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let syntax = resolve_syntax_theme(
            self.state.ui_settings.theme,
            matches!(
                window.appearance(),
                WindowAppearance::Dark | WindowAppearance::VibrantDark
            ),
        );
        let reduced = self.reduced();
        let running = self.active_status() == Some(ChatStatus::Running) || self.dev_live;
        // Restore a reader's row once, after hydration, before the normal tail reveal.
        if self.chat_reveal.is_some()
            && self.chat_stream.is_some()
            && !self.parse_in_flight
            && self.dirty.is_empty()
            && !self.transcript.items.is_empty()
            && let Some(id) = self.current_chat.as_deref()
            && self
                .sidebar_history
                .restore_position(id, &mut self.transcript)
        {
            self.chat_reveal = None;
        }
        // A switched-to chat stays hidden until its history is in and parsed
        // (or CHAT_REVEAL_WAIT passes, for a chat that is streaming), then
        // fades in already at the end. The first settled frame paints at 0,
        // which gives the list one layout pass to land on the end.
        let reveal_opacity = match self.chat_reveal {
            Some(None) => {
                let settled = self.chat_stream.is_some()
                    && !self.parse_in_flight
                    && self.dirty.is_empty()
                    && !self.transcript.items.is_empty();
                if settled || self.transcript.opened_at.elapsed() >= CHAT_REVEAL_WAIT {
                    // Land on the end before the fade: first measures leave
                    // Tail mid-list when rows grow from 0-height estimates.
                    self.transcript.on_own_send();
                    self.transcript.scroll_to_bottom();
                    self.chat_reveal = Some(Some(std::time::Instant::now()));
                } else if !self.transcript.items.is_empty() {
                    self.transcript.on_own_send();
                    self.transcript.scroll_to_bottom();
                }
                window.request_animation_frame();
                0.
            }
            Some(Some(at)) => {
                // Keep the end while rows remasure under the fade.
                self.transcript.on_own_send();
                self.transcript.scroll_to_bottom();
                let t = at.elapsed().as_secs_f32() / crate::motion::BASE.as_secs_f32();
                if reduced || t >= 1. {
                    self.chat_reveal = None;
                    1.
                } else {
                    window.request_animation_frame();
                    crate::motion::ease_out_strong(t)
                }
            }
            None => 1.,
        };
        let reveal_dy = if reduced {
            0.
        } else {
            5. * (1. - reveal_opacity)
        };
        // Inline loader: the last line of the active turn, under the newest row.
        // Bot trace rows are hidden. In a Bot DM, keep the loader through the
        // opening message and tool work, until a reply follows that work.
        let is_bot_dm = self.active_bot().is_some();
        let running_bot = running
            .then(|| self.active_run_bot().cloned())
            .flatten()
            .map(|bot| self.bot_chat_theme(&bot));
        let is_bot_turn = running_bot.is_some();
        let trace_status = !is_bot_dm && !is_bot_turn && self.transcript.has_live_turn_summary();
        let dm_activity = (is_bot_dm && running)
            .then(|| live_dm_activity(&self.transcript.items))
            .flatten();
        let dm_reply = (is_bot_dm && dm_activity.is_none())
            .then(|| first_bot_dm_reply_after_work(&self.transcript.items))
            .flatten();
        let bot_waiting_for_reply = if is_bot_dm {
            dm_reply.is_none()
        } else {
            running_bot.as_ref().is_some_and(|bot| {
                self.transcript.items.last().is_none_or(|last| {
                    if last.role == "user" {
                        return true;
                    }
                    let last_bot = self
                        .messages
                        .get(&last.message_id)
                        .and_then(|e| e.bot_id.as_deref());
                    if last_bot != Some(bot.id.as_str()) {
                        return true;
                    }
                    crate::transcript::is_bot_hidden_trace_block(&last.block)
                })
            })
        };
        let loader_row = (running
            && self.current_chat.is_some()
            && if is_bot_turn {
                bot_waiting_for_reply
            } else {
                !trace_status
            })
        .then(|| self.transcript.items.len().checked_sub(1))
        .flatten();
        // Keep the live indicator while prose streams. A live work summary
        // owns the status when present, so we never stack two indicators.
        let loader_now = std::time::Instant::now();
        let dm_only_loader = is_bot_dm && running && bot_waiting_for_reply;
        if dm_only_loader {
            self.bot_loader_reply = None;
        } else if !reduced
            && self.bot_loader_reply.is_none()
            && self.bot_loader_presence.mounted(loader_now)
        {
            self.bot_loader_reply =
                dm_reply.map(|ix| self.transcript.items[ix].row_id().to_string());
        }
        self.bot_loader_presence
            .set(dm_only_loader, loader_now, reduced);
        if self.bot_loader_presence.animating(loader_now)
            || (dm_only_loader && self.transcript.items.is_empty() && !reduced)
        {
            window.request_animation_frame();
        }
        if loader_row.is_some() && self.loader_row.is_none() {
            self.loader_at = Some(loader_now);
            self.loader_exit = None;
        }
        if trace_status {
            // The live header replaces the loader, not a second row entering
            // while the old status fades out below it.
            self.loader_exit = None;
        }
        if loader_row.is_none() && !trace_status && !reduced && self.loader_bot.is_some() {
            if let Some(ix) = self.loader_row {
                self.loader_exit = Some((ix, loader_now));
            }
        }
        if loader_row != self.loader_row {
            // Off-screen rows keep a cached height; refresh the rows the loader
            // left and joined (visible rows are measured every frame anyway).
            let len = self.transcript.items.len();
            for ix in [self.loader_row, loader_row]
                .into_iter()
                .flatten()
                .filter(|&ix| ix < len)
            {
                self.transcript.list_state.remeasure_items(ix..ix + 1);
            }
            self.loader_row = loader_row;
        }
        // The newest row carries the room under it; when rows come or go, the
        // row that had it (and the one that gets it) measure again.
        let len = self.transcript.items.len();
        if len != self.tail_len {
            for ix in [self.tail_len.checked_sub(1), len.checked_sub(1)]
                .into_iter()
                .flatten()
                .filter(|&ix| ix < len)
            {
                self.transcript.list_state.remeasure_items(ix..ix + 1);
            }
            self.tail_len = len;
        }
        // The floating composer's height is part of that room.
        let dock_h = self.dock_h.get();
        if dock_h != self.tail_dock_h {
            if let Some(last) = len.checked_sub(1) {
                self.transcript.list_state.remeasure_items(last..len);
            }
            self.tail_dock_h = dock_h;
        }
        let exit = self
            .loader_exit
            .filter(|(_, at)| loader_now.saturating_duration_since(*at) < crate::motion::ROW_EXIT)
            .filter(|_| loader_row.is_none());
        if exit.is_none() {
            self.loader_exit = None;
        }
        if loader_row.is_some() || dm_only_loader {
            self.loader_bot = running_bot.map(|bot| {
                if is_bot_dm {
                    BotLoader::Direct(bot.id)
                } else {
                    BotLoader::Shared(bot)
                }
            });
        } else if exit.is_none() && !self.bot_loader_presence.mounted(loader_now) {
            self.loader_bot = None;
        }
        let dm_look = matches!(self.loader_bot, Some(BotLoader::Direct(..)));
        let look = match (loader_row, exit) {
            _ if dm_look && self.bot_loader_presence.animating(loader_now) => Some(
                bot_loader_look(self.bot_loader_presence.look_at(loader_now).opacity),
            ),
            (None, Some(_)) if dm_look => Some(bot_loader_look(0.)),
            _ if dm_look => None,
            (Some(_), _) if self.loader_bot.is_none() => self.loader_at.and_then(|at| {
                inline_loader_enter_look(loader_now.saturating_duration_since(at), reduced)
            }),
            (Some(_), _) => self
                .loader_at
                .and_then(|at| crate::motion::row_enter(at, loader_now, reduced)),
            (None, Some((_, at))) => {
                crate::motion::row_exit(loader_now.saturating_duration_since(at), reduced)
            }
            _ => None,
        };
        if look.is_some() && !dm_look {
            window.request_animation_frame();
        }
        // For the handoff, the new reply owns the loader's slot. Never put
        // the fading loader below the reply as a second stacked row.
        let last = self.transcript.items.len().checked_sub(1);
        let handoff_row = dm_reply.filter(|&ix| {
            !reduced && self.bot_loader_reply.as_deref() == Some(self.transcript.items[ix].row_id())
        });
        let loader_row = loader_row.or_else(|| {
            if dm_look && self.bot_loader_presence.animating(loader_now) {
                handoff_row.or(last)
            } else {
                exit.filter(|_| !dm_look)
                    .and_then(|(ix, _)| last.map(|l| ix.min(l)))
            }
        });
        let waiting_bots: Vec<crate::transcript::BotChatTheme> = if !is_bot_dm && running {
            self.waiting_run_bots()
                .into_iter()
                .map(|bot| self.bot_chat_theme(&bot))
                .collect()
        } else {
            Vec::new()
        };
        let extra_loader_bots: Vec<crate::transcript::BotChatTheme> =
            waiting_bots.iter().skip(1).cloned().collect();
        let loader = loader_row.map(|_| {
            let (since, seed) = self.loader_seed;
            let verbs = self.model_retries.verbs(self.loader_verbs);
            InlineLoader {
                tokens: t,
                verbs,
                since,
                seed,
                reduced,
                look,
                bot: self.loader_bot.clone(),
                extra_bots: extra_loader_bots.clone(),
            }
        });
        let waiting_label = loader.as_ref().filter(|loader| loader.bot.is_none()).map(|loader| {
            loader.current_verb(None)
        });
        let activity_anchor = self.transcript.items.last().map(|item| item.row_id());
        if activity_anchor.is_some() {
            self.empty_activity_tail = Default::default();
        }
        let ordinary_exit = self.activity_tail.update(
            waiting_label, loader_now, reduced, trace_status, activity_anchor,
        );
        if ordinary_exit.is_some() {
            window.request_animation_frame();
        }
        let timer = self.render_timer_corners(t, HEADER_HEIGHT, cx);
        // The pill's glide to the end runs before layout. Frames are asked
        // for only while it is moving.
        let pill_now = std::time::Instant::now();
        if self.transcript.advance_glide(pill_now) {
            window.request_animation_frame();
        }
        // Rows entering or leaving live: reap once leaving rows expire (TranscriptListView
        // drives the VSync animation frames cleanly in isolation).
        let _transcript_moving = self.transcript.reap(pill_now);
        if self.geo_trace.on.get() {
            let top = self.transcript.list_state.logical_scroll_top();
            self.geo_trace.push(serde_json::json!({
                "pane_w": self.pane_width(window),
                "side": self.sidebar_open_now(),
                "right": self.right_panel_open_now(),
                "top": [top.item_ix, f32::from(top.offset_in_item)],
                "stacked": self.composer_fit.stacked,
                "fit_anim": self.composer_fit_at.is_some(),
                "panel_w": self.composer_panel_w.get(),
                "dock_cell_h": self.dock_h.get(),
            }));
        }
        div()
            .id("transcript-container")
            .relative()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .when(
                self.current_chat.is_some()
                    && !is_bot_dm
                    && self.transcript.items.is_empty()
                    && self.submitted_sends.is_empty()
                    && !self.awaiting_first_output
                    && self.active_status() != Some(ChatStatus::Running),
                |d| d.child(self.render_empty_chat(t)),
            )
            .when(self.current_chat.is_some(), |d| {
                // No scroll from render: the list's Tail follow mode keeps the
                // latest row in view during layout, only while following.
                let items = self.transcript.items.clone();
                let weak = cx.entity().downgrade();
                let handle = window.window_handle();
                // Wrap width for prose/bubbles: the reading column's actual width
                // (clamped to the current center pane width), so diagrams and
                // inline file chips stay within the visible column when side
                // panels narrow the chat pane.
                let dm_rail = self.teammate_message_rail(window, false);
                let dm_gutter = dm_rail.map(|rail| rail.gutter);
                let rem = f32::from(crate::style::column_gutter());
                let col_w = self
                    .pane_width(window)
                    .map_or(f32::from(self.column_max()), |w| {
                        w.min(f32::from(self.column_max()))
                    })
                    .round();
                let wrap_hold = Some(dm_rail.map_or((col_w - rem).max(120.), |rail| {
                    f32::from(rail.content_w)
                }));
                // Design pixels. Prose matches the docked composer; diagrams
                // keep this full content width.
                let content_w = wrap_hold
                    .map_or(f32::from(crate::style::TRANSCRIPT_MAX_WIDTH), |w| {
                        w / crate::style::zoom()
                    });
                self.mr_hydrate_cards(cx);
                let items_gen = self.transcript.items_gen();
                let diagram_menu = if self.lightbox.is_some() {
                    None
                } else {
                    self.diagram_menu.clone()
                };
                let diagram_menu_exit = if self.lightbox.is_some() || reduced {
                    None
                } else {
                    self.diagram_menu_exit.clone()
                };
                let choice_turn = self.choice_turn();
                let plan_running = self.active_status() == Some(ChatStatus::Running);
                let run_at = running.then_some(self.loader_seed.0);
                let viewport_h = f32::from(window.viewport_size().height);
                let prose_max_w = content_w.min(crate::transcript::prose_max_w());
                let column_w = content_w;
                let bubble_max_w = wrap_hold.map(|w| crate::transcript::BUBBLE_MAX_FRAC * w);
                let column = self.column_max();
                let open_lines = self.open_lines_rc();
                let bot_theme = self.active_bot().map(|bot| self.bot_chat_theme(bot));
                let dm_find_open = self.dm_history_visible() && self.dm_find_open();
                let dm_find_row = dm_find_open
                    .then(|| self.dm_find_selected_row().map(str::to_owned))
                    .flatten();
                let chat_model = self
                    .current_chat
                    .as_deref()
                    .and_then(|id| self.state.chats.get(id))
                    .map(|c| c.model.as_str())
                    .filter(|m| !m.is_empty())
                    .unwrap_or(self.selected_model.as_str());
                let plain_thinking = crate::trace_view::is_openai_6_model(chat_model);
                let mut sync_key = TranscriptSyncKey {
                    items_gen,
                    tokens: t,
                    syntax,
                    reduced,
                    diagram_menu: diagram_menu.clone(),
                    diagram_menu_exit: diagram_menu_exit.clone(),
                    diagram_menu_ix: self.diagram_menu_ix,
                    diagram_menu_keyboard: self.diagram_menu_keyboard,
                    fold_gen: self.fold_gen,
                    copied: self.copied.clone(),
                    choice_turn: choice_turn.clone(),
                    merges: self.mr_merges.clone(),
                    mr_fetches: self.mr_fetches.clone(),
                    armed_runs: self.armed_runs.clone(),
                    run_at,
                    step_shown: self.step_line.as_ref().map(|l| l.shown.clone()),
                    tool_lines_len: self.tool_lines.len(),
                    clock_epoch: self.clock_epoch,
                    viewport_h_bits: viewport_h.to_bits(),
                    column_bits: f32::from(column).to_bits(),
                    dock_h_bits: dock_h.to_bits(),
                    prose_max_w_bits: prose_max_w.to_bits(),
                    column_w_bits: column_w.to_bits(),
                    dm_gutter_bits: dm_gutter.map(|g| f32::from(g).to_bits()),
                    bubble_max_w_bits: bubble_max_w.map(f32::to_bits),
                    open_lines_ptr: std::rc::Rc::as_ptr(&open_lines) as usize,
                    plan_running,
                    plan_cards: self.plan_cards.clone(),
                    subagents_gen: self.subagents_gen,
                    geo_trace_on: self.geo_trace.on.get(),
                    loader_row,
                    handoff_row,
                    loader_seed: self.loader_seed,
                    loader_verbs_ptr: self.model_retries.verbs(self.loader_verbs).as_ptr() as usize,
                    loader_look: look,
                    dm_find_open,
                    dm_find_row: dm_find_row.clone(),
                    loader_bot_id: loader
                        .as_ref()
                        .and_then(|l| l.bot.as_ref().map(|bot| match bot {
                            BotLoader::Direct(id) => id.clone(),
                            BotLoader::Shared(theme) => theme.id.clone(),
                        })),
                    loader_extra_bot_ids: loader
                        .as_ref()
                        .map(|l| l.extra_bots.iter().map(|b| b.id.clone()).collect())
                        .unwrap_or_default(),
                    bot_theme: bot_theme.clone(),
                    bot_messages_gen: self.bot_messages_gen,
                    mention_bots: self.bots.store.bots.clone(),
                    plain_thinking,
                };
                let frame_now = std::time::Instant::now();
                // A settled loader draws from its clock. Its row, seed and
                // verbs are already in the key. A running turn alone must
                // not invalidate the whole list on every chrome update.
                let transcript_animating = look.is_some() || ordinary_exit.is_some();
                // Still publish fresh props for the next wheel event. When
                // only an already-unmeasured tail changed, keep the painted
                // history until the reader actually scrolls to it.
                let quiet_tail = if self.transcript.quiet_tail_delta && !transcript_animating {
                    sync_key.items_gen = items_gen.wrapping_sub(1);
                    let same = self.transcript_sync_key.as_ref() == Some(&sync_key);
                    sync_key.items_gen = items_gen;
                    same
                } else {
                    false
                };
                // The key starts empty and is set when we install props.
                // Reading the list entity here would subscribe the whole
                // pane (including both panels) to every wheel notification.
                let needs_sync = transcript_animating
                    || self.transcript_sync_key.as_ref() != Some(&sync_key);
                if needs_sync {
                    let mention_bots = self.bots.store.bots.clone();
                    let bot_avatars: std::rc::Rc<
                        std::collections::HashMap<String, std::path::PathBuf>,
                    > = std::rc::Rc::new(
                        mention_bots
                            .iter()
                            .filter_map(|bot| {
                                self.bot_avatar_path(bot).map(|path| (bot.id.clone(), path))
                            })
                            .collect(),
                    );
                    // A shared chat may hold replies from more than one bot.
                    let bot_messages: std::rc::Rc<
                        std::collections::HashMap<String, crate::transcript::BotChatTheme>,
                    > = std::rc::Rc::new(
                        self.messages
                            .iter()
                            .filter_map(|(id, entry)| {
                                let bot = self.bots.store.by_id(entry.bot_id.as_deref()?)?;
                                Some((id.clone(), self.bot_chat_theme(bot)))
                            })
                            .collect(),
                    );
                    self.transcript_sync_key = (!transcript_animating).then_some(sync_key);
                    self.measure_step_line(window);
                    let origin = self.current_chat.clone();
                    let rc = std::rc::Rc::new(RowContext {
                        tokens: t,
                        syntax,
                        reduced,
                        diagram_menu,
                        diagram_menu_exit,
                        diagram_menu_ix: self.diagram_menu_ix,
                        diagram_menu_keyboard: self.diagram_menu_keyboard,
                        toggles: std::rc::Rc::new(self.fold_toggles.clone()),
                        copied: self.copied.as_ref().map(|(row, _)| row.clone()),
                        copied_at: self.copied.as_ref().map(|(_, at)| *at),
                        on_action: std::rc::Rc::new(move |action, cx| {
                            if let RowAction::BubbleMenu {
                                position,
                                ref row_id,
                                keyboard: true,
                            } = action
                            {
                                let (weak, row_id) = (weak.clone(), row_id.clone());
                                cx.defer(move |cx| {
                                    let _ = handle.update(cx, |_, window, cx| {
                                        weak.update(cx, |view, cx| {
                                            view.open_bubble_menu(
                                                position,
                                                &row_id,
                                                Some(window),
                                                cx,
                                            )
                                        })
                                    });
                                });
                                return;
                            }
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
                            // Opening a file needs the window (the browser pane);
                            // the click is still dispatching, so do it right after.
                            if let RowAction::OpenModel { poster } = action {
                                let weak = weak.clone();
                                let origin = origin.clone();
                                cx.defer(move |cx| {
                                    let _ = handle.update(cx, |_, window, cx| {
                                        weak.update(cx, |view, cx| {
                                            if view.current_chat == origin && view.state.active_tab == origin {
                                                view.open_inline_model(poster, window, cx)
                                            }
                                        })
                                    });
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
                                let origin = origin.clone();
                                cx.defer(move |cx| {
                                    let _ = handle.update(cx, |_, window, cx| {
                                        weak.update(cx, |view, cx| {
                                            if view.current_chat == origin && view.state.active_tab == origin {
                                                view.open_file_result(path.into(), window, cx)
                                            }
                                        })
                                    });
                                });
                                return;
                            }
                            if let RowAction::OpenFileAt { path, line } = action {
                                let weak = weak.clone();
                                let origin = origin.clone();
                                cx.defer(move |cx| {
                                    let _ = handle.update(cx, |_, window, cx| {
                                        weak.update(cx, |view, cx| {
                                            if view.current_chat == origin && view.state.active_tab == origin {
                                                view.open_file_at(path.into(), line, window, cx)
                                            }
                                        })
                                    });
                                });
                                return;
                            }
                            if let RowAction::OpenFileDiff { path } = action {
                                let weak = weak.clone();
                                cx.defer(move |cx| {
                                    let _ = handle.update(cx, |_, window, cx| {
                                        weak.update(cx, |view, cx| {
                                            view.show_file_diff(path, window, cx)
                                        })
                                    });
                                });
                                return;
                            }
                            // Run and a diagram node also need the window (the
                            // terminal panel, the composer).
                            if let RowAction::Run { .. }
                            | RowAction::InsertInTerminal { .. }
                            | RowAction::AskAbout { .. }
                            | RowAction::ResumeRetry
                            | RowAction::ResumeStartFresh
                            | RowAction::PlanApprove { .. }
                            | RowAction::PlanEdit { .. }
                            | RowAction::PlanAsk { .. }
                            | RowAction::PlanDone { .. }
                            | RowAction::PlanAdd { .. }
                            | RowAction::PlanDelete { .. }
                            | RowAction::PlanDrag { .. }
                            | RowAction::PlanDrop { .. }
                            | RowAction::PlanToggle { .. }
                            | RowAction::PlanToggleTargets { .. }
                            | RowAction::PlanToggleModeMenu { .. }
                            | RowAction::PlanSetManual { .. }
                            | RowAction::PlanSetMode { .. }
                            | RowAction::PlanOpenDrawer { .. }
                            | RowAction::PlanToggleSteps { .. }
                            | RowAction::PlanToggleOverflowMenu { .. }
                            | RowAction::PlanToggleFreshContext { .. }
                            | RowAction::PlanMove { .. }
                            | RowAction::PlanCancelEdit { .. }
                            | RowAction::PlanCycleKind { .. }
                            | RowAction::PlanSaveWorkspace { .. }
                            | RowAction::PlanCopyMarkdown { .. }
                            | RowAction::PlanDiscard { .. }
                            | RowAction::PlanCloseMenus { .. }
                            | RowAction::OpenSubagent { .. }
                            | RowAction::CustomizeBot { .. } = &action
                            {
                                let weak = weak.clone();
                                cx.defer(move |cx| {
                                    let _ = handle.update(cx, |_, window, cx| {
                                        weak.update(cx, |view, cx| match action {
                                            RowAction::Run {
                                                row_id,
                                                command,
                                                risky,
                                            } => {
                                                view.run_command(row_id, command, risky, window, cx)
                                            }
                                            RowAction::InsertInTerminal { text } => {
                                                view.insert_in_terminal(text, window, cx)
                                            }
                                            RowAction::AskAbout { label } => {
                                                view.ask_about(&label, window, cx)
                                            }
                                            RowAction::ResumeRetry => {
                                                view.retry_last_prompt(window, cx)
                                            }
                                            RowAction::ResumeStartFresh => {
                                                view.start_fresh_prompt(window, cx)
                                            }
                                            RowAction::OpenSubagent { subagent_id } => view
                                                .open_subagent_in_panel(&subagent_id, window, cx),
                                            RowAction::CustomizeBot { bot_id } => {
                                                view.open_bot_customizer(&bot_id, window, cx)
                                            }
                                            other => view.plan_action(other, window, cx),
                                        })
                                    });
                                });
                                return;
                            }
                            let _ = weak.update(cx, |view, cx| match action {
                                RowAction::BubbleMenu {
                                    position, row_id, ..
                                } => {
                                    view.open_bubble_menu(position, &row_id, None, cx);
                                }
                                RowAction::Toggle { row_id } => view.toggle_row(&row_id, cx),
                                RowAction::ToggleInstant { row_id } => {
                                    view.toggle_row_with_motion(&row_id, false, cx)
                                }
                                RowAction::Copy { row_id, content } => {
                                    view.close_diagram_menu_from_pointer(cx);
                                    view.copy_code(row_id, content, cx);
                                }
                                RowAction::OpenImage { path } => view.open_inline_image(&path, cx),
                                RowAction::OpenImageGallery { paths, index } => {
                                    let resolved =
                                        paths.iter().map(|p| view.resolve_image_path(p)).collect();
                                    view.open_image_gallery(resolved, index, cx);
                                }
                                RowAction::OpenDiagram { row_id, source } => {
                                    let view_state = Default::default();
                                    view.open_lightbox(
                                        super::Lightbox::Diagram {
                                            row_id,
                                            source,
                                            view: view_state,
                                        },
                                        cx,
                                    );
                                }
                                RowAction::CopyImage {
                                    row_id,
                                    source,
                                    tokens,
                                } => {
                                    view.close_diagram_menu_from_pointer(cx);
                                    view.copy_image(row_id, source, tokens, cx);
                                    cx.notify();
                                }
                                RowAction::CopyChartImage {
                                    row_id,
                                    chart,
                                    tokens,
                                } => {
                                    view.close_diagram_menu_from_pointer(cx);
                                    view.copy_chart_image(row_id, *chart, tokens, cx);
                                    cx.notify();
                                }
                                RowAction::ToggleDiagramMenu { row_id } => {
                                    if !view.menu_just_dismissed("inline-diagram-menu") {
                                        if view.diagram_menu.as_deref() == Some(&row_id) {
                                            view.close_diagram_menu_from_pointer(cx);
                                        } else {
                                            view.diagram_menu_ix = 0;
                                            view.diagram_menu_keyboard = false;
                                            view.diagram_menu_exit = None;
                                            view.diagram_menu = Some(row_id);
                                        }
                                        cx.notify();
                                    }
                                }
                                RowAction::CloseDiagramMenu => {
                                    if view.diagram_menu.is_some() {
                                        view.close_diagram_menu_from_pointer(cx);
                                        view.note_menu_dismissed("inline-diagram-menu");
                                        cx.notify();
                                    }
                                }
                                RowAction::OpenSubagent { .. } | RowAction::CustomizeBot { .. } => {
                                }
                                RowAction::StopSubagent { subagent_id } => {
                                    view.stop_subagent(&subagent_id, cx)
                                }
                                RowAction::OpenBot { bot_id } => view.open_bot(&bot_id, cx),
                                RowAction::Choose { text, teammate_message } => view.choose(text, teammate_message, cx),
                                RowAction::OpenUrl { url } => cx.open_url(&url),
                                RowAction::Merge {
                                    row_id,
                                    message_id,
                                    part_id,
                                } => view.merge_mr(row_id, message_id, part_id, cx),
                                RowAction::RefreshMr {
                                    row_id,
                                    message_id,
                                    part_id,
                                } => {
                                    view.refresh_mr_card(row_id, message_id, part_id, cx);
                                    cx.notify();
                                }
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
                                RowAction::OpenDesignFrame { .. }
                                | RowAction::OpenModel { .. }
                                | RowAction::MissingVideo { .. }
                                | RowAction::OpenFile { .. }
                                | RowAction::OpenFileAt { .. }
                                | RowAction::OpenFileDiff { .. }
                                | RowAction::Run { .. }
                                | RowAction::InsertInTerminal { .. }
                                | RowAction::AskAbout { .. }
                                | RowAction::ResumeRetry
                                | RowAction::ResumeStartFresh
                                | RowAction::PlanApprove { .. }
                                | RowAction::PlanEdit { .. }
                                | RowAction::PlanAsk { .. }
                                | RowAction::PlanDone { .. }
                                | RowAction::PlanAdd { .. }
                                | RowAction::PlanDelete { .. }
                                | RowAction::PlanDrag { .. }
                                | RowAction::PlanDrop { .. }
                                | RowAction::PlanToggle { .. }
                                | RowAction::PlanToggleTargets { .. }
                                | RowAction::PlanToggleModeMenu { .. }
                                | RowAction::PlanSetManual { .. }
                                | RowAction::PlanSetMode { .. }
                                | RowAction::PlanOpenDrawer { .. }
                                | RowAction::PlanToggleSteps { .. }
                                | RowAction::PlanToggleOverflowMenu { .. }
                                | RowAction::PlanToggleFreshContext { .. }
                                | RowAction::PlanMove { .. }
                                | RowAction::PlanCancelEdit { .. }
                                | RowAction::PlanCycleKind { .. }
                                | RowAction::PlanSaveWorkspace { .. }
                                | RowAction::PlanCopyMarkdown { .. }
                                | RowAction::PlanDiscard { .. }
                                | RowAction::PlanCloseMenus { .. } => {}
                                RowAction::HoverDesignFrame { frame } => {
                                    view.set_design_hover_highlight(frame.as_ref(), cx);
                                }
                            });
                        }),
                        order: 0,
                        choice_turn,
                        merges: std::rc::Rc::new(self.mr_merges.clone()),
                        mr_fetches: std::rc::Rc::new(self.mr_fetches.clone()),
                        armed_runs: std::rc::Rc::new(self.armed_runs.clone()),
                        run_at,
                        step_from: self.step_line.as_ref().and_then(|line| line.from.clone()),
                        tool_from: std::rc::Rc::new(
                            self.tool_lines
                                .iter()
                                .filter_map(|(id, line)| {
                                    line.from
                                        .clone()
                                        .filter(|swap| swap.running(frame_now))
                                        .map(|swap| (id.clone(), swap))
                                })
                                .collect(),
                        ),
                        muted: false,
                        now: frame_now,
                        now_ms: crate::trace_view::now_ms(),
                        clock_epoch: self.clock_epoch,
                        viewport_h,
                        open_lines,
                        row_heights: self.transcript.row_heights.clone(),
                        // Mid-slide the text wraps once, at the narrower end
                        // of the slide (inside a row's px_4), and holds it.
                        prose_max_w,
                        column_w,
                        bubble_max_w,
                        plan_running,
                        plan_cards: std::rc::Rc::new(self.plan_cards.clone()),
                        subagent_info: std::rc::Rc::new(
                            self.subagents
                                .iter()
                                .map(|(id, sub)| {
                                    (
                                        id.clone(),
                                        crate::transcript::SubagentInlineInfo {
                                            can_stop: self.can_stop_subagent(sub),
                                            stop_requested: self.subagent_stops.contains(id),
                                            description: sub
                                                .get("description")
                                                .and_then(|v| v.as_str())
                                                .unwrap_or_default()
                                                .to_string(),
                                            tools: crate::subagent_state::tool_count(sub),
                                            created_at: sub
                                                .get("created_at")
                                                .and_then(|v| v.as_i64())
                                                .unwrap_or(0),
                                            duration_ms: sub
                                                .get("duration_ms")
                                                .and_then(|v| v.as_u64()),
                                        },
                                    )
                                })
                                .collect(),
                        ),
                        bubble_menu: true,
                        bot_theme,
                        dm_gutter,
                        bot_messages,
                        mention_bots: std::rc::Rc::new(mention_bots),
                        bot_avatars,
                        plain_thinking,
                        probe: self.geo_trace.on.get().then(|| {
                            let tr = self.geo_trace.clone();
                            std::rc::Rc::new(
                                move |which: crate::transcript::RowProbe| match which {
                                    crate::transcript::RowProbe::Code => {
                                        super::dev::GeoTrace::probe(&tr, |g| &g.code)
                                    }
                                    crate::transcript::RowProbe::Tool => {
                                        super::dev::GeoTrace::probe(&tr, |g| &g.tool)
                                    }
                                },
                            )
                                as std::rc::Rc<
                                    dyn Fn(crate::transcript::RowProbe) -> Option<gpui::AnyElement>,
                                >
                        }),
                    });
                    let list_state = self.transcript.list_state.clone();
                    self.transcript_list.update(cx, |view, cx| {
                        view.props = Some(super::transcript_list::TranscriptListProps {
                            list_state,
                            items,
                            motion: self.transcript.row_motion.clone(),
                            previous: Default::default(),
                            rc,
                            column,
                            dock_h,
                            loader_row,
                            loader,
                            handoff_row,
                            ordinary_exit,
                            dm_find_open,
                            dm_find_row,
                        });
                        if !quiet_tail {
                            cx.notify();
                        }
                    });
                }
                d.flex().flex_row().overflow_hidden().child(
                    // Full-height list so scrolled rows travel under the overlaid
                    // header. The first row reserves the corresponding header height and gap.
                    div()
                        .relative()
                        .top(zpx(reveal_dy))
                        .h_full()
                        .w_full()
                        .opacity(reveal_opacity)
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .relative()
                                .flex_1()
                                .min_h_0()
                                .w_full()
                                .children(super::dev::GeoTrace::probe(&self.geo_trace, |g| &g.list))
                                .child(self.transcript_list.clone()),
                        ),
                )
            })
            .children(timer)
    }

    /// A chat with no rows yet: a skeleton while its history loads, then a hint.
    fn render_empty_chat(&self, t: Tokens) -> impl IntoElement {
        let loading = self.chat_stream.is_none();
        let reduced = self.reduced();
        let chat = self
            .current_chat
            .as_ref()
            .and_then(|id| self.state.chats.get(id));
        let space = chat
            .and_then(|chat| self.state.spaces.get(&chat.space_id))
            .map(|space| space.name.clone())
            .unwrap_or_default();
        let logo = chat.map(|chat| crate::icons::Icon::harness(&chat.harness));
        let harness = chat
            .map(|chat| {
                self.harnesses
                    .iter()
                    .find(|h| h.id == chat.harness)
                    .map(|h| h.display_name.clone())
                    .unwrap_or_else(|| chat.harness.clone())
            })
            .unwrap_or_default();
        let bar = |id: &'static str, width: f32| {
            crate::motion::pulse(
                div()
                    .h(zpx(12.))
                    .w(gpui::relative(width))
                    .rounded(crate::style::r_sm())
                    .bg(c(t.surface)),
                id,
                reduced,
            )
        };
        // History usually lands within a frame or two: the skeleton waits
        // SKELETON_DELAY before fading in, so a quick load never flashes it.
        let load = self.chat_gen as usize;
        let skeleton = move |d: gpui::Div| {
            use gpui::AnimationExt as _;
            let bars = d
                .child(bar("skeleton-1", 0.55))
                .child(bar("skeleton-2", 0.8))
                .child(bar("skeleton-3", 0.4));
            let (wait, fade) = (
                SKELETON_DELAY.as_secs_f32(),
                crate::motion::BASE.as_secs_f32(),
            );
            bars.with_animation(
                ("skeleton-in", load),
                gpui::Animation::new(SKELETON_DELAY + crate::motion::BASE),
                move |el, t| el.opacity(((t * (wait + fade) - wait) / fade).clamp(0., 1.)),
            )
            .into_any_element()
        };
        div().absolute().inset_0().flex().justify_center().child(
            div()
                .w_full()
                .max_w(self.column_max())
                .px_4()
                .pt(HEADER_HEIGHT + zpx(24.))
                .flex()
                .flex_col()
                .gap_3()
                .map(|d| {
                    if loading {
                        d.child(skeleton(div().flex().flex_col().gap_3()))
                    } else {
                        d.items_center().pt_16().child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_1p5()
                                .t_small()
                                .text_color(c(t.text_faint))
                                .when(!harness.is_empty(), |d| {
                                    d.children(logo.map(|logo| logo.el(zpx(13.))))
                                })
                                .child(match (space.is_empty(), harness.is_empty()) {
                                    (false, false) => format!("New chat in {space} · {harness}"),
                                    (false, true) => format!("New chat in {space}"),
                                    _ => "New chat".to_string(),
                                }),
                        )
                    }
                }),
        )
    }

    /// Centered Settings modal (⌘,) floating over the active workspace.
    /// Uses the shared blocking wash and card motion.
    fn render_settings_modal(
        &mut self,
        t: Tokens,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        if !self.browser_sites_synced {
            self.browser_sites_synced = true;
            let saved = self.state.ui_settings.browser_allowed_sites.join(", ");
            self.browser_sites
                .update(cx, |input, cx| input.set_value(saved, window, cx));
        }
        let reduced = self.reduced();
        let sheet = self.settings_gen;
        let leaving = self.settings_surface.leaving() == Some(sheet);

        let card = div()
            .id(("settings-modal-card", sheet as usize))
            .w(zpx(840.))
            .max_w(gpui::relative(0.92))
            .h(zpx(600.))
            .max_h(gpui::relative(0.86))
            .rounded(crate::style::r_xl())
            .bg(c(t.window))
            .border_1()
            .border_color(c(t.border))
            .overflow_hidden()
            .occlude()
            .shadow(crate::style::elevation_modal(t))
            .flex()
            .flex_col()
            .on_click(|_: &ClickEvent, _, cx| cx.stop_propagation())
            .child(self.render_settings(t, cx));

        let card = crate::motion::modal_card(
            card,
            (
                if leaving {
                    "settings-modal-out"
                } else {
                    "settings-modal-in"
                },
                sheet as usize,
            ),
            leaving,
            reduced,
        );

        let backdrop = div()
            .id(("settings-modal-scrim", sheet as usize))
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                // Sound's capture-phase outside dismissal owns this gesture.
                // Let the next independent backdrop click close Settings.
                if this.menu_dismissed == Some("sound-list") {
                    this.clear_menu_click_handoff();
                    return;
                }
                if this.settings_surface.is_open() {
                    this.close_settings(cx);
                }
            }))
            .child(card);

        crate::motion::modal_scrim(
            backdrop,
            (
                if leaving {
                    "settings-scrim-out"
                } else {
                    "settings-scrim-in"
                },
                sheet as usize,
            ),
            leaving,
            reduced,
        )
    }

    /// Delete-a-folder confirmation, same scrim as the chat one, over the
    /// whole window rather than inline in the sidebar.
    fn render_delete_space_modal(
        &mut self,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let (space_id, leaving, modal_gen) = match (
            &self.state.confirming_delete_space,
            &self.delete_space_leaving,
        ) {
            (Some(id), _) => (id.clone(), false, self.delete_space_gen),
            (None, Some((n, id))) => (id.clone(), true, *n),
            _ => return None,
        };
        let reduced = self.reduced();
        let card = self.render_delete_prompt_card(t, space_id, cx)?;
        // The card rises in and drops out; the wash fades under it.
        let card = crate::motion::modal_card(
            card,
            (
                if leaving {
                    "delete-space-out"
                } else {
                    "delete-space-in"
                },
                modal_gen as usize,
            ),
            leaving,
            reduced,
        );
        let backdrop = div()
            .id(("delete-space-modal", modal_gen as usize))
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.dismiss_delete_space(cx)))
            .child(card);
        Some(
            gpui::deferred(crate::motion::modal_scrim(
                backdrop,
                (
                    if leaving {
                        "delete-space-scrim-out"
                    } else {
                        "delete-space-scrim-in"
                    },
                    modal_gen as usize,
                ),
                leaving,
                reduced,
            ))
            .with_priority(3),
        )
    }

    /// Centered delete confirmation: scrim + card, with enter and leave motion.
    fn render_delete_chats_modal(
        &mut self,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let (ids, leaving, modal_gen) =
            match (&self.confirming_delete_chats, &self.delete_confirm_leaving) {
                (Some(ids), _) => (ids.clone(), false, self.delete_confirm_gen),
                (None, Some((n, ids))) => (ids.clone(), true, *n),
                _ => return None,
            };
        let heading = match ids.as_slice() {
            [one] => {
                let title = self
                    .state
                    .chats
                    .get(one)
                    .map(|c| c.title.clone())
                    .filter(|t| !t.is_empty());
                format!("Delete “{}”?", title.unwrap_or_else(|| "New chat".into()))
            }
            many => format!("Delete {} chats?", many.len()),
        };
        let reduced = self.reduced();
        let delete_ids = ids;
        let card = div()
            .id(("delete-chats-modal-card", modal_gen as usize))
            .w(zpx(360.))
            .max_w(gpui::relative(0.9))
            .p_4()
            .bg(c(t.floating))
            .border_1()
            .border_color(c(t.border))
            .rounded(crate::style::r_xl())
            .shadow(crate::style::elevation_modal(t))
            .flex()
            .flex_col()
            .gap_3()
            .on_click(|_: &ClickEvent, _, cx| cx.stop_propagation())
            .child(
                div()
                    .t_title()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(heading),
            )
            .child(
                div()
                    .t_body()
                    .text_color(c(t.text_muted))
                    .child("Their worktrees go too; your folders stay."),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap_2()
                    .child(
                        super::sidebar::text_button("cancel-delete-chats-btn", "Cancel", t)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.dismiss_delete_confirm(cx)
                            })),
                    )
                    .child(
                        super::sidebar::filled_button(
                            "confirm-delete-chats-btn",
                            "Delete",
                            t.danger,
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| {
                                this.delete_chats(delete_ids.clone(), cx);
                            },
                        )),
                    ),
            );
        let card = crate::motion::modal_card(
            card,
            (
                if leaving {
                    "delete-modal-out"
                } else {
                    "delete-modal-in"
                },
                modal_gen as usize,
            ),
            leaving,
            reduced,
        );
        Some(
            gpui::deferred(crate::motion::modal_scrim(
                div()
                    .id(("delete-chats-modal", modal_gen as usize))
                    .absolute()
                    .inset_0()
                    .occlude()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| this.dismiss_delete_confirm(cx)),
                    )
                    .child(card),
                (
                    if leaving {
                        "delete-chats-scrim-out"
                    } else {
                        "delete-chats-scrim-in"
                    },
                    modal_gen as usize,
                ),
                leaving,
                reduced,
            ))
            .with_priority(3),
        )
    }

    /// The overlay: the backdrop fades while the content rises 8 px and
    /// grows from 96% (the "Latest" pill's motion); closing plays it back,
    /// taking no clicks on the way out. A flip mid-way turns from where it is.
    fn render_lightbox(
        &mut self,
        t: Tokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let now = std::time::Instant::now();
        let reduced = self.reduced();
        if (reduced && !self.lightbox_fx.shown()) || !self.lightbox_fx.mounted(now) {
            self.lightbox = None;
            return None;
        }
        // Its own frames: the transcript's render (which asks for the
        // pill's) does not run on the new-chat page.
        if !reduced && self.lightbox_fx.animating(now) {
            window.request_animation_frame();
        }
        let look = if reduced {
            crate::motion::Look::REST
        } else {
            self.lightbox_fx.look_at(now)
        };
        let live = !self.lightbox_fx.leaving(now);
        let content = match self.lightbox.clone()? {
            super::Lightbox::Images {
                items,
                index,
                nav_gen,
                nav_dir,
            } => self.render_images_lightbox(t, &items, index, nav_gen, nav_dir, window, cx),
            super::Lightbox::Diagram {
                row_id,
                source,
                view,
            } => div()
                .id("lightbox-diagram")
                .relative()
                .size_full()
                .rounded(crate::style::r_lg())
                .bg(crate::style::c(t.code))
                .border_1()
                .border_color(crate::style::c(t.border))
                .overflow_hidden()
                // Panning ends in a click: keep it from closing the overlay.
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(crate::mermaid_viewer::viewer(
                    source.clone(),
                    t,
                    view.clone(),
                ))
                .child(self.render_diagram_toolbar(t, row_id, source, view, cx))
                .into_any_element(),
            super::Lightbox::Output {
                title,
                content,
                error,
            } => self.render_output_lightbox(t, title, content, error, cx),
        };
        // Keep the viewer geometry fixed while it fades. Resizing the media
        // during entry would also move the fitted toolbar and hit targets.
        const VIEWPORT_FRACTION: f32 = 0.96;
        Some(
            gpui::deferred(
                div()
                    .id("lightbox")
                    .absolute()
                    .inset_0()
                    .occlude()
                    .bg(gpui::black().opacity(crate::motion::LIGHTBOX_SCRIM_ALPHA * look.opacity))
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(live, |d| {
                        d.cursor_pointer().on_click(cx.listener(
                            |this, _: &ClickEvent, _, cx| {
                                this.close_lightbox(cx);
                            },
                        ))
                    })
                    .child(
                        div()
                            .relative()
                            .top(zpx(look.dy))
                            .opacity(look.opacity)
                            .w(gpui::relative(VIEWPORT_FRACTION))
                            .h(gpui::relative(VIEWPORT_FRACTION))
                            .child(content),
                    )
                    // The fade retains the old controls for paint, not input.
                    .when(!live, |d| d.child(div().absolute().inset_0().occlude())),
            )
            .with_priority(MODAL_LAYER),
        )
    }

    /// Full-window image viewer with a bottom image toolbar, arrow navigation,
    /// and a clickable thumbnail strip.
    fn render_images_lightbox(
        &self,
        t: Tokens,
        items: &[std::path::PathBuf],
        index: usize,
        nav_gen: u64,
        nav_dir: i8,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        use gpui::AnimationExt as _;
        let total = items.len();
        let current_ix = index.min(total.saturating_sub(1));
        let Some(current) = items.get(current_ix).cloned() else {
            return div().into_any_element();
        };
        let name = current
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| current.to_string_lossy().into_owned());
        let reduced = self.reduced();
        let copied_at = self
            .copied
            .as_ref()
            .filter(|(row, _)| row.as_str() == "lightbox-image")
            .map(|(_, at)| *at);
        let copied = copied_at.is_some();
        let copy_look =
            crate::motion::copy_pill_look(copied, copied_at, std::time::Instant::now(), reduced);
        if copy_look.animating {
            window.request_animation_frame();
        }
        let can_prev = current_ix > 0;
        let can_next = current_ix + 1 < total;

        let pill_shadow = vec![gpui::BoxShadow {
            color: crate::style::c(t.shadow).opacity(0.28),
            offset: gpui::point(zpx(0.), zpx(4.)),
            blur_radius: zpx(12.),
            spread_radius: zpx(-2.),
            inset: false,
        }];

        let full_name = name.clone();
        let title = div()
            .id("lightbox-image-title")
            .min_w_0()
            .max_w(zpx(480.))
            .pl_2()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .keel_tooltip(move |_, cx| {
                cx.new(|_| crate::view::Tip::new(full_name.clone(), t))
                    .into()
            })
            .child(
                div()
                    .flex_none()
                    .text_color(crate::style::c(t.accent))
                    .child(Icon::Image.el(zpx(13.))),
            )
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_size(zpx(12.5))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(crate::style::c(t.text))
                    .child(name.clone()),
            )
            .when(total > 1, |d| {
                d.child(
                    div()
                        .flex_none()
                        .text_size(zpx(11.5))
                        .tabular_figures()
                        .text_color(crate::style::c(t.text_muted))
                        .child(format!("{} / {}", current_ix + 1, total)),
                )
            });

        let copy_path = current.clone();
        let measure_caption = |text: &'static str| -> f32 {
            let run = gpui::TextRun {
                len: text.len(),
                font: gpui::font(crate::style::SANS),
                color: gpui::black(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let w = f32::from(
                window
                    .text_system()
                    .shape_line(
                        gpui::SharedString::from(text),
                        zpx(crate::style::CAPTION.size),
                        &[run],
                        None,
                    )
                    .width,
            );
            w.ceil() + 1.
        };
        let copy_w = measure_caption("Copy");
        let copied_w = measure_caption("Copied");
        // Keep the centered toolbar still while the label rolls to “Copied”.
        let label_w = copy_w.max(copied_w);
        let label_h = crate::style::CAPTION.line;

        let icon_layer = |icon: Icon, opacity: f32, scale: f32| {
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .opacity(opacity)
                .child(
                    icon.el(zpx(12.))
                        .with_transformation(gpui::Transformation::scale(gpui::size(scale, scale))),
                )
        };
        let mut copy_icon = div().relative().flex_none().size(zpx(12.));
        if copy_look.icon.copy_opacity > 0. {
            copy_icon = copy_icon.child(icon_layer(
                Icon::Copy,
                copy_look.icon.copy_opacity,
                copy_look.icon.copy_scale,
            ));
        }
        if copy_look.icon.check_opacity > 0. {
            copy_icon = copy_icon.child(
                icon_layer(
                    Icon::Check,
                    copy_look.icon.check_opacity,
                    copy_look.icon.check_scale,
                )
                .text_color(crate::style::c(t.success)),
            );
        }

        let label_layer = |text: &'static str, opacity: f32, dy: f32| {
            div()
                .absolute()
                .left_0()
                .top(zpx(dy))
                .h(zpx(label_h))
                .flex()
                .items_center()
                .whitespace_nowrap()
                .opacity(opacity)
                .child(text)
        };
        let mut copy_label = div()
            .relative()
            .flex_none()
            .h(zpx(label_h))
            .w(px(label_w))
            .overflow_hidden();
        if copy_look.copy_label_opacity > 0. {
            copy_label = copy_label.child(label_layer(
                "Copy",
                copy_look.copy_label_opacity,
                copy_look.copy_label_dy,
            ));
        }
        if copy_look.copied_label_opacity > 0. {
            copy_label = copy_label.child(
                label_layer(
                    "Copied",
                    copy_look.copied_label_opacity,
                    copy_look.copied_label_dy,
                )
                .text_color(crate::style::c(t.success)),
            );
        }

        let success_fg = crate::style::c(t.success);
        let copy_fg = crate::style::c(t.text_muted).blend(success_fg.opacity(copy_look.progress));
        let copy_hover_fg = crate::style::c(t.text).blend(success_fg.opacity(copy_look.progress));
        let copy_bg = success_fg.opacity(0.11 * copy_look.progress);
        let copy_tip = if copy_look.progress > 0.5 {
            "Copied"
        } else {
            "Copy image"
        };

        let copy_btn = div()
            .id("lightbox-image-copy")
            .flex_none()
            .h(zpx(26.))
            .px_2p5()
            .rounded_full()
            .bg(copy_bg)
            .flex()
            .flex_row()
            .items_center()
            .gap_1p5()
            .cursor_pointer()
            .text_color(copy_fg)
            .hover_fade(crate::style::c(t.hover), Some(crate::style::c(t.selected)))
            .hover(move |s| s.text_color(copy_hover_fg))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.copy_local_image_file("lightbox-image".into(), copy_path.clone(), cx);
                cx.stop_propagation();
            }))
            .keel_tooltip(move |_, cx| cx.new(|_| crate::view::Tip::new(copy_tip, t)).into())
            .child(copy_icon)
            .child(copy_label);

        let open_path = current.clone();
        let open_btn = div()
            .id("lightbox-image-open")
            .flex_none()
            .h(zpx(26.))
            .px_2p5()
            .rounded_full()
            .flex()
            .flex_row()
            .items_center()
            .gap_1p5()
            .cursor_pointer()
            .text_color(crate::style::c(t.text_muted))
            .hover_fade(crate::style::c(t.hover), Some(crate::style::c(t.selected)))
            .hover(move |s| s.text_color(crate::style::c(t.text)))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.close_lightbox(cx);
                this.open_file_result(open_path.clone(), window, cx);
                cx.stop_propagation();
            }))
            .keel_tooltip(move |_, cx| cx.new(|_| crate::view::Tip::new("Open in Files", t)).into())
            .child(Icon::External.el(zpx(12.)))
            .child("Open");

        let close_btn = div()
            .id("lightbox-image-close")
            .occlude()
            .size(zpx(34.))
            .rounded_full()
            .bg(crate::style::c(t.floating))
            .border_1()
            .border_color(crate::style::c(t.border).opacity(0.25))
            .shadow(pill_shadow.clone())
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .text_color(crate::style::c(t.text_muted))
            .hover_fade(crate::style::c(t.hover), Some(crate::style::c(t.selected)))
            .hover(move |s| s.text_color(crate::style::c(t.text)))
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.close_lightbox(cx);
                cx.stop_propagation();
            }))
            .keel_tooltip(move |_, cx| cx.new(|_| crate::view::Tip::new("Close (Esc)", t)).into())
            .child(Icon::Close.sized(crate::icons::IconSize::Xs));

        let toolbar_height = zpx(36.);
        let toolbar = div()
            .id("lightbox-image-actions")
            .occlude()
            .h(toolbar_height)
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .p_1()
            .rounded_full()
            .bg(crate::style::c(t.floating))
            .border_1()
            .border_color(crate::style::c(t.border).opacity(0.25))
            .shadow(pill_shadow.clone())
            .t_caption()
            .on_click(|_, _, cx| cx.stop_propagation())
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(title)
            .child(
                div()
                    .flex_none()
                    .h(zpx(14.))
                    .w_px()
                    .bg(crate::style::c(t.border)),
            )
            .child(copy_btn)
            .child(open_btn);

        let header = div()
            .w_full()
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .justify_end()
            .child(close_btn);

        let nav_button =
            |id: &'static str, enabled: bool, turn: f32, tip: &'static str, delta: isize| {
                let btn =
                    div()
                        .id(id)
                        .occlude()
                        .size(zpx(40.))
                        .flex_none()
                        .rounded_full()
                        .bg(crate::style::c(t.floating))
                        .border_1()
                        .border_color(crate::style::c(t.border).opacity(0.25))
                        .shadow(pill_shadow.clone())
                        .flex()
                        .items_center()
                        .justify_center()
                        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(Icon::ChevronDown.el(zpx(16.)).with_transformation(
                            gpui::Transformation::rotate(gpui::percentage(turn)),
                        ));
                if enabled {
                    btn.cursor_pointer()
                        .text_color(crate::style::c(t.text))
                        .hover_fade(crate::style::c(t.hover), Some(crate::style::c(t.selected)))
                        .keel_tooltip(move |_, cx| cx.new(|_| crate::view::Tip::new(tip, t)).into())
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.lightbox_step(delta, cx);
                            cx.stop_propagation();
                        }))
                } else {
                    btn.opacity(0.32)
                        .text_color(crate::style::c(t.text_faint))
                        .on_click(|_, _, cx| cx.stop_propagation())
                }
            };

        let img_source: gpui::ImageSource = if matches!(
            crate::files::FileKind::of(&current),
            crate::files::FileKind::Svg
        ) {
            crate::thumbs::source(current.clone(), 1600., 1200., false)
        } else {
            current.clone().into()
        };
        let img_el = gpui::img(img_source.clone())
            .size_full()
            .object_fit(gpui::ObjectFit::Contain)
            .with_fallback(move || {
                div()
                    .px_6()
                    .py_4()
                    .rounded(crate::style::r_lg())
                    .bg(crate::style::c(t.surface))
                    .border_1()
                    .border_color(crate::style::c(t.border))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .text_color(crate::style::c(t.text_muted))
                    .child(Icon::Image.el(zpx(24.)))
                    .child(div().t_small().child(name.clone()))
                    .into_any_element()
            });

        let image = div()
            .id("lightbox-image-frame")
            .relative()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .child(img_el);

        let image = if nav_gen > 0 && nav_dir != 0 && !reduced {
            image
                .with_animation(
                    ElementId::Name(format!("lightbox-img-swap-{nav_gen}").into()),
                    gpui::Animation::new(std::time::Duration::from_millis(140))
                        .with_easing(crate::motion::ease_out_strong),
                    move |el, d| {
                        el.opacity(0.35 + 0.65 * d)
                            .left(zpx(10. * nav_dir as f32 * (1. - d)))
                    },
                )
                .into_any_element()
        } else {
            image.into_any_element()
        };

        // Use the same fitted bounds as the image. The surrounding stage can
        // be taller than a wide image, so its bottom is not the image's edge.
        let toolbar = gpui::container_query(move |size, window, cx| {
            let inset = zpx(12.);
            let container = div().size_full().relative();
            if size.width <= inset * 2. || size.height < toolbar_height {
                return container;
            }
            let stage = gpui::Bounds {
                origin: gpui::point(px(0.), px(0.)),
                size,
            };
            let data = match &img_source {
                gpui::ImageSource::Resource(resource) => {
                    window.get_asset::<gpui::ImgResourceLoader>(resource, cx)
                }
                gpui::ImageSource::Custom(load) => load(window, cx),
                _ => None,
            };
            let image = match data {
                // Don't show the toolbar at a temporary position while loading.
                None => return container,
                Some(Ok(image)) if image.frame_count() > 0 => {
                    gpui::ObjectFit::Contain.get_bounds(stage, image.size(0))
                }
                // Keep the actions available if the preview can't load.
                Some(_) => stage,
            };
            // Give narrow portraits enough room for the actions without
            // changing the center line or covering the gallery arrows.
            let max_width = image.size.width.max(zpx(280.)).min(size.width) - inset * 2.;
            let bottom = image_toolbar_bottom(size.height, image.bottom(), toolbar_height, inset);
            container.child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom(bottom)
                    .flex()
                    .justify_center()
                    .child(toolbar.max_w(max_width)),
            )
        })
        .absolute()
        .inset_0();

        let stage_image = div()
            .id("lightbox-image-stage")
            .relative()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .h_full()
            .overflow_hidden()
            .on_click(|_, _, cx| cx.stop_propagation())
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(image)
            .child(toolbar);

        let stage = div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .when(total > 1, |d| {
                d.child(nav_button(
                    "lightbox-image-prev",
                    can_prev,
                    0.25,
                    "Previous (←)",
                    -1,
                ))
            })
            .child(stage_image)
            .when(total > 1, |d| {
                d.child(nav_button(
                    "lightbox-image-next",
                    can_next,
                    0.75,
                    "Next (→)",
                    1,
                ))
            });

        let thumb_px = 48.0 * crate::style::zoom();
        let strip = (total > 1).then(|| {
            div().w_full().flex_none().flex().justify_center().child(
                div()
                    .id("lightbox-image-strip")
                    .occlude()
                    .max_w_full()
                    .overflow_x_scroll()
                    .p(zpx(6.))
                    .rounded(crate::style::r_lg())
                    .bg(crate::style::c(t.floating))
                    .border_1()
                    .border_color(crate::style::c(t.border).opacity(0.25))
                    .shadow(pill_shadow)
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(6.))
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .children(items.iter().enumerate().map(|(ix, path)| {
                        let active = ix == current_ix;
                        let thumb_name = path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| path.to_string_lossy().into_owned());
                        div()
                            .id(ElementId::Name(format!("lightbox-thumb-{ix}").into()))
                            .size(zpx(48.))
                            .flex_none()
                            .rounded(crate::style::r_md())
                            .overflow_hidden()
                            .bg(crate::style::c(t.surface))
                            .cursor_pointer()
                            .when(active, |d| {
                                d.border_2()
                                    .border_color(crate::style::c(t.focus))
                                    .opacity(1.0)
                            })
                            .when(!active, |d| {
                                d.border_1()
                                    .border_color(crate::style::c(t.border))
                                    .opacity(0.55)
                                    .hover(|s| {
                                        s.opacity(0.92)
                                            .border_color(crate::style::c(t.focus).opacity(0.6))
                                    })
                            })
                            .active(|s| s.opacity(0.85))
                            .keel_tooltip(move |_, cx| {
                                let label = thumb_name.clone();
                                cx.new(move |_| crate::view::Tip::new(label, t)).into()
                            })
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.lightbox_select(ix, cx);
                                cx.stop_propagation();
                            }))
                            .child(
                                gpui::img(crate::thumbs::source(
                                    path.clone(),
                                    thumb_px,
                                    thumb_px,
                                    true,
                                ))
                                .size_full()
                                .object_fit(gpui::ObjectFit::Cover),
                            )
                    })),
            )
        });

        div()
            .size_full()
            .pb_2()
            .flex()
            .flex_col()
            .gap_3()
            .child(header)
            .child(stage)
            .children(strip)
            .into_any_element()
    }

    /// Zoom and copy controls floating over the expanded diagram.
    fn render_diagram_toolbar(
        &self,
        t: Tokens,
        row_id: String,
        source: String,
        view: crate::mermaid_viewer::SharedViewport,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let natural = crate::mermaid::size(&source).unwrap_or((1., 1.));
        let percent = (view.borrow().zoom * 100.).round() as i32;
        let copied = self.copied.as_ref().map(|(row, _)| row.as_str()) == Some(row_id.as_str());
        let copied_at = self
            .copied
            .as_ref()
            .filter(|(row, _)| row.as_str() == row_id.as_str())
            .map(|(_, at)| *at);
        let reduced = self.reduced();

        // Plain solid pill bottom center for zoom controls
        let zoom_out = {
            let view = view.clone();
            div()
                .id("viewer-zoom-out")
                .size(zpx(28.))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_color(crate::style::c(t.text_muted))
                .hover_fade(crate::style::c(t.hover), Some(crate::style::c(t.selected)))
                .hover(move |s| s.text_color(crate::style::c(t.text)))
                .on_click(move |_, window, _| {
                    view.borrow_mut()
                        .zoom_center_animated(1. / 1.25, natural, reduced);
                    window.refresh();
                })
                .keel_tooltip(move |_, cx| cx.new(|_| crate::view::Tip::new("Zoom out", t)).into())
                .child(Icon::Minus.el(zpx(13.)))
        };

        let zoom_fit = {
            let fit = view.clone();
            div()
                .id("viewer-fit")
                .h(zpx(28.))
                .min_w(zpx(48.))
                .px_2p5()
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_color(crate::style::c(t.text_muted))
                .hover_fade(crate::style::c(t.hover), Some(crate::style::c(t.selected)))
                .hover(move |s| s.text_color(crate::style::c(t.text)))
                .on_click(move |_, window, _| {
                    fit.borrow_mut().reset();
                    window.refresh();
                })
                .keel_tooltip(move |_, cx| {
                    cx.new(|_| crate::view::Tip::new("Reset to fit (100%)", t))
                        .into()
                })
                .child(format!("{percent}%"))
        };

        let zoom_in = {
            let view = view.clone();
            div()
                .id("viewer-zoom-in")
                .size(zpx(28.))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_color(crate::style::c(t.text_muted))
                .hover_fade(crate::style::c(t.hover), Some(crate::style::c(t.selected)))
                .hover(move |s| s.text_color(crate::style::c(t.text)))
                .on_click(move |_, window, _| {
                    view.borrow_mut()
                        .zoom_center_animated(1.25, natural, reduced);
                    window.refresh();
                })
                .keel_tooltip(move |_, cx| cx.new(|_| crate::view::Tip::new("Zoom in", t)).into())
                .child(Icon::Plus.el(zpx(13.)))
        };

        let bottom_bar = div()
            .absolute()
            .bottom_4()
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .child(
                div()
                    .id("viewer-bottom-pill")
                    .occlude()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .p_1()
                    .rounded_full()
                    .bg(crate::style::c(t.floating))
                    .border_1()
                    .border_color(crate::style::c(t.border).opacity(0.20))
                    .shadow(vec![gpui::BoxShadow {
                        color: crate::style::c(t.shadow).opacity(0.28),
                        offset: gpui::point(zpx(0.), zpx(4.)),
                        blur_radius: zpx(10.),
                        spread_radius: zpx(-2.),
                        inset: false,
                    }])
                    .t_caption()
                    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(zoom_out)
                    .child(zoom_fit)
                    .child(zoom_in),
            );

        // Top right: Copy trigger + dropdown and Close button in plain solid pill
        let menu_open = self.diagram_menu.as_deref() == Some(&row_id);
        let menu_exit = self.diagram_menu_exit.as_ref().filter(|(row, _)| row == &row_id).map(|(_, n)| *n);
        let toggle_id = row_id.clone();
        let copy_trigger = div()
            .id("viewer-copy-trigger")
            .size(zpx(28.))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .text_color(crate::style::c(t.text_muted))
            .hover_fade(crate::style::c(t.hover), Some(crate::style::c(t.selected)))
            .hover(move |s| s.text_color(crate::style::c(t.text)))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                if this.menu_just_dismissed("viewer-diagram-menu") {
                    cx.stop_propagation();
                    return;
                }
                if this.diagram_menu.as_deref() == Some(&toggle_id) {
                    this.close_diagram_menu_from_pointer(cx);
                } else {
                    this.diagram_menu_ix = 0;
                    this.diagram_menu_keyboard = false;
                    this.diagram_menu_exit = None;
                    this.diagram_menu = Some(toggle_id.clone());
                }
                cx.stop_propagation();
                cx.notify();
            }))
            .keel_tooltip(move |_, cx| {
                let tip = if copied { "Copied" } else { "Copy" };
                cx.new(|_| crate::view::Tip::new(tip, t)).into()
            })
            .child(crate::transcript::copy_swap_icon(
                copied,
                copied_at,
                zpx(13.),
                t,
                reduced,
            ));

        let copy_menu = if menu_open || menu_exit.is_some() {
            let (code_id, code_src) = (row_id.clone(), source.clone());
            let (image_id, image_src) = (row_id.clone(), source.clone());
            let selected_ix = self.diagram_menu_ix;
            let keyboard_opened = self.diagram_menu_keyboard;
            let menu_el = div()
                .id("viewer-copy-dropdown")
                .w(zpx(156.))
                .when(menu_open, |menu| menu.occlude())
                .p_1()
                .flex()
                .flex_col()
                .gap_0p5()
                .bg(crate::style::c(t.floating))
                .rounded(crate::style::r_md())
                .border_1()
                .border_color(crate::style::c(t.border).opacity(0.20))
                .shadow(vec![gpui::BoxShadow {
                    color: crate::style::c(t.shadow).opacity(0.35),
                    offset: gpui::point(zpx(0.), zpx(4.)),
                    blur_radius: zpx(12.),
                    spread_radius: zpx(-2.),
                    inset: false,
                }])
                .when(menu_open, |menu| {
                    menu.on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                })
                .on_mouse_down_out(cx.listener(move |this, _, _, cx| {
                    if !menu_open { return; }
                    this.close_diagram_menu_from_pointer(cx);
                    this.note_menu_dismissed("viewer-diagram-menu");
                    cx.notify();
                }))
                .child(self.dropdown_action(
                    "viewer-copy-code",
                    Icon::Code,
                    "Copy as code",
                    keyboard_opened && selected_ix == 0,
                    t,
                    cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if !menu_open { return; }
                        this.close_diagram_menu_from_pointer(cx);
                        this.copy_code(code_id.clone(), code_src.clone(), cx);
                        cx.stop_propagation();
                    }),
                ))
                .child(self.dropdown_action(
                    "viewer-copy-image",
                    Icon::Image,
                    "Copy as image",
                    keyboard_opened && selected_ix == 1,
                    t,
                    cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if !menu_open { return; }
                        this.close_diagram_menu_from_pointer(cx);
                        this.copy_image(image_id.clone(), image_src.clone(), t, cx);
                        cx.stop_propagation();
                        cx.notify();
                    }),
                ));

            Some(crate::transcript::anchored_copy_dropdown(
                menu_el,
                &format!("viewer-copy-{row_id}"),
                zpx(42.),
                menu_exit,
                reduced || (keyboard_opened && menu_exit.is_none()),
                MODAL_LAYER,
            ))
        } else {
            None
        };

        let close_button = div()
            .id("viewer-close")
            .size(zpx(28.))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .text_color(crate::style::c(t.text_muted))
            .hover_fade(crate::style::c(t.hover), Some(crate::style::c(t.selected)))
            .hover(move |s| s.text_color(crate::style::c(t.text)))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.close_lightbox(cx);
                cx.stop_propagation();
            }))
            .keel_tooltip(move |_, cx| cx.new(|_| crate::view::Tip::new("Close (Esc)", t)).into())
            .child(Icon::Close.sized(crate::icons::IconSize::Xs));

        let top_right_pill = div()
            .id("viewer-top-right-pill")
            .occlude()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .p_1()
            .rounded_full()
            .bg(crate::style::c(t.floating))
            .border_1()
            .border_color(crate::style::c(t.border).opacity(0.20))
            .shadow(vec![gpui::BoxShadow {
                color: crate::style::c(t.shadow).opacity(0.28),
                offset: gpui::point(zpx(0.), zpx(4.)),
                blur_radius: zpx(10.),
                spread_radius: zpx(-2.),
                inset: false,
            }])
            .t_caption()
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(copy_trigger)
            .child(div().h(zpx(14.)).w_px().bg(crate::style::c(t.border)))
            .child(close_button);

        let top_right = div()
            .id("viewer-top-right")
            .absolute()
            .top_4()
            .right_4()
            .child(top_right_pill)
            .children(copy_menu);

        div()
            .absolute()
            .inset_0()
            .child(top_right)
            .child(bottom_bar)
    }

    fn dropdown_action(
        &self,
        id: &'static str,
        icon: Icon,
        label: &'static str,
        selected: bool,
        t: Tokens,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
    ) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .h(zpx(32.))
            .px_2p5()
            .rounded(crate::style::r_sm())
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .cursor_pointer()
            .t_small()
            .text_color(crate::style::c(t.text))
            .when(selected, |d| d.bg(crate::style::c(t.selected)))
            .when(!selected, |d| {
                d.hover_fade(crate::style::c(t.hover), Some(crate::style::c(t.selected)))
            })
            .when(selected, |d| d.active(|s| s.opacity(crate::style::PRESS_OPACITY)))
            .on_click(on_click)
            .child(
                div()
                    .w(zpx(16.))
                    .flex_none()
                    .flex()
                    .justify_center()
                    .text_color(crate::style::c(t.text_muted))
                    .child(icon.el(zpx(13.))),
            )
            .child(div().whitespace_nowrap().child(label))
    }

    /// Full-window scrollable overlay for command outputs and code blocks.
    fn render_output_lightbox(
        &self,
        t: Tokens,
        title: Option<String>,
        content: String,
        error: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        use crate::transcript::bar_button;
        let title_text = title.unwrap_or_else(|| {
            (if error {
                "Command Error"
            } else {
                "Command Output"
            })
            .to_string()
        });
        let line_count = content.lines().count();
        let bytes = content.len();
        let bytes_text = if bytes < 1024 {
            format!("{bytes} B")
        } else if bytes < 1024 * 1024 {
            format!("{:.1} KB", bytes as f32 / 1024.0)
        } else {
            format!("{:.1} MB", bytes as f32 / (1024.0 * 1024.0))
        };
        let copy_content = content.clone();
        let copied = self.copied.as_ref().map(|(row, _)| row.as_str()) == Some("lightbox-output");

        let variant = if error {
            crate::code_block::CodeVariant::Destructive
        } else {
            crate::code_block::CodeVariant::Default
        };
        let bg_color = crate::code_block::surface(t, variant);
        let border_color = crate::code_block::border_of(t, variant);
        let header_bg = if error {
            crate::code_block::mix(t.danger, t.surface, 0.12)
        } else {
            t.surface
        };
        let header_border = if error {
            crate::style::c(t.danger).opacity(0.35)
        } else {
            crate::style::c(t.border)
        };

        div()
            .id("lightbox-output")
            .relative()
            .size_full()
            .rounded(crate::style::r_lg())
            .bg(crate::style::c(bg_color))
            .border_1()
            .border_color(border_color)
            .overflow_hidden()
            .flex()
            .flex_col()
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .h(zpx(40.))
                    .px_4()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(header_border)
                    .bg(crate::style::c(header_bg))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .items_center()
                            .gap_2()
                            .when(error, |d| {
                                d.child(
                                    div()
                                        .flex_none()
                                        .size(zpx(6.))
                                        .rounded_full()
                                        .bg(crate::style::c(t.danger)),
                                )
                            })
                            .child(
                                div()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .t_caption()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(crate::style::c(if error {
                                        t.danger
                                    } else {
                                        t.text
                                    }))
                                    .child(title_text),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .t_caption()
                                    .text_color(if error {
                                        crate::style::c(t.danger).opacity(0.75)
                                    } else {
                                        crate::style::c(t.text_faint)
                                    })
                                    .child(format!("{line_count} lines • {bytes_text}")),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(
                                bar_button(
                                    "lightbox-output-copy".into(),
                                    if copied { Icon::Check } else { Icon::Copy },
                                    if copied { "Copied" } else { "Copy" },
                                    if copied {
                                        t.success
                                    } else if error {
                                        t.danger
                                    } else {
                                        t.text
                                    },
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _: &ClickEvent, _, cx| {
                                        this.copy_code(
                                            "lightbox-output".into(),
                                            copy_content.clone(),
                                            cx,
                                        );
                                    },
                                )),
                            )
                            .child(
                                bar_button(
                                    "lightbox-output-close".into(),
                                    Icon::Close,
                                    "",
                                    if error { t.danger } else { t.text_muted },
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _: &ClickEvent, _, cx| {
                                        this.close_lightbox(cx);
                                    },
                                )),
                            ),
                    ),
            )
            .child(
                div()
                    .id("lightbox-output-body")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .p_4()
                    .overflow_y_scroll()
                    .font_family(crate::style::MONO)
                    .text_size(zpx(12.))
                    .line_height(zpx(18.))
                    .text_color(crate::style::c(t.text))
                    .whitespace_normal()
                    .child(content),
            )
            .into_any_element()
    }

    /// The queued-message card above the composer. It matches the composer's
    /// width and sits [`QUEUE_GAP`] above it. It rises in over `BASE` and, once
    /// the engine picks the message up, falls out over `FAST` from retained
    /// content (the live queue is already empty by then).
    pub(super) fn render_queued_sends(
        &mut self,
        t: Tokens,
        floating: bool,
        dm_gutter: Option<gpui::Pixels>,
    ) -> Option<gpui::AnyElement> {
        use crate::style::{KeelStyled, c};

        let now = std::time::Instant::now();
        let reduced = self.reduced();
        let (queue, v, moving) = self.queue_card.frame(&self.queued_sends, now, reduced)?;
        let count = queue.count;
        let shown = queue.previews.len().min(QUEUE_VISIBLE);
        let hidden = count.saturating_sub(shown);
        let label = if count == 1 {
            "Queued".to_string()
        } else {
            format!("{count} queued")
        };
        let preview = |text: &String| -> String {
            if text.is_empty() {
                "Message".into()
            } else {
                text.clone()
            }
        };
        let dy = if reduced { 0. } else { QUEUE_RISE * (1. - v) };
        let max = self.composer_max.get();
        let max_w = if max > 1. { px(max) } else { zpx(560.) };
        let first = queue.previews.first().map(preview).unwrap_or_default();
        Some(
            div()
                .id("queued-sends")
                .w_full()
                .flex()
                .justify_center()
                .when(!floating && dm_gutter.is_none(), |d| d.px_4())
                .when_some(dm_gutter, |d, gutter| d.px(gutter))
                // The ordinary composer owns its own 16pt inset; the DM's
                // shared dock inset sits above both the queue and composer.
                .mb(zpx(if floating || dm_gutter.is_some() { QUEUE_GAP } else { QUEUE_GAP - 16. }))
                .relative()
                .top(zpx(dy))
                .opacity(v)
                .child(
                    div()
                        .w_full()
                        .id("queued-sends-card")
                        .max_w(max_w)
                        .when(!floating, |d| {
                            d.rounded(zpx(10.))
                                .border_1()
                                .border_color(c(t.border))
                                .bg(c(t.surface))
                        })
                        .px(zpx(12.))
                        .py(zpx(7.))
                        .flex()
                        .flex_col()
                        .gap(zpx(3.))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(zpx(8.))
                                .child(
                                    div()
                                        .flex_none()
                                        .text_color(c(t.text_faint))
                                        .child(crate::icons::Icon::List.el(zpx(12.))),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .t_small()
                                        .text_color(c(t.text))
                                        .truncate()
                                        .child(first),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .t_caption()
                                        .text_color(c(t.text_faint))
                                        .child(label),
                                ),
                        )
                        .children(queue.previews.iter().take(shown).skip(1).map(|text| {
                            div()
                                .pl(zpx(20.))
                                .t_small()
                                .text_color(c(t.text_muted))
                                .truncate()
                                .child(preview(text))
                        }))
                        .children((hidden > 0 && count > 1).then(|| {
                            div()
                                .pl(zpx(20.))
                                .t_caption()
                                .text_color(c(t.text_faint))
                                .child(format!("+{hidden} more"))
                        })),
                )
                .when(moving, |d| {
                    d.child(
                        gpui::canvas(
                            |_, _, _| (),
                            |_, _, window, _| window.request_animation_frame(),
                        )
                        .absolute()
                        .size(px(0.)),
                    )
                })
                .into_any_element(),
        )
    }

    /// The turn's loader, standalone: only used while a running chat has no
    /// rows yet. Otherwise it renders inline as the turn's last line.
    pub(super) fn render_thinking(&mut self, t: Tokens, window: &mut Window) -> Option<impl IntoElement> {
        let now = std::time::Instant::now();
        let dm = self.active_bot().is_some();
        let running = self.active_status() == Some(ChatStatus::Running) || self.dev_live;
        if dm && !self.bot_loader_presence.mounted(now) {
            return None;
        }
        if !dm && !running {
            let reduced = self.reduced();
            let exit = self.empty_activity_tail.update(None, now, reduced, false, None)?;
            window.request_animation_frame();
            let paint = exit.paint(t, now, self.clock_epoch, reduced)?;
            return Some(
                div()
                    .absolute()
                    .inset_0()
                    .pt(HEADER_HEIGHT + zpx(24.))
                    .flex()
                    .justify_center()
                    .child(div().w_full().max_w(self.column_max()).px_4().mt(zpx(14.)).child(paint)),
            );
        }
        // On a fresh regular chat, wait for the engine's echo of the user's
        // first bubble so `Thinking` mounts once at its final spot beneath it
        // instead of flashing at the bottom or above the prompt.
        if !dm && self.transcript.items.is_empty() && !self.submitted_sends.is_empty() {
            return None;
        }
        let bot = if dm {
            self.loader_bot.clone()
        } else {
            self.active_run_bot()
                .map(|bot| BotLoader::Shared(self.bot_chat_theme(bot)))
        };
        let is_bot = bot.is_some();
        let (since, seed) = self.loader_seed;
        let reduced = self.reduced();
        let extra_bots = if !dm {
            self.waiting_run_bots()
                .into_iter()
                .skip(1)
                .map(|b| self.bot_chat_theme(&b))
                .collect()
        } else {
            Vec::new()
        };
        let look = if dm {
            Some(bot_loader_look(self.bot_loader_presence.look_at(now).opacity))
        } else if !is_bot {
            inline_loader_enter_look(since.elapsed(), reduced)
        } else {
            None
        };
        if !dm && look.is_some() {
            window.request_animation_frame();
        }
        let loader = InlineLoader {
            tokens: t,
            verbs: self.model_retries.verbs(self.loader_verbs),
            since,
            seed,
            reduced,
            look,
            bot,
            extra_bots,
        };
        if !is_bot {
            self.empty_activity_tail.update(Some(loader.current_verb(None)), now, reduced, false, None);
        }
        let body = loader.render(self.clock_epoch);
        let body = if is_bot && !dm {
            crate::motion::appear(
                div().w_full().child(body),
                ("bot-thinking-in", self.chat_gen as usize),
                crate::motion::BASE,
                5.,
                reduced,
            )
            .into_any_element()
        } else {
            body
        };
        // Same column as the transcript list; the loader brings the rows' `px_4`.
        // For regular chats with no rows yet, anchor at the transcript's top
        // origin (`HEADER_HEIGHT + 24px`) instead of pinning above the composer.
        if !dm {
            return Some(
                div()
                    .absolute()
                    .inset_0()
                    .pt(HEADER_HEIGHT + zpx(24.))
                    .flex()
                    .justify_center()
                    .child(div().w_full().max_w(self.column_max()).child(body)),
            );
        }
        Some(
            div()
                .flex_none()
                .pb(px(self.dock_h.get()))
                .flex()
                .justify_center()
                .child(div().w_full().max_w(self.column_max()).child(body)),
        )
    }

    /// The error toast: top center under the header. Drops in, leaves on
    /// its own after [`super::NOTICE_HOLD`] or on ×, lifting back up.
    fn render_notice(&mut self, t: Tokens, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let message = self.status_message.clone()?;
        let generation = self.notice_gen;
        let leaving = self.notice_leaving;
        if !leaving
            && self
                .notice_hold
                .as_ref()
                .is_none_or(|(g, _)| *g != generation)
        {
            let hold = cx.spawn(async move |this, cx| {
                cx.background_executor().timer(super::NOTICE_HOLD).await;
                let _ = this.update(cx, |this, cx| {
                    if this.notice_gen == generation {
                        this.dismiss_notice(cx);
                    }
                });
            });
            self.notice_hold = Some((generation, hold));
        }
        let danger = c(t.danger);
        let card = div()
            .id("status-message")
            .max_w(zpx(440.))
            .min_w_0()
            .pl(zpx(10.))
            .pr(zpx(6.))
            .py(zpx(6.))
            .floating_surface(t)
            .rounded(zpx(12.))
            .flex()
            .flex_row()
            .items_center()
            .gap(zpx(10.))
            .child(
                div()
                    .size(zpx(22.))
                    .flex_none()
                    .rounded_full()
                    .bg(danger.opacity(0.14))
                    .text_color(danger)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(Icon::Alert.el(zpx(12.))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .t_small()
                    .text_color(c(t.text))
                    .line_clamp(2)
                    .child(message),
            )
            .child(
                div()
                    .id("status-message-close")
                    .size(zpx(22.))
                    .flex_none()
                    .rounded(crate::style::r_sm())
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(c(t.text_faint))
                    .cursor_pointer()
                    .hover(|s| s.text_color(c(t.text)))
                    .hover_fade(c(t.hover), None)
                    .child(Icon::Close.sized(crate::icons::IconSize::Xs))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.dismiss_notice(cx))),
            );
        let card = crate::motion::notice(
            card,
            ElementId::Name(
                format!("notice-{}-{generation}", if leaving { "out" } else { "in" }).into(),
            ),
            leaving,
            self.reduced(),
        );
        Some(
            div()
                .absolute()
                .top(HEADER_HEIGHT + px(8.))
                .left_0()
                .right_0()
                .px_4()
                .flex()
                .justify_center()
                .child(card)
                .into_any_element(),
        )
    }

    fn render_chat_menu(&mut self, t: Tokens, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let chat_id = self.current_chat.clone()?;
        let open = self.show_chat_menu && self.renaming_chat.is_none();
        let leaving = self.menu_phase("chat-title-menu", open, cx)?;
        let anchor_pos = self
            .chat_menu_anchor
            .get()
            .map(|b| gpui::point(b.left(), b.bottom() + zpx(6.)));
        let (archive_id, delete_id) = (chat_id.clone(), chat_id);
        let items: Vec<gpui::AnyElement> = vec![
            super::menu_action("rename-chat-action", Icon::PenLine.el(zpx(14.)), false, t)
                .child("Rename")
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.show_chat_menu = false;
                    this.start_chat_title_rename(window, cx);
                }))
                .into_any_element(),
            super::menu_separator(t).into_any_element(),
            super::menu_action("archive-chat-action", Icon::Archive.el(zpx(14.)), false, t)
                .child("Archive chat")
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.show_chat_menu = false;
                    this.archive_chat(archive_id.clone(), cx);
                }))
                .into_any_element(),
            super::menu_action("delete-chat-action", Icon::Trash.el(zpx(14.)), true, t)
                .child("Delete chat")
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.show_chat_menu = false;
                    this.ask_delete_chats(vec![delete_id.clone()], cx);
                }))
                .into_any_element(),
        ];
        let dismiss = cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
            this.note_menu_dismissed("chat-title-menu");
            this.show_chat_menu = false;
            cx.notify();
        });
        Some(super::floating_menu_positioned(
            "chat-title-menu",
            t,
            180.,
            gpui::Anchor::TopLeft,
            anchor_pos,
            false,
            leaving,
            self.reduced(),
            dismiss,
            items,
        ))
    }
}

/// Queued-message card: how many previews it lists, how far it rises, and
/// the gap above the composer (design px).
const QUEUE_VISIBLE: usize = 3;
const QUEUE_RISE: f32 = 6.;
const QUEUE_GAP: f32 = 6.;

/// The queued card's presence. The engine empties the queue the moment it
/// takes the message, so the last non-empty queue is kept to draw the exit.
pub(super) struct QueueCard {
    fade: crate::hover_fade::Fade,
    last: keel_proto::rpc::QueuedSends,
}

impl QueueCard {
    pub(super) fn new() -> Self {
        Self {
            // In over BASE, out over FAST; ease_out_strong both ways.
            fade: crate::hover_fade::Fade::new_with(
                false,
                crate::motion::BASE,
                crate::motion::FAST,
                true,
            ),
            last: Default::default(),
        }
    }

    /// Drop it at once (chat switch): no exit across chats.
    pub(super) fn cut(&mut self) {
        *self = Self::new();
    }

    /// What to draw now, its eased 0..1 value, and whether it is still moving.
    /// `None` when it is hidden: idle chats do no work here.
    fn frame(
        &mut self,
        live: &keel_proto::rpc::QueuedSends,
        now: std::time::Instant,
        reduced: bool,
    ) -> Option<(keel_proto::rpc::QueuedSends, f32, bool)> {
        if live.count > 0 {
            if self.last != *live {
                self.last = live.clone();
            }
        } else if self.last.count == 0 {
            return None;
        }
        self.fade.set(live.count > 0, now, reduced);
        let (v, moving) = self.fade.value(now);
        if live.count == 0 && !moving && v <= 0.001 {
            self.last = Default::default();
            return None;
        }
        Some((self.last.clone(), v, moving))
    }
}

#[derive(Clone)]
pub(super) enum BotLoader {
    Direct(String),
    Shared(crate::transcript::BotChatTheme),
}

/// The running turn's loader line: a verb for what the agent is doing,
/// rotating every `VERB_SECS`, and the elapsed time.
#[derive(Clone)]
pub(super) struct InlineLoader {
    pub(super) tokens: Tokens,
    pub(super) verbs: &'static [&'static str],
    pub(super) since: std::time::Instant,
    pub(super) seed: usize,
    pub(super) reduced: bool,
    /// Mid entrance or exit (timestamp-driven); `None` at rest.
    pub(super) look: Option<crate::motion::RowLook>,
    pub(super) bot: Option<BotLoader>,
    /// Additional shared-chat bots waiting to reply in parallel (`@Scout @Folio`).
    pub(super) extra_bots: Vec<crate::transcript::BotChatTheme>,
}

fn dm_tool_activity(tool: &crate::markdown::ToolEntry) -> Option<String> {
    use crate::trace::StepKind;
    let label = super::one_line(&tool.label);
    if !label.is_empty() && !label.eq_ignore_ascii_case("working") {
        return Some(label);
    }
    let name = tool.name.rsplit("__").next().unwrap_or(&tool.name);
    let activity = match name {
        "model_preview" | "model_render" | "show_model" => "Rendering the 3D preview",
        "view_image" => "Checking the image",
        "frame_preview" => "Reviewing the frame",
        "show_images" => "Preparing the final image",
        "show_files" | "show_documents" => "Preparing the files",
        "write" | "edit" | "apply_patch" => "Editing files",
        "web_search" => "Searching the web",
        "run_tests" => "Running tests",
        "create_bot" => "Creating a teammate",
        _ => match crate::trace::step_kind(&tool.name, &tool.kind) {
            StepKind::Read => "Reading the project files",
            StepKind::Search => "Searching the project",
            StepKind::Sources => "Checking sources",
            StepKind::Think | StepKind::Other | StepKind::SwitchMode => return None,
            _ => tool_verbs(&tool.name, &tool.kind)[0],
        },
    };
    Some(activity.into())
}

// A completed action is evidence of progress, not a claim that the tool
// is still running. Never look back across a user message or error.
fn dm_progress(items: &[crate::transcript::TranscriptRowItem]) -> Option<String> {
    if let Some(label) = live_dm_activity(items) {
        return Some(label);
    }
    if first_bot_dm_reply_after_work(items).is_some() {
        return None;
    }
    for item in items.iter().rev().filter(|item| item.leaving.is_none()) {
        if item.role != "assistant" {
            break;
        }
        if let crate::markdown::TranscriptBlock::ToolGroup { tools, .. } = &item.block {
            for tool in tools.iter().rev().filter(|t| !t.is_receipt()) {
                if let Some(label) = dm_tool_activity(tool) {
                    match tool.state.as_str() {
                        "done" | "completed" => return Some(label.to_owned()),
                        "error" | "failed" => return Some(format!("Failed · {label}")),
                        _ => {}
                    }
                }
            }
        }
    }
    Some("Waiting for an update".into())
}

impl KeelWindow {
    pub(super) fn dm_progress_label(&self) -> Option<String> {
        if self.active_bot().is_none()
            || !(self.active_status() == Some(keel_proto::ChatStatus::Running) || self.dev_live)
        {
            return None;
        }
        if let Some(retry) = self.model_retries.label() {
            return Some(retry.to_owned());
        }
        let label = dm_progress(&self.transcript.items)?;
        // Reasoning is private and has no transcript row. Signal its presence
        // without copying any of its contents into the contact header.
        if label == "Waiting for an update" && !self.dev_live {
            let latest = self.msg_order.last().and_then(|id| self.messages.get(id))
                .filter(|entry| entry.role == "assistant")
                .and_then(|entry| entry.steps.last());
            return Some(match latest {
                Some(crate::turn::Step::Reasoning(_)) => "Thinking through the request",
                Some(crate::turn::Step::Text(_)) => "Composing a reply",
                _ => "Waiting for a response",
            }.into());
        }
        Some(label)
    }
}

/// Only the current turn can supply the activity under the contact name.
/// Prefer an agent's progress label. Never display arguments or output.
pub(super) fn live_dm_activity(items: &[crate::transcript::TranscriptRowItem]) -> Option<String> {
    use crate::markdown::TranscriptBlock;

    let mut fallback = None;
    for item in items.iter().rev().filter(|item| item.leaving.is_none()) {
        if item.role != "assistant" {
            break;
        }
        match &item.block {
            TranscriptBlock::ToolGroup { tools, .. } => {
                for tool in tools.iter().rev().filter(|t| t.is_live() && !t.is_receipt()) {
                    if let Some(label) = dm_tool_activity(tool) {
                        return Some(label);
                    }
                }
            }
            TranscriptBlock::Plan { live: true, entries, .. } => {
                fallback.get_or_insert_with(|| {
                    entries.iter()
                        .find(|e| matches!(e.status.as_str(), "running" | "in_progress" | "inProgress"))
                        .map(|e| super::one_line(&e.content))
                        .filter(|label| !label.is_empty())
                        .unwrap_or_else(|| "Planning".into())
                });
            }
            TranscriptBlock::Subagent { state, .. } if state == "running" => {
                return Some("Running a parallel check".into());
            }
            TranscriptBlock::SubagentGroup { counts, .. } if counts.running > 0 => {
                return Some("Running parallel checks".into());
            }
            _ => {}
        }
    }
    fallback
}

fn first_bot_dm_reply_after_work(items: &[crate::transcript::TranscriptRowItem]) -> Option<usize> {
    use crate::markdown::TranscriptBlock;

    let mut reply = None;
    for (ix, item) in items.iter().enumerate().rev() {
        if item.leaving.is_some() {
            continue;
        }
        if item.role == "user" {
            break;
        }
        if item.role != "assistant" {
            continue;
        }
        // Intermediate tool previews can appear while the agent is still
        // working. Only a delivered reply should take over the status slot.
        if crate::turn::is_dm_work_previews(item.block.id()) {
            continue;
        }
        if !crate::transcript::is_bot_hidden_trace_block(&item.block) {
            reply = Some(ix);
        } else if matches!(&item.block, TranscriptBlock::ToolGroup { tools, .. }
            if tools.iter().any(|tool| !tool.is_receipt()))
        {
            return reply;
        }
    }
    // Before tools start, we cannot tell an opening message from a text-only
    // answer. Keep the loader mounted rather than hiding and showing it again.
    None
}

fn bot_loader_look(progress: f32) -> crate::motion::RowLook {
    // Reserve the full row before revealing the dots. Fade them out before folding it.
    const SPACE: f32 = 0.36;
    let opacity = ((progress - SPACE) / (1. - SPACE)).clamp(0., 1.);
    crate::motion::RowLook {
        opacity,
        dy: 2. * (1. - opacity),
        height: (progress / SPACE).clamp(0., 1.),
    }
}

/// Regular `Thinking` entry: reserve the row height first so the 3×3 dots are
/// never sliced, then fade and rise smoothly into place (no 85% opacity pop).
fn inline_loader_enter_look(
    elapsed: std::time::Duration,
    reduced: bool,
) -> Option<crate::motion::RowLook> {
    const SPACE: f32 = 0.24;
    if reduced || elapsed >= crate::motion::ROW_ENTER {
        return None;
    }
    let raw = (elapsed.as_secs_f32() / crate::motion::ROW_ENTER.as_secs_f32()).clamp(0., 1.);
    let height = crate::motion::glide_curve((raw / SPACE).clamp(0., 1.));
    let opacity = crate::motion::ease_out_strong(((raw - SPACE) / (1. - SPACE)).clamp(0., 1.));
    Some(crate::motion::RowLook {
        opacity,
        dy: 4. * (1. - opacity),
        height,
    })
}

impl InlineLoader {
    pub(super) fn current_verb<'a>(&self, label: Option<&'a str>) -> &'a str {
        label.unwrap_or_else(|| {
            self.verbs[(self.seed + (self.since.elapsed().as_secs() / VERB_SECS) as usize)
                % self.verbs.len()]
        })
    }

    pub(super) fn render(self, clock_epoch: std::time::Instant) -> gpui::AnyElement {
        self.render_with_label(clock_epoch, None)
    }

    pub(super) fn render_with_label(
        self,
        clock_epoch: std::time::Instant,
        label: Option<&str>,
    ) -> gpui::AnyElement {
        self.render_in(clock_epoch, label, true)
    }

    pub(super) fn render_compact(
        self,
        clock_epoch: std::time::Instant,
        label: Option<&str>,
    ) -> gpui::AnyElement {
        self.render_in(clock_epoch, label, false)
    }

    fn render_in(
        self,
        clock_epoch: std::time::Instant,
        label: Option<&str>,
        transcript_insets: bool,
    ) -> gpui::AnyElement {
        let t = self.tokens;
        if let Some(bot) = self.bot {
            let bubble = |sender, activity: Option<&str>| {
                crate::teammate_avatar::render_bot_typing_loader(
                    sender, activity, clock_epoch, t, self.reduced, self.look,
                )
            };
            let first = match &bot {
                BotLoader::Direct(_) => return bubble(None, None),
                BotLoader::Shared(sender) => bubble(Some(sender), None),
            };
            if self.extra_bots.is_empty() {
                return first;
            }
            return div()
                .w_full()
                .flex()
                .flex_col()
                .gap_2()
                .child(first)
                .children(self.extra_bots.iter().map(|bot| bubble(Some(bot), None)))
                .into_any_element();
        }
        // Waiting and fallback activity use the same relay phase as the trace.
        let verb = self.current_verb(label);
        // `px_4`: the transcript rows' inset (`render_row`), so the grid's
        // left edge is the assistant text's left edge.
        let look = self.look.unwrap_or(crate::motion::RowLook {
            opacity: 1.,
            dy: 0.,
            height: 1.,
        });
        div()
            .w_full()
            .flex_none()
            .overflow_hidden()
            .h(zpx(crate::trace_view::LINE_H * look.height))
            .when(transcript_insets, |d| d.mt(zpx(14. * look.height)).px_4())
            .child(
                crate::trace_view::live_status_chrome(
                    verb,
                    None,
                    t,
                    self.reduced,
                    clock_epoch,
                    self.since,
                    "inline-relay",
                )
                .relative()
                .top(zpx(look.dy))
                .opacity(look.opacity),
            )
            .into_any_element()
    }
}

pub(super) fn format_compact_tokens(n: u64) -> String {
    if n < 1_000 {
        format!("{n}")
    } else if n < 1_000_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else {
        format!("{:.2}M", n as f64 / 1_000_000.0)
    }
}

/// Subtle slash separating workspace context from the chat title.
fn render_breadcrumb_chevron(t: Tokens) -> impl IntoElement {
    div()
        .flex_none()
        .px(zpx(6.))
        .flex()
        .items_center()
        .justify_center()
        .text_size(zpx(12.))
        .text_color(c(t.text_faint).opacity(0.6))
        .child("/")
}

#[cfg(test)]
mod tests {
    use super::{bot_loader_look, first_bot_dm_reply_after_work, tool_verbs};

    #[test]
    fn shared_layout_respects_the_actual_chat_width_and_zoom() {
        use super::dm_shared_drawer_width as drawer;
        assert_eq!(drawer(639., 1.), None);
        assert_eq!(drawer(739., 1.), None);
        assert_eq!(drawer(740., 1.), Some(300.));
        assert_eq!(drawer(1300., 1.), Some(376.));
        assert_eq!(drawer(900., 1.25), None);
        assert_eq!(drawer(925., 1.25), Some(375.));
        for width in [740., 820., 940., 1800.] {
            assert!(width - drawer(width, 1.).unwrap() >= 440.);
        }
    }

    #[test]
    fn shared_drawer_can_reverse_without_a_jump_and_keyboard_settles() {
        use super::DmSharedMotion;
        use std::time::{Duration, Instant};
        let start = Instant::now();
        let halfway = start + Duration::from_millis(90);
        let mut motion = DmSharedMotion::settled("room-a".into(), false);
        motion.retarget(true, start, false);
        motion.advance(halfway);
        let rising = motion.amount;
        assert!(rising > 0. && rising < 1.);
        motion.retarget(false, halfway, false);
        assert_eq!(motion.amount, rising);
        motion.advance(halfway + Duration::from_millis(30));
        assert!(motion.amount > 0. && motion.amount < rising);
        motion.retarget(true, halfway, true);
        assert_eq!(motion.amount, 1.);
        assert!(motion.flight.is_none());
        motion.retarget(false, halfway, true);
        assert_eq!(motion.amount, 0.);
        assert!(motion.flight.is_none());
    }

    #[test]
    fn teammate_message_rail_uses_actual_available_pane_and_zoom() {
        for (pane, zoom, gutter, content) in [
            (500., 1., 16., 468.),
            (420., 1., 16., 388.),
            (419., 1., 12., 395.),
            (320., 1., 12., 296.),
            (500., 1.25, 15., 470.),
            (525., 1.25, 20., 485.),
            (1400., 1., 16., 1008.),
        ] {
            let rail = super::teammate_message_rail_for(pane, 1040., zoom);
            assert_eq!((f32::from(rail.gutter), f32::from(rail.content_w)), (gutter, content));
        }
    }

    #[test]
    fn image_toolbar_tracks_the_fitted_bottom_edge() {
        use super::image_toolbar_bottom;
        use gpui::px;

        let bottom = |stage, image_bottom| {
            image_toolbar_bottom(px(stage), px(image_bottom), px(36.), px(12.))
        };
        assert_eq!(bottom(600., 480.), px(132.)); // Letterboxed landscape.
        assert_eq!(bottom(600., 600.), px(12.)); // Height-filling portrait.
        assert_eq!(bottom(40., 20.), px(4.)); // Keep the entire toolbar visible.
    }

    #[test]
    fn dm_activity_tracks_only_live_work_in_this_turn() {
        use super::live_dm_activity;
        use crate::markdown::{ToolEntry, TranscriptBlock};
        use crate::transcript::TranscriptRowItem;

        let work = |name: &str, state: &str, label: &str| {
            TranscriptRowItem::new(
                "turn",
                "assistant",
                TranscriptBlock::ToolGroup {
                    id: name.into(),
                    tools: vec![ToolEntry {
                        name: name.into(),
                        state: state.into(),
                        label: label.into(),
                        detail: "/private/arguments".into(),
                        output_tail: "raw output".into(),
                        ..Default::default()
                    }],
                    expanded: false,
                    overrides: vec![],
                },
            )
        };
        for state in ["done", "cancelled", "error", "stopped"] {
            assert_eq!(live_dm_activity(&[work("read", state, "")]), None);
        }
        assert_eq!(live_dm_activity(&[work("unknown", "running", "")]), None);
        let mut completed = work("view_image", "done", "Working");
        assert_eq!(
            super::dm_progress(&[completed.clone()]).as_deref(),
            Some("Checking the image")
        );
        let drafting = work("", "running", "Drafting the SVG");
        assert_eq!(super::dm_progress(&[completed.clone(), drafting]).as_deref(), Some("Drafting the SVG"));
        completed.role = "user".into();
        assert_eq!(super::dm_progress(&[completed]).as_deref(), Some("Waiting for an update"));
        let mut rows = vec![work("read", "running", "")];
        assert_eq!(live_dm_activity(&rows).as_deref(), Some("Reading the project files"));
        rows.push(work("bash", "running", "Running\ntests…"));
        assert_eq!(live_dm_activity(&rows).as_deref(), Some("Running tests"));
        rows.push(work("keel__model_preview", "in_progress", ""));
        assert_eq!(live_dm_activity(&rows).as_deref(), Some("Rendering the 3D preview"));
        rows[2].leaving = Some(std::time::Instant::now());
        assert_eq!(live_dm_activity(&rows).as_deref(), Some("Running tests"));
        let mut plan = work("plan", "running", "");
        plan.block = TranscriptBlock::Plan {
            id: "plan".into(),
            entries: vec![crate::trace::PlanItem {
                content: "Checking the output".into(),
                status: "in_progress".into(),
                priority: None,
            }],
            live: true,
            expanded: None,
        };
        rows.push(plan);
        assert_eq!(live_dm_activity(&rows).as_deref(), Some("Running tests"));
        let plan = rows.pop().unwrap();
        assert_eq!(live_dm_activity(&[plan]).as_deref(), Some("Checking the output"));
        rows[1].role = "user".into();
        assert_eq!(live_dm_activity(&rows), None);
        rows[1].role = "error".into();
        assert_eq!(live_dm_activity(&rows), None);
    }

    #[test]
    fn bot_handoff_uses_first_visible_reply_after_the_latest_work() {
        use crate::{
            markdown::{ToolEntry, TranscriptBlock},
            transcript::TranscriptRowItem,
        };
        let row = |id: &str, role: &str, trace: bool, leaving: bool| {
            let born = std::time::Instant::now();
            {
                let mut row = TranscriptRowItem::new(
                    id,
                    role,
                    if trace {
                        TranscriptBlock::TurnSummary {
                            id: id.to_owned(),
                            label: "Thinking".into(),
                            failed: false,
                            expanded: false,
                            live: true,
                        }
                    } else {
                        TranscriptBlock::UserMessage {
                            id: id.to_owned(),
                            text: "Example".into(),
                            blocks: vec![],
                        }
                    },
                );
                row.born = born;
                row.leaving = leaving.then_some(born);
                row
            }
        };
        let mut items = vec![
            row("old", "assistant", false, false),
            row("prompt", "user", false, false),
            row("old-interim", "assistant", false, true),
            row("thinking", "assistant", true, false),
        ];
        assert_eq!(first_bot_dm_reply_after_work(&items), None);
        items.push(row("opening", "assistant", false, false));
        assert_eq!(first_bot_dm_reply_after_work(&items), None);

        let mut work = row("search", "assistant", true, false);
        work.block = TranscriptBlock::ToolGroup {
            id: "search".into(),
            tools: vec![ToolEntry {
                name: "web_search".into(),
                state: "running".into(),
                ..Default::default()
            }],
            expanded: false,
            overrides: Vec::new(),
        };
        items.push(work);
        // The opening text remains in the transcript, but is not the reply
        // that takes over the loader during or immediately after the search.
        assert_eq!(first_bot_dm_reply_after_work(&items), None);
        let TranscriptBlock::ToolGroup { tools, .. } = &mut items[5].block else {
            unreachable!();
        };
        tools[0].state = "done".into();
        let mut preview = row("preview", "assistant", false, false);
        preview.block = TranscriptBlock::Shots {
            id: "turn#tools-dm-previews".into(),
            paths: vec!["draft.png".into()],
        };
        items.push(preview);
        assert_eq!(first_bot_dm_reply_after_work(&items), None);

        items.extend([
            row("answer", "assistant", false, false),
            row("more", "assistant", false, false),
        ]);
        assert_eq!(first_bot_dm_reply_after_work(&items), Some(7));
        items.push(row("next", "user", false, false));
        assert_eq!(first_bot_dm_reply_after_work(&items), None);
    }

    #[test]
    fn bot_loader_never_draws_partially_clipped_dots() {
        assert_eq!(bot_loader_look(0.).height, 0.);
        for step in 0..=100 {
            let look = bot_loader_look(step as f32 / 100.);
            if look.opacity > 0. {
                assert_eq!(look.height, 1.);
            }
        }
        assert_eq!(bot_loader_look(1.).opacity, 1.);
        assert_eq!(bot_loader_look(1.).dy, 0.);
    }

    #[test]
    fn inline_loader_enter_reserves_space_before_fading_in() {
        use std::time::Duration;
        let first = super::inline_loader_enter_look(Duration::ZERO, false).unwrap();
        assert_eq!((first.height, first.opacity, first.dy), (0., 0., 4.));
        for ms in 0..220 {
            let look = super::inline_loader_enter_look(Duration::from_millis(ms), false).unwrap();
            if look.opacity > 0. {
                assert!((look.height - 1.).abs() < 1e-4, "dots must not clip at {ms}ms");
            }
        }
        let mid = super::inline_loader_enter_look(Duration::from_millis(100), false).unwrap();
        assert!(mid.opacity > 0.5 && mid.opacity < 0.9);
        assert!(mid.dy > 0. && mid.dy < 4.);
        assert!(super::inline_loader_enter_look(Duration::from_millis(220), false).is_none());
        assert!(super::inline_loader_enter_look(Duration::ZERO, true).is_none());
    }

    #[test]
    fn queue_card_rises_in_and_keeps_its_content_through_the_exit() {
        use keel_proto::rpc::QueuedSends;
        let t0 = std::time::Instant::now();
        let mut card = super::QueueCard::new();
        let empty = QueuedSends::default();
        assert!(
            card.frame(&empty, t0, false).is_none(),
            "idle draws nothing"
        );

        let one = QueuedSends {
            count: 1,
            previews: vec!["nice".into()],
        };
        let (_, v, moving) = card.frame(&one, t0, false).unwrap();
        assert!(v < 0.05 && moving, "enters from zero");
        let t1 = t0 + crate::motion::BASE + std::time::Duration::from_millis(5);
        let (_, v, moving) = card.frame(&one, t1, false).unwrap();
        assert!((v - 1.).abs() < 1e-6 && !moving, "settles at one");

        // The engine empties the queue: the last content is still drawn.
        let (kept, v, moving) = card.frame(&empty, t1, false).unwrap();
        assert_eq!(kept.previews, vec!["nice".to_string()]);
        assert!(v > 0.9 && moving, "exit starts from where it was");
        let t2 = t1 + crate::motion::FAST + std::time::Duration::from_millis(5);
        assert!(card.frame(&empty, t2, false).is_none(), "gone after FAST");
        assert!(card.frame(&empty, t2, false).is_none(), "and stays gone");
    }

    #[test]
    fn queue_card_reduced_motion_cuts_both_ways() {
        use keel_proto::rpc::QueuedSends;
        let t0 = std::time::Instant::now();
        let mut card = super::QueueCard::new();
        let one = QueuedSends {
            count: 1,
            previews: vec!["a".into()],
        };
        let (_, v, moving) = card.frame(&one, t0, true).unwrap();
        assert_eq!((v, moving), (1., false));
        assert!(card.frame(&QueuedSends::default(), t0, true).is_none());
    }

    #[test]
    fn memory_loader_names_the_action() {
        assert_eq!(tool_verbs("memory_read", ""), &["Reading memory"]);
        assert_eq!(tool_verbs("memory_write", "memory"), &["Writing memory"]);
    }
}
