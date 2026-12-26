//! Composer dock: text area, picker chips, primary Send / Queue / Stop.

mod mention_menu;
mod suggestion_flow;

use crate::view::tooltip::TooltipExt;
use crate::hover_fade::{HoverFadeExt, reveal_on_hover};
use crate::style::zpx;
use gpui::{AnyElement, ClickEvent, Context, IntoElement, div, prelude::*, px};
use keel_proto::{ChatStatus, PermissionMode};
use keel_theme::Tokens;

use super::{KeelWindow, Tip, floating_menu_at, menu_item, menu_label, menu_separator};
use crate::composer::{PrimaryButtonAction, compute_button_action};
use crate::icons::Icon;
use crate::style::{KeelStyled, c};
use suggestion_flow::{SuggestionBadge, SuggestionFlow};

fn subagent_pill_tip(active: usize, running: usize) -> String {
    match (running, active.saturating_sub(running)) {
        (0, 0) => "View subagents".into(),
        (0, _) => "Waiting for input".into(),
        (_, 0) => "View running subagents".into(),
        (_, waiting) => format!("{running} running · {waiting} waiting for input"),
    }
}

// Match the transcript wave without restarting when the pill count changes.
fn subagent_node_opacities(elapsed: std::time::Duration) -> [f32; 3] {
    let phase = (elapsed.as_secs_f64() / crate::motion::DOT_GRID_PERIOD.as_secs_f64()).fract() as f32;
    [0., 1. / 3., 2. / 3.].map(|offset| {
        let wave = ((phase - offset) * std::f32::consts::TAU).cos();
        (0.5 + 0.5 * wave).powi(2)
    })
}

fn subagent_indicator_content(
    label: String,
    t: Tokens,
    running: bool,
    reduced: bool,
    clock_epoch: std::time::Instant,
    turn_epoch: std::time::Instant,
) -> AnyElement {
    use gpui::AnimationExt as _;

    let size = zpx(13.);
    let row = div().flex().items_center().gap_1p5();
    if !running || reduced {
        let icon = if running { Icon::NetworkActive } else { Icon::Network };
        return row.child(icon.el(size)).child(label).into_any_element();
    }

    // One frame request drives both the network pulse and the transcript shimmer.
    row.with_animation(
        "subagent-network",
        gpui::Animation::new(crate::motion::DOT_GRID_PERIOD).repeat(),
        move |row, _| {
            let now = std::time::Instant::now();
            let levels = subagent_node_opacities(now.saturating_duration_since(clock_epoch));
            // Overlay only the nodes in network-active.svg's 24-unit viewBox.
            let unit = size / 24.;
            let nodes = [(8.5, 1.5), (1.5, 15.5), (15.5, 15.5)];
            let mark = div()
                .relative()
                .flex_none()
                .size(size)
                .child(Icon::NetworkActive.el(size))
                .children(nodes.into_iter().zip(levels).map(|((x, y), level)| {
                    div()
                        .absolute()
                        .left(unit * x)
                        .top(unit * y)
                        .size(unit * 7.)
                        .rounded(unit * 1.7)
                        .bg(c(t.text).opacity(level))
                }));
            row.child(mark).child(crate::trace_view::live_activity_word_with_strength(
                &label,
                now.saturating_duration_since(turn_epoch),
                c(t.text_muted),
                c(t.text),
                false,
                0.68,
            ))
        },
    )
    .into_any_element()
}

// Preparing and ready images occupy the identical tile without a layout jump.
fn image_tile(t: Tokens) -> gpui::Div {
    div().relative().flex_none().size(zpx(56.))
        .rounded(crate::style::r_md()).overflow_hidden()
        .border_1().border_color(c(t.border))
}

fn image_loading_face(
    t: Tokens,
    preview: Option<std::sync::Arc<gpui::RenderImage>>,
    reduced: bool,
    announce: bool,
    started: std::time::Instant,
) -> gpui::Div {
    use gpui::AnimationExt as _;
    let spinner = Icon::Spinner.el(zpx(16.));
    // Match the loader phase through the handoff, even as its overlay
    // acquires the one-shot fade wrapper.
    let spinner = if reduced {
        spinner.into_any_element()
    } else if announce {
        spinner
            .with_animation("attach-spinner", gpui::Animation::new(crate::motion::SPIN).repeat(), move |icon, _| {
                let phase = (started.elapsed().as_secs_f32() / crate::motion::SPIN.as_secs_f32()).fract();
                icon.with_transformation(gpui::Transformation::rotate(gpui::percentage(phase)))
            })
            .into_any_element()
    } else {
        let phase = (started.elapsed().as_secs_f32() / crate::motion::SPIN.as_secs_f32()).fract();
        spinner.with_transformation(gpui::Transformation::rotate(gpui::percentage(phase))).into_any_element()
    };
    div().absolute().inset_0()
        .bg(gpui::linear_gradient(
            142.,
            gpui::linear_color_stop(c(mix_rgba(t.surface, t.text, 0.18)), 0.),
            gpui::linear_color_stop(c(mix_rgba(t.surface, t.text, 0.04)), 1.),
        ))
        .children(preview.map(|preview| {
            gpui::img(preview).absolute().inset_0().size_full().object_fit(gpui::ObjectFit::Cover)
        }))
        .child(
            div().id("image-preparation-status")
                .when(announce, |status| status.role(gpui::Role::Status).aria_label("Preparing image"))
                .absolute().inset_0().flex().items_center().justify_center()
                .bg(gpui::rgba(0x16161645)).text_color(gpui::rgb(0xFFFFFF))
                .child(spinner),
        )
}

/// Send button disc, icon ink, and opacity. Quiet recessed disc while disabled
/// so an empty button never competes with the composer; crisp ink when ready.
pub(super) fn send_look(enabled: bool, t: Tokens) -> (gpui::Hsla, gpui::Hsla, f32) {
    if enabled {
        return (c(t.text), c(t.text_on_accent), 1.);
    }
    if t == Tokens::dark() {
        (c(0x24242AFF), c(0x6A6A76FF), 1.)
    } else if t == Tokens::light() {
        (c(0xE6E4DFFF), c(0x8A8680FF), 1.)
    } else {
        (c(t.surface), c(t.text_faint), 1.)
    }
}

pub(super) fn composer_frame(
    panel: gpui::Stateful<gpui::Div>,
    t: Tokens,
) -> gpui::Stateful<gpui::Div> {
    panel
        .rounded(zpx(14.))
        .bg(c(t.input))
        .border_1()
        .border_color(c(t.border))
        .flex()
        .flex_col()
}

pub(super) fn docked_composer_body(
    _t: Tokens,
    pending_images: impl IntoIterator<Item = AnyElement>,
    input: impl IntoElement,
    controls: impl IntoElement,
) -> gpui::Div {
    div()
        .w_full()
        .px_3()
        .pt_2p5()
        .pb_2()
        .flex()
        .flex_col()
        .gap_1p5()
        .children(pending_images)
        .child(
            div()
                .w_full()
                .px(zpx(2.))
                .min_h(zpx(28.))
                .flex()
                .items_center()
                .child(div().flex_1().min_w_0().child(input)),
        )
        .child(controls)
}

/// The disabled send button's opacity.
const SEND_DISABLED: f32 = 0.45;

/// Which picker menu is open. At most one. Model carries harness and
/// effort too: one chip in the composer, one menu.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Picker {
    Model,
    Branch,
    Folder,
    Repo,
}

impl Picker {
    /// This picker's slot in the composer's per-chip chevron animation state.
    fn slot(self) -> usize {
        match self {
            Picker::Model => 0,
            Picker::Branch => 1,
            Picker::Folder => 2,
            Picker::Repo => 3,
        }
    }

    pub(super) fn menu_id(self) -> &'static str {
        match self {
            Picker::Model => "model-picker-panel",
            Picker::Branch => "branch-picker-panel",
            Picker::Folder => "folder-picker-panel",
            Picker::Repo => "repo-picker-panel",
        }
    }

    /// Every picker opens on its search box, focused.
    fn searchable(self) -> bool {
        true
    }

    fn search_placeholder(self) -> &'static str {
        match self {
            Picker::Folder => "Search folders",
            Picker::Branch => "Search branches",
            Picker::Repo => "Search issue repos",
            Picker::Model => "Search models",
        }
    }
}

impl KeelWindow {
    pub(super) fn open_picker(&self) -> Option<Picker> {
        self.composer_picker
    }

    pub(super) fn model_picker_is_open(&self) -> bool {
        self.composer_picker == Some(Picker::Model)
    }

    fn close_permission_menu(&mut self, cx: &mut Context<Self>) {
        self.show_permission_menu = false;
        cx.notify();
    }

    /// Which chip is showing its menu, in `Picker::slot` order.
    fn picker_chevrons(&self) -> [bool; 4] {
        std::array::from_fn(|slot| self.composer_picker.is_some_and(|p| p.slot() == slot))
    }

    pub(super) fn set_picker(&mut self, picker: Option<Picker>, cx: &mut Context<Self>) {
        if picker == Some(Picker::Model) && self.current_chat.is_some()
            && !self.selected_harness_supports_models() && !self.can_open_external_models()
        {
            return;
        }
        let was = self.picker_chevrons();
        self.projects.close_scope();
        // Opening a picker leaves the create sheet behind, except when the
        // folder picker is already up and the sheet is what it is showing.
        let opening_folder = picker == Some(Picker::Folder) && self.composer_picker != picker;
        if picker != Some(Picker::Folder) || opening_folder {
            self.projects.close_sheet();
        }
        self.show_permission_menu = false;
        let opening_model = picker == Some(Picker::Model) && self.composer_picker != picker;
        if opening_model {
            self.model_menu_opened();
        }
        self.composer_picker = picker;
        match picker {
            Some(Picker::Model) => {
                if self.current_chat.is_none() || self.active_bot().is_some() || !self.selected_harness_is_external() {
                    let native = self.model_menu_native_harness();
                    if !native.is_empty() {
                        self.ensure_models(native, cx);
                    }
                }
                if opening_model {
                    self.open_current_external_models(cx);
                }
            }
            Some(Picker::Branch) => self.load_branches(cx),
            Some(Picker::Repo) => self.load_issue_repos(cx),
            _ => {}
        }
        // Only the chip that changed flips; the others hold their angle.
        let now = self.picker_chevrons();
        for (n, (was, now)) in self
            .picker_chevron_gen
            .iter_mut()
            .zip(was.into_iter().zip(now))
        {
            if was != now {
                *n += 1;
            }
        }
        cx.notify();
    }

    /// Toggle `picker`; opening, a searchable one starts on a fresh,
    /// focused search.
    pub(super) fn open_picker_with_search(
        &mut self,
        picker: Picker,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_picker(picker, cx);
        if picker.searchable() && self.open_picker() == Some(picker) {
            self.picker_query.clear();
            self.picker_filter_task = None;
            let placeholder = picker.search_placeholder().to_string();
            self.picker_filter.update(cx, |s, cx| {
                s.set_value("", window, cx);
                s.set_placeholder(placeholder, window, cx);
                s.focus(window, cx);
            });
        }
    }

    fn toggle_picker(&mut self, picker: Picker, cx: &mut Context<Self>) {
        if self.menu_just_dismissed(picker.menu_id()) {
            return;
        }
        let next = (self.open_picker() != Some(picker)).then_some(picker);
        self.set_picker(next, cx);
    }

    /// Apply a picker menu's search a beat after typing stops, so each
    /// keystroke doesn't reshuffle the list.
    pub(super) fn debounce_picker_query(&mut self, cx: &mut Context<Self>) {
        self.picker_filter_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PICKER_SEARCH_DELAY).await;
            let _ = this.update(cx, |this, cx| {
                let query = this.picker_filter.read(cx).value().trim().to_lowercase();
                if query != this.picker_query {
                    this.picker_query = query;
                    cx.notify();
                }
            });
        }));
    }

    /// Fetch the new-chat folder's branches. The checked-out one becomes the
    /// selection unless the user picked one; an answer for an older fetch or
    /// another folder is dropped. A folder seen before shows its cached
    /// branches right away (same frame); otherwise HEAD alone is asked for
    /// first, so the label lands before the full listing.
    fn load_branches(&mut self, cx: &mut Context<Self>) {
        let Some(space) = self
            .state
            .target_space_for_new_session()
            .filter(|s| !self.state.is_scratch_space(s))
        else {
            self.state.clear_branches_for_no_project();
            return;
        };
        let Some(client) = self.client.clone() else {
            return;
        };
        let path = space.path;
        if self.state.branch_folder.as_deref() != Some(path.as_str()) {
            if self.state.branch_folder.is_some() {
                self.state.reset_branch_for_folder();
            }
            self.state.branch_folder = Some(path.clone());
        }
        self.branch_fetch_gen += 1;
        let generation = self.branch_fetch_gen;
        let cached = self.branch_cache.get(&path).cloned();
        self.branches_loading = cached.is_none();
        if let Some(info) = cached {
            self.state
                .apply_branches(&path, info.branches, info.current, info.detached);
        } else {
            let (client, path) = (client.clone(), path.clone());
            cx.spawn(async move |this, cx| {
                let info = client.branch_head_info(&path).await;
                let _ = this.update(cx, |this, cx| {
                    // Only fills the wait: the full listing may already be in.
                    if this.branch_fetch_gen != generation || !this.state.branch_pending {
                        return;
                    }
                    if let Ok(info) = info {
                        this.state.apply_branches(
                            &path,
                            info.branches,
                            info.current,
                            info.detached,
                        );
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        cx.spawn(async move |this, cx| {
            let info = client.list_branches_info(&path).await;
            let _ = this.update(cx, |this, cx| {
                let info = match info {
                    Ok(info) => info,
                    // Not a repo (or no git): nothing to pick.
                    Err(err) => {
                        tracing::debug!("list_branches {path}: {err}");
                        keel_rpc::BranchInfo::default()
                    }
                };
                this.branch_cache.insert(path.clone(), info.clone());
                if this.branch_fetch_gen != generation {
                    return;
                }
                this.branches_loading = false;
                // Same label as the cached one: no roll (the label dedupes).
                this.state
                    .apply_branches(&path, info.branches, info.current, info.detached);
                cx.notify();
            });
        })
        .detach();
    }

    /// Warm the branch cache for folders about to be picked (the folder
    /// menu's visible rows). Each folder once; fetches run off the UI thread.
    fn prefetch_branches(&mut self, paths: Vec<String>, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        for path in paths {
            if self.branch_cache.contains_key(&path)
                || !self.branch_prefetching.insert(path.clone())
            {
                continue;
            }
            let client = client.clone();
            cx.spawn(async move |this, cx| {
                let info = client.list_branches_info(&path).await.unwrap_or_default();
                let _ = this.update(cx, |this, _| {
                    this.branch_prefetching.remove(&path);
                    this.branch_cache.entry(path).or_insert(info);
                });
            })
            .detach();
        }
    }

    /// On the hero: fetch branches once per showing and whenever the target
    /// folder changes (a folder change also drops the user's pick).
    fn ensure_branches(&mut self, cx: &mut Context<Self>) {
        let Some(space) = self
            .state
            .target_space_for_new_session()
            .filter(|s| !self.state.is_scratch_space(s))
        else {
            self.state.clear_branches_for_no_project();
            return;
        };
        let same_folder = self.state.branch_folder.as_deref() == Some(space.path.as_str());
        if same_folder && self.branches_fresh {
            return;
        }
        if !same_folder && self.state.branch_folder.is_some() {
            self.state.reset_branch_for_folder();
            self.create_error = None;
        }
        self.branches_fresh = true;
        self.load_branches(cx);
    }

    pub(super) fn model_setup_needed(&self) -> bool {
        !self.demo_model_loader
            && self.selected_harness == "keel"
            && self
                .models
                .get(&self.selected_harness)
                .is_some_and(|list| list.models.is_empty())
    }

    fn can_choose_external_agent_here(&self) -> bool {
        (self.current_chat.is_none() || self.active_bot().is_some()) && self.harnesses.iter().any(|h| {
            h.external && h.installed && crate::composer::external_agent_setup(&h.id).is_some()
        })
    }

    pub(super) fn open_model_accounts(&mut self, cx: &mut Context<Self>) {
        self.set_picker(None, cx);
        self.open_settings(cx);
        self.select_settings_tab(super::settings::SettingsTab::Accounts, cx);
    }

    fn model_effort_chip(
        &mut self,
        id: &'static str,
        cap: Option<f32>,
        t: Tokens,
        window: &gpui::Window,
        cx: &mut Context<Self>,
    ) -> (gpui::Div, Option<AnyElement>) {
        let external = self.selected_harness_is_external();
        let missing = self.selected_harness_missing();
        let interactive = self.current_chat.is_none()
            || self.selected_harness_supports_models() || self.can_open_external_models() || missing;
        let open = interactive && self.open_picker() == Some(Picker::Model);
        let menu = self.model_menu_presence(open, window).map(|leaving| {
            self.render_picker_menu(Picker::Model, leaving.then_some(0), true, t, cx)
        });
        let (roll_id, effort_roll_id) = if id == "bot-model-picker-btn" {
            ("bot-model-chip-roll", "bot-effort-chip-roll")
        } else {
            ("model-chip-roll", "effort-chip-roll")
        };
        let setup = self.model_setup_needed();
        let offer_agent = setup && self.can_choose_external_agent_here();
        let label = if external {
            let label = self.external_model_label();
            let color = c(if missing { t.warning } else { t.text });
            div()
                .flex()
                .items_center()
                .gap(zpx(4.))
                .min_w_0()
                .when_some(cap, |d, cap| d.max_w(px(cap)))
                .text_color(color)
                .child(Icon::harness(&self.selected_harness).el(zpx(13.)).text_color(color))
                .child(div().min_w_0().truncate().child(label))
                .into_any_element()
        } else if setup {
            div()
                .whitespace_nowrap()
                .child(if offer_agent { "Choose agent" } else { "Connect provider" })
                .into_any_element()
        } else {
            self.model_roll_label(roll_id, window, cap, t)
        };
        let effort = if external {
            self.external_effort_label()
        } else {
            (!setup && self.model_has_effort(&self.selected_model))
                .then(|| effort_label(&self.selected_effort))
        }
        .map(|label| self.effort_roll_label(effort_roll_id, label, window, t));
        let bounds = self.model_chip_bounds.clone();
        let chip = div()
            .relative()
            .flex_none()
            .child(
                gpui::canvas(move |b, _, _| bounds.set(Some(b)), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
            .child(
                div()
                    .id(id)
                    .h(zpx(26.))
                    .px(zpx(7.))
                    .flex()
                    .items_center()
                    .gap(zpx(4.))
                    .rounded(crate::style::r_md())
                    .t_small()
                    .when(interactive, |d| {
                        d.cursor_pointer()
                            .when(open, |d| d.bg(c(t.selected)))
                            .hover_fade(c(t.hover), None)
                            .active(|d| d.bg(c(t.selected)))
                    })
                    .when((external || offer_agent) && interactive, |d| {
                        d.role(gpui::Role::Button)
                            .aria_label(if missing { "Set up external agent" } else { "Choose model" })
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(move |s| s.shadow(super::controls::settings_focus_outline(t)))
                    })
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(c(t.text))
                            .child(label),
                    )
                    .when_some(effort, |d, effort| {
                        d.child(
                            div()
                                .flex_none()
                                .size(zpx(2.5))
                                .mx(zpx(1.5))
                                .rounded_full()
                                .bg(c(t.text_faint).opacity(0.55)),
                        )
                        .child(effort)
                    })
                    .when(interactive, |d| d.on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        if (this.model_setup_needed() && !this.can_choose_external_agent_here())
                            || (this.current_chat.is_some() && this.active_bot().is_none() && this.selected_harness_missing())
                        {
                            this.open_model_accounts(cx);
                        } else {
                            this.open_picker_with_search(Picker::Model, window, cx);
                        }
                    }))),
            );
        (chip, menu)
    }

    /// The composer. On the new-chat screen (`hero`) the input sits above its
    /// controls, with folder, branch and machine above the panel; in a chat it
    /// is one row: attach, input, model, send.
    /// Dedicated messaging-app composer for Bot 1:1 DMs:
    /// no autocomplete suggestions, a permission picker for external agents,
    /// no `/` skill calls, and no `@` file referencing.
    pub(super) fn render_bot_composer(
        &mut self,
        bot: &keel_proto::bots::Bot,
        t: Tokens,
        window: &gpui::Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        self.branches_fresh = false;
        let running = self.active_status() == Some(ChatStatus::Running);
        let text = self.composer.read(cx).value().to_string();
        let has_content = !text.trim().is_empty() || !self.pending_images.is_empty();
        let action = compute_button_action(running, has_content);
        let accent = c(bot.appearance.color.accent_rgba());

        let attach = icon_chip("bot-attach-btn", Icon::Paperclip, t).on_click(cx.listener(
            |this, _: &ClickEvent, _, cx| {
                this.set_picker(None, cx);
                this.pick_images(cx);
            },
        ));

        let (model_effort, model_menu) =
            self.model_effort_chip("bot-model-picker-btn", None, t, window, cx);

        let primary = {
            let chat_ready = self.main_page() != crate::view::main_route::MainPage::Bots
                || self.active_bot().map(|b| b.id.as_str()) == Some(bot.id.as_str());
            let enabled = chat_ready
                && self.attaching == 0
                && (action == PrimaryButtonAction::Stop || has_content);
            let icon = if action == PrimaryButtonAction::Stop {
                Icon::Stop
            } else {
                Icon::Send
            };
            let bg = if action == PrimaryButtonAction::Stop {
                c(t.text)
            } else if enabled {
                accent
            } else {
                c(t.text)
            };
            let fg = if action == PrimaryButtonAction::Stop {
                c(t.text_on_accent)
            } else if enabled {
                crate::style::on_custom_accent(bot.appearance.color.accent_rgba())
            } else {
                c(t.text_on_accent)
            };
            let opacity = if enabled { 1. } else { SEND_DISABLED };
            div()
                .id("bot-composer-primary-btn")
                .size(zpx(30.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(bg)
                .text_color(fg)
                .opacity(opacity)
                .when(enabled, |s| {
                    s.cursor_pointer()
                        .hover(|s| s.opacity(0.88))
                        .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                })
                .child(icon.el(zpx(if icon == Icon::Stop { 10. } else { 15. })))
                .keel_tooltip(move |_, cx| cx.new(|_| Tip::new(if running && has_content { "Queue after this task. Use /redirect followed by a correction to interrupt, or /status for progress." } else { action.label() }, t)).into())
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.handle_primary_button(window, cx)
                }))
        };

        let input = div()
            .id("bot-composer-input")
            .relative()
            .w_full()
            .min_w_0()
            .t_reading()
            .child(self.composer.clone());
        let input = self.ease_input_height(input, false, false, window);
        let reply = self.render_reply_preview(t, accent, window, cx);
        let pending_images = self.render_pending_images(t, false, cx);
        // This renderer is also used by the Team directory's split inbox.
        // Only the fully opened, hydrated DM can show its active turn's tasks.
        let show_todo = self.main_route() == super::main_route::MainRoute::BotChat
            && self.active_bot().is_some_and(|active| active.id == bot.id)
            && self.chat_stream.is_some()
            && self.chat_reveal.is_none()
            && !self.awaiting_first_output
            && running;
        let (todo_tray, todo_expand_h) = show_todo
            .then(|| self.render_composer_todo(t, window, cx))
            .flatten()
            .map_or((None, 0.), |(el, h)| (Some(el), h));

        let permission = if self.active_bot().is_some_and(|active| active.id == bot.id)
        {
            self.permission_chip(false, false, t, window, cx)
        } else {
            None
        };
        let bottom_bar = div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .child(attach.ml(zpx(-ATTACH_GLYPH_PAD)))
            .children(permission)
            .when(show_todo, |bar| {
                bar.child(div().id("bot-progress").t_caption().text_color(c(t.text_muted))
                    .cursor_pointer().child(if text.trim().is_empty() { "Progress" } else { "Redirect" })
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        if this.active_bot().is_none() || this.active_status() != Some(ChatStatus::Running) {
                            return;
                        }
                        let draft = this.composer.read(cx).value().to_string();
                        if !draft.trim().is_empty() {
                            if this.attaching != 0 || this.reply_draft.is_some() {
                                this.stage_notice("Finish attaching files and close the reply before redirecting.".into());
                                cx.notify();
                                return;
                            }
                            if !draft.trim_start().starts_with("/redirect ") {
                                this.composer.update(cx, |input, cx| {
                                    input.set_value(format!("/redirect {draft}"), window, cx);
                                });
                            }
                            this.handle_primary_button(window, cx);
                            return;
                        }
                        let activity = this.dm_progress_label().unwrap_or_else(|| "Replying".into());
                        this.stage_notice(format!("{activity} · {} queued", this.queued_sends.count));
                        cx.notify();
                    })))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .t_caption()
                    .text_color(c(t.text_muted))
                    .truncate()
                    .child(crate::composer::external_agent_setup(&self.selected_harness)
                        .map_or("", |(name, _)| name)),
            )
            .child(model_effort)
            .child(primary.ml(zpx(6.)));

        let panel = div()
            .id("bot-composer-panel")
            .relative()
            .w_full()
            // Keep ⌘V image paste support, without any `/` or `@` mention captures.
            .capture_action(cx.listener(|this, _: &gpui_base::input::Paste, _, cx| {
                if this.paste_images(cx) {
                    cx.stop_propagation();
                }
            }))
            .rounded(zpx(18.))
            .bg(c(t.floating))
            .border_1()
            .border_color(c(t.border))
            .flex()
            .flex_col()
            .when(todo_expand_h > 0., |panel| panel.mt(zpx(-todo_expand_h)))
            .drag_over::<gpui::ExternalPaths>(move |style, _, _, _| style.border_color(accent))
            .on_drop(cx.listener(|this, paths: &gpui::ExternalPaths, _, cx| {
                this.attach_paths(paths.paths().to_vec(), cx);
            }))
            .children(todo_tray)
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .px_3p5()
                    .pt_2p5()
                    .pb_2()
                    .gap_2()
                    .child(
                        div().flex().flex_col().children(reply).child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_2()
                                .children(pending_images)
                                .child(input),
                        ),
                    )
                    .child(div().h(zpx(1.)).w_full().bg(c(t.border)).opacity(0.35))
                    .child(bottom_bar),
            );

        let floating_canvas = self.floating_chat_full_view();
        let dm_rail = self.teammate_message_rail(window, floating_canvas);
        let cap = f32::from(self.column_max() - crate::style::column_gutter());
        let pane_w = self.pane_width(window).unwrap_or_else(|| {
            let viewport = f32::from(window.viewport_size().width);
            let sidebar = self.state.sidebar_width() * self.sidebar_open_now();
            (viewport - sidebar).max(200.)
        });
        let gutters = f32::from(crate::style::column_gutter());
        let max = dm_rail.map_or_else(
            || px((pane_w - gutters).min(cap).max(200.)),
            |rail| rail.content_w,
        );
        self.composer_max.set(f32::from(max));

        div()
            .flex_none()
            .w_full()
            .children(model_menu)
            .when(dm_rail.is_none(), |d| d.px_4())
            .when_some(dm_rail, |d, rail| d.px(rail.gutter))
            .pb(zpx(16.))
            .pt(zpx(if dm_rail.is_some() && !floating_canvas { 0. } else { 16. }))
            .flex()
            .justify_center()
            .child(
                div()
                    .w_full()
                    .max_w(max)
                    .child(panel)
                    .children(self.render_create_error(t, cx)),
            )
    }

    fn render_reply_preview(
        &mut self,
        t: Tokens,
        accent: gpui::Hsla,
        window: &gpui::Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        const ROW_H: f32 = 34.;
        const GAP: f32 = 8.;
        let active = self.reply_draft.is_some();
        let reduced = self.reduced();
        let now = std::time::Instant::now();
        self.reply_presence.set(active, now, reduced);
        if let Some(reply) = &self.reply_draft
            && self.reply_snapshot.as_ref() != Some(reply)
        {
            self.reply_snapshot = Some(reply.clone());
        }
        if (!active && reduced) || !self.reply_presence.mounted(now) {
            self.reply_snapshot = None;
            return None;
        }
        if !reduced && self.reply_presence.animating(now) {
            window.request_animation_frame();
        }
        let reply = self.reply_snapshot.as_ref()?;
        let look = self.reply_presence.look_at(now);
        let opacity = if reduced { 1. } else { look.opacity };
        let lift = if reduced { 0. } else { -0.7 * look.dy };
        let preview = super::bots::bot_preview_line(&reply.excerpt);
        let cancel = icon_chip("reply-cancel", Icon::Close, t).when(active, |button| {
            button
                .keel_tooltip(move |_, cx| cx.new(|_| Tip::new("Cancel reply", t)).into())
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.reply_draft = None;
                    cx.notify();
                }))
        });
        let row = div()
            .id("reply-preview")
            .relative()
            .top(zpx(lift))
            .opacity(opacity)
            .h(zpx(ROW_H))
            .flex_none()
            .w_full()
            .min_w_0()
            .flex()
            .items_center()
            .gap_2()
            .border_l_2()
            .border_color(accent)
            .pl_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .t_small()
                            .text_color(accent)
                            .truncate()
                            .child(format!("Replying to {}", reply.author)),
                    )
                    .child(
                        div()
                            .t_small()
                            .text_color(c(t.text_muted))
                            .truncate()
                            .child(preview),
                    ),
            )
            .child(cancel);
        // Only the small preview slot changes height. Include its gap so
        // unmounting leaves no spacing jump in the composer.
        Some(
            div()
                .flex_none()
                .w_full()
                .h(zpx((ROW_H + GAP) * opacity))
                .overflow_hidden()
                .child(row)
                .into_any_element(),
        )
    }

    pub(super) fn render_composer(
        &mut self,
        t: Tokens,
        window: &gpui::Window,
        hero: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let project_home = hero && self.projects.home.is_some();
        let floating = !hero && self.floating_chat_full_view();
        if hero {
            self.ensure_branches(cx);
        } else {
            self.branches_fresh = false;
        }
        let running = self.active_status() == Some(ChatStatus::Running);
        let text = self.composer.read(cx).value().to_string();
        let has_content = !text.trim().is_empty()
            || !self.pending_refs.is_empty()
            || !self.pending_images.is_empty();
        let action = compute_button_action(running, has_content);
        let open = self.open_picker();
        let fit = if hero {
            // The session layout is decided afresh from the docked panel.
            self.composer_fit_known = false;
            self.composer_panel_w.set(0.);
            ComposerFit::default()
        } else {
            self.update_composer_fit()
        };
        let _fit_p = self.composer_fit_progress(window);

        let agent_missing = self.selected_harness_missing();
        let attach = icon_chip("attach-btn", Icon::Paperclip, t).on_click(
            cx.listener(|this, _: &ClickEvent, _, cx| {
                this.set_picker(None, cx);
                this.pick_images(cx);
            }),
        );

        let model_cap = (!hero && fit.compact >= 2).then(|| f32::from(zpx(88.)));
        let (model_effort, model_menu) =
            self.model_effort_chip("model-picker-btn", model_cap, t, window, cx);

        let mut permission_chip =
            self.permission_chip(hero, !hero && fit.compact >= 1, t, window, cx);

        let mut scope_chip = self.project_scope_chip(t, if hero { 0 } else { fit.compact }, cx);

        // Round, light-on-dark send; a square for stop.
        let primary = {
            let enabled =
                self.attaching == 0
                    && (action == PrimaryButtonAction::Stop || (!agent_missing && has_content));
            let icon = if action == PrimaryButtonAction::Stop {
                Icon::Stop
            } else {
                Icon::Send
            };
            let (bg, fg, opacity) = send_look(enabled, t);
            let is_stop = icon == Icon::Stop;
            div()
                .id("composer-primary-btn")
                .relative()
                .children(super::dev::GeoTrace::probe(&self.geo_trace, |g| &g.send))
                .size(zpx(28.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .when(is_stop, |s| s.rounded(zpx(8.)))
                .when(!is_stop, |s| s.rounded_full())
                .bg(bg)
                .text_color(fg)
                .opacity(opacity)
                .when(enabled, |s| {
                    s.cursor_pointer()
                        .hover(|s| s.opacity(0.88))
                        .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                })
                .child(icon.el(zpx(if is_stop { 9.5 } else { 14. })))
                .keel_tooltip(move |_, cx| cx.new(|_| Tip::new(action.label(), t)).into())
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.handle_primary_button(window, cx)
                }))
        };

        let suggestion = text
            .is_empty()
            .then(|| self.prompt_suggestion.clone())
            .flatten();
        let showing_suggestion = suggestion.is_some();
        let pill = self.render_suggestion_pill(t, window, cx);
        // The field, drawing any inline `@bot` pills as the transcript's chip.
        let composer_field = self.composer_textarea(t, cx);
        let text_area = div()
            .id("composer-text-area")
            .relative()
            .flex_1()
            .min_w_0()
            .map(|d| match suggestion {
                Some(text) => d
                    .child(SuggestionFlow::new(
                        text,
                        c(t.text_faint),
                        composer_field,
                        pill,
                    ))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.composer
                            .update(cx, |input, cx| input.focus(window, cx));
                    })),
                None => d.child(composer_field),
            });
        let input = div()
            .id("composer-input")
            .relative()
            .flex_1()
            .min_w_0()
            .t_reading()
            .flex()
            .flex_row()
            .items_start()
            .child(text_area);
        let input = self.ease_input_height(input, hero, showing_suggestion, window);
        // Hero: the text starts at the top of its area, growing down as it
        // wraps (eased).
        // Picked references: cards flowing in the text's own row, ahead of the
        // input, which wraps below them once the row is full.
        if self.focus_composer_pending {
            self.focus_composer_pending = false;
            let handle = window.window_handle();
            let composer = self.composer.clone();
            cx.defer(move |cx| {
                let _ = handle.update(cx, |_, window, cx| {
                    composer.update(cx, |input, cx| input.focus(window, cx));
                });
            });
        }
        let reduced = self.reduced();
        let chips: Vec<AnyElement> = self
            .pending_refs
            .clone()
            .into_iter()
            .filter(|r| !(reduced && self.refs_leaving.contains_key(&r.key())))
            .map(|item| self.ref_chip(item, t, cx))
            .collect();
        let input = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_x(zpx(CHIP_GAP))
            .children(chips)
            .child(div().flex_1().min_w(zpx(120.)).child(input));

        let hero_panel = self.hero_panel.clone();
        let mention_menu = self.mention_menu_frame(t, cx);
        let panel = div()
            .id("composer-panel")
            .relative()
            .w_full()
            .children(super::dev::GeoTrace::probe(&self.geo_trace, |g| &g.panel))
            // While the `@` menu is open it takes the keys the input would:
            // up/down move, Enter picks (Tab on a folder opens it), Escape closes.
            .capture_action(cx.listener(|this, _: &gpui_base::input::MoveUp, _, cx| {
                if this.mention_step(false, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &gpui_base::input::MoveDown, _, cx| {
                if this.mention_step(true, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(
                cx.listener(|this, enter: &gpui_base::input::Enter, window, cx| {
                    if !enter.shift && this.accept_mention(None, false, window, cx) {
                        cx.stop_propagation();
                    }
                }),
            )
            .capture_action(
                cx.listener(|this, _: &crate::keys::ApprovePlan, window, cx| {
                    if this.approve_pending_plan(window, cx) {
                        cx.stop_propagation();
                    }
                }),
            )
            .capture_action(
                cx.listener(|this, _: &gpui_base::input::IndentInline, window, cx| {
                    if this.accept_mention(None, true, window, cx) {
                        cx.stop_propagation();
                    }
                }),
            )
            // Backspace at the very start takes out the command card before it,
            // as it would a word.
            .capture_action(cx.listener(|this, _: &gpui_base::input::Backspace, _, cx| {
                let at_start = {
                    let input = this.composer.read(cx);
                    input.cursor() == 0 && input.selected_range().is_empty()
                };
                let command = this
                    .live_refs()
                    .find(|r| matches!(r, super::MentionItem::Command(_)))
                    .cloned();
                if let (true, Some(command)) = (at_start, command) {
                    this.remove_ref(command, cx);
                    cx.stop_propagation();
                }
            }))
            // The field's ⌘V runs before any key listener: an image on the
            // clipboard attaches here; text goes on to the field.
            .capture_action(cx.listener(|this, _: &gpui_base::input::Paste, _, cx| {
                if this.paste_images(cx) {
                    cx.stop_propagation();
                }
            }))
            .children(mention_menu);
        // The full-view board paints one surface for history and the composer.
        // Keep the same input, drop area, menus and controls inside that surface.
        let plan_on = self.plan_on();
        let revising_banner = (!hero)
            .then(|| self.plan_revising_row.clone())
            .flatten()
            .and_then(|rid| {
                let plan = self.plan_of(&rid)?;
                Some(
                    div()
                        .w_full()
                        .px_3p5()
                        .pt_2()
                        .pb_0p5()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(zpx(6.))
                        .text_size(zpx(11.5))
                        .child(Icon::ListChecks.el(zpx(12.)).text_color(c(t.text_muted)))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(c(t.text_muted))
                                .child(format!("Revising Plan v{} · {}", plan.version, plan.title)),
                        )
                        .child(
                            div()
                                .id("composer-cancel-revise")
                                .cursor_pointer()
                                .text_color(c(t.text_faint))
                                .hover(|s| s.text_color(c(t.text)))
                                .child(Icon::Close.el(zpx(12.)))
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.plan_revising_row = None;
                                    cx.notify();
                                })),
                        )
                        .into_any_element(),
                )
            });
        let panel = if floating {
            panel.flex().flex_col()
        } else {
            composer_frame(panel, t).when(project_home, |d| {
                d.border_color(c(t.border).blend(c(t.text).opacity(0.06)))
                    .shadow(crate::style::elevation_control(t))
            })
        };
        let panel = panel
            // Drop images anywhere on the composer.
            .drag_over::<gpui::ExternalPaths>(move |style, _, _, _| style.border_color(c(t.accent)))
            .on_drop(cx.listener(|this, paths: &gpui::ExternalPaths, _, cx| {
                this.attach_paths(paths.paths().to_vec(), cx);
            }))
            // Where the hero panel sits, so the drop to the dock starts from it.
            .when(hero, |d| {
                d.child(
                    gpui::canvas(
                        move |bounds, _, _| hero_panel.set(Some(bounds)),
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
                )
            })
            .when(!hero, |d| {
                let panel_w = self.composer_panel_w.clone();
                d.child(
                    gpui::canvas(
                        // Measured every frame: this is the width the docked
                        // layout decides its control row from.
                        move |bounds, window, _| {
                            let w = f32::from(bounds.size.width);
                            if (panel_w.replace(w) - w).abs() >= 0.5 {
                                window.request_animation_frame();
                            }
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
                )
            });
        let reply = (!hero)
            .then(|| self.render_reply_preview(t, c(t.accent), window, cx))
            .flatten();
        let pending_images = self.render_pending_images(t, hero, cx);
        let (todo_tray, todo_expand_h) = (!hero)
            .then(|| self.render_composer_todo(t, window, cx))
            .flatten()
            .map_or((None, 0.), |(el, h)| (Some(el), h));
        let panel = panel.map(|d| {
            if hero {
                // One inset all round: the text, the paperclip's glyph and
                // the send button's edge sit HERO_INSET in from the sides;
                // the same padding above the text and below the controls.
                d.px(zpx(if project_home { 18. } else { HERO_INSET }))
                    .pt(zpx(if project_home { 18. } else { HERO_PAD_Y }))
                    .pb(zpx(HERO_PAD_Y))
                    .gap(zpx(HERO_GAP))
                    .children(pending_images)
                    .child(input.when(project_home, |d| {
                        d.min_h(zpx(54.)).items_start().cursor_text()
                            .on_mouse_down(gpui::MouseButton::Left, cx.listener(|this, _, window, cx| {
                                this.composer.update(cx, |s, cx| s.focus(window, cx));
                            }))
                    }))
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            // Its 30 px hit area pads the 16 px glyph by 7 px:
                            // pulled out so the glyph, not the box, lines up.
                            .child(attach.ml(zpx(-ATTACH_GLYPH_PAD)))
                            .children(permission_chip.take())
                            .children(scope_chip.take())
                            .child(div().flex_1())
                            .child(model_effort)
                            .child(primary),
                    )
            } else {
                let ctrl_w = self.composer_ctrl_w.clone();
                let level = fit.compact as usize;
                let cluster = div()
                    .relative()
                    .flex_none()
                    .when(level >= 2, |d| d.flex_shrink(1.).min_w_0())
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .child(model_effort)
                    .child(primary)
                    .child(
                        gpui::canvas(
                            move |bounds, window, _| {
                                let w = f32::from(bounds.size.width);
                                let mut widths = ctrl_w.borrow_mut();
                                if (widths[level] - w).abs() >= 0.5 {
                                    widths[level] = w;
                                    window.request_animation_frame();
                                }
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full(),
                    );
                let bottom_bar = div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .child(attach.ml(zpx(-ATTACH_GLYPH_PAD)))
                    .children(permission_chip.take())
                    .children(scope_chip.take())
                    .child(div().flex_1())
                    .child(cluster);

                let input = if let Some(reply) = reply {
                    div().w_full().child(reply).child(input).into_any_element()
                } else {
                    input.into_any_element()
                };
                d.when_some(todo_tray, |d, tray| d.child(tray))
                    .when_some(revising_banner, |d, banner| d.child(banner))
                    .child(docked_composer_body(t, pending_images, input, bottom_bar))
            }
        });

        // Leaving the hero, the docked panel starts at the hero panel's height
        // and shrinks to its own settled height, controls pinned to the bottom.
        // It grows up past its slot (negative margin), so the slot and the
        // transcript above never reflow; the folder tab rides its top edge out.
        let reduced = self.reduced();
        let leaving = (!hero && !floating)
            .then(|| self.hero_exit.is_some().then_some(self.hero_from).flatten())
            .flatten();
        // Leaving the hero, the outgoing hero tab fades out cleanly inside the
        // shrinking panel; active chats show their context in the top bar instead.
        let mut chat_tab: Option<AnyElement> = None;
        let panel = match leaving.filter(|_| !reduced) {
            Some(from) => {
                let natural = f32::from(zpx(32.)) + f32::from(zpx(30.)) + 28.;
                let extra = (f32::from(from.size.height) - natural).max(0.);
                let elapsed = std::time::Duration::from_secs_f32(
                    self.hero_exit_t() * crate::motion::SPATIAL.as_secs_f32(),
                );
                let e = morph_extra(extra, elapsed, crate::motion::SPATIAL);
                window.request_animation_frame();
                let tab = match chat_tab.take() {
                    Some(tab) => div().absolute().inset_0().child(tab).into_any_element(),
                    None => {
                        let tab = self.render_hero_targets(None, window, t, cx);
                        crate::motion::vanish(
                            div().absolute().inset_0().child(tab),
                            ("hero-tab-out", self.hero_gen as usize),
                            reduced,
                        )
                        .into_any_element()
                    }
                };
                panel
                    .child(tab)
                    .when(e > 0., |el| {
                        el.justify_end().min_h(px(natural + e)).mt(px(-e))
                    })
                    .into_any_element()
            }
            None => panel
                .when(todo_expand_h > 0. && !floating, |el| {
                    el.mt(zpx(-todo_expand_h)).shadow(vec![gpui::BoxShadow {
                        color: c(t.shadow),
                        offset: gpui::point(zpx(0.), zpx(-6.)),
                        blur_radius: zpx(20.),
                        spread_radius: zpx(-2.),
                        inset: false,
                    }])
                })
                .into_any_element(),
        };

        // Docked, the panel spans the reading column's text (the column less
        // the rows' own px_4), interpolating smoothly across right-pane slides
        // so the composer never hits the left gutter and squeezes only its right
        // edge near the end of the motion.
        let dropping = !hero && !floating && self.hero_exiting();
        let cap = f32::from(self.column_max() - crate::style::column_gutter());
        let max = if hero {
            HERO_COMPOSER_WIDTH
        } else if dropping || floating {
            px(cap)
        } else {
            let viewport = f32::from(window.viewport_size().width);
            let sidebar = self.state.sidebar_width() * self.sidebar_open_now();
            let right_full = if self.right_panel_allowed() {
                self.right_panel_width(window)
            } else {
                0.
            };
            let gutters = f32::from(crate::style::column_gutter());
            let closed_avail = viewport - sidebar - gutters;
            let open_avail = viewport - sidebar - right_full - gutters;
            px(crate::motion::composer_slide_max_w(
                closed_avail,
                open_avail,
                cap,
                self.right_panel_open_now(),
            ))
        };
        if !hero {
            self.composer_max.set(f32::from(max));
        }
        let width = div().w_full().when(!project_home, |d| d.max_w(max));
        // Mid-drop this box is squeezed by the drop's widening; the drop
        // measures the real slot instead (else the panel landed narrow, then jumped).
        let record = self.composer_slot.clone();
        // Folder / branch / repo ride in a tab on the panel's top edge: the
        // hero's pickers, or a chat's read-only targets. Drawn after the
        // panel so it covers that stretch of border. Mid-drop the tab is
        // inside the panel above, and only its height is reserved here.
        let tab = (hero && !project_home)
            .then(|| self.render_hero_targets(open, window, t, cx))
            .or(chat_tab);
        let subagents_pill = (!hero && !dropping)
            .then(|| {
                self.render_composer_subagents_pill(
                    if floating { 0. } else { todo_expand_h },
                    t,
                    window,
                    cx,
                )
            })
            .flatten();
        // The outgoing hero tab is mounted `.absolute()` outside layout flow
        // mid-drop, so reserving `TAB_HEIGHT` only inflated `dock_h` and snapped
        // the dock down 34px when the drop settled.
        let reserve_tab = tab.is_some();
        div()
            .flex_none()
            .w_full()
            .children(model_menu)
            .when(!floating && self.projects.home.is_none(), |d| d.px_4()) // The canvas already supplies the floating inset.
            // Symmetric, so the hero drop can land on the slot's center.
            .when(!hero && !floating, |d| d.pb(zpx(16.)).pt(zpx(16.)))
            .flex()
            .justify_center()
            .child(
                width
                    .when(floating && subagents_pill.is_some(), |d| d.pt(zpx(38.)))
                    .child(
                        div()
                            .relative()
                            .w_full()
                            .when(reserve_tab, |d| d.mt(zpx(TAB_HEIGHT)))
                            .child(panel)
                            .children(tab)
                            .children(subagents_pill)
                            .when(agent_missing, |d| {
                                d.child(div().id("composer-external-agent-missing").role(gpui::Role::Status).t_small()
                                    .pt(zpx(6.)).text_color(c(t.text_muted))
                                    .child("Agent not detected. Install it in Settings → Accounts, then refresh."))
                            })
                            .children(self.render_create_error(t, cx)),
                    ),
            )
            // The slot's inner width (inside px_4), for next frame's room check.
            .when(!dropping, |d| {
                d.child(
                    gpui::canvas(
                        move |bounds, window, _| record_slot(&record, bounds, window),
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .inset_0(),
                )
            })
    }

    /// Show the active count, retaining its last value during the exit animation.
    fn render_composer_subagents_pill(
        &mut self,
        todo_expand_h: f32,
        t: Tokens,
        window: &gpui::Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let active_count = self.active_subagent_count();
        if active_count > 0 {
            self.subagent_pill_count = active_count;
        }
        let count = self.subagent_pill_count;
        let now = std::time::Instant::now();
        let reduced = self.reduced();

        const PILL_IN_S: f32 = 0.20;
        const PILL_OUT_S: f32 = 0.14;
        let eval_pill =
            |entering: bool, started_at: std::time::Instant, from_p: f32| -> (f32, bool) {
                let dur = if entering { PILL_IN_S } else { PILL_OUT_S };
                let target = if entering { 1.0 } else { 0.0 };
                let dist = (target - from_p).abs();
                if dist <= 0.001 {
                    return (target, false);
                }
                let raw = (now.saturating_duration_since(started_at).as_secs_f32()
                    / (dur * dist).max(0.04))
                .clamp(0.0, 1.0);
                let eased = if entering {
                    crate::motion::ease_out_strong(raw)
                } else {
                    crate::motion::ease_out(raw)
                };
                let p = from_p + (target - from_p) * eased;
                (p, raw < 1.0)
            };

        let (pill_p, pill_animating) = match (active_count > 0, &mut self.subagent_pill_anim) {
            (true, slot) => match slot {
                Some((at, true, from_p)) => eval_pill(true, *at, *from_p),
                Some((at, false, from_p)) => {
                    let (cur_p, _) = eval_pill(false, *at, *from_p);
                    *slot = Some((now, true, cur_p));
                    eval_pill(true, now, cur_p)
                }
                None => {
                    *slot = Some((now, true, 0.0));
                    eval_pill(true, now, 0.0)
                }
            },
            (false, slot) => {
                let Some((at, entering, from_p)) = slot.as_mut() else {
                    return None;
                };
                if *entering {
                    let (cur_p, _) = eval_pill(true, *at, *from_p);
                    *entering = false;
                    *at = now;
                    *from_p = cur_p;
                }
                let (p, animating) = eval_pill(false, *at, *from_p);
                if !animating && p <= 0.001 {
                    *slot = None;
                    return None;
                }
                (p, animating)
            }
        };

        if pill_animating {
            window.request_animation_frame();
        }

        let panel_active = self.right_panel_open()
            && matches!(
                self.right_panel_active_kind(),
                Some(super::right_panel::RightTabKind::Subagents)
            );
        if panel_active {
            return None;
        }
        let running = self.running_subagent_count();
        let tip_label = subagent_pill_tip(active_count, running);

        // Reduced motion: gentle opacity fade only, no spatial travel or scale.
        let dy = if reduced { 0.0 } else { 6.0 * (1.0 - pill_p) };
        let pill_scale = if reduced { 1.0 } else { 0.92 + 0.08 * pill_p };

        let label = if count == 1 {
            "1 subagent".to_string()
        } else {
            format!("{count} subagents")
        };
        let pill = div()
            .id("composer-subagents-pill")
            .hover_probe("composer-subagents-pill")
            .group("composer-subagents-pill")
            .role(gpui::Role::Button).aria_label(format!("{label}, {tip_label}"))
            .focusable()
            .tab_stop(true)
            .border_b_1()
            .border_color(gpui::transparent_black())
            .focus_visible(move |s| s.border_color(c(t.focus)))
            .h(zpx(28. * pill_scale))
            .px_2p5()
            .flex()
            .flex_row()
            .items_center()
            .opacity(pill_p)
            .when(active_count > 0, |d| {
                d.cursor_pointer()
                    .hover(move |s| s.text_color(c(t.text)))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        cx.stop_propagation();
                        this.open_subagents_panel(window, cx);
                    }))
            })
            .t_caption()
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(c(t.text_muted))
            .child(subagent_indicator_content(
                label,
                t,
                running > 0,
                reduced,
                self.clock_epoch,
                self.loader_seed.0,
            ));

        let bubble = div()
            .flex()
            .flex_col()
            .items_end()
            .child(
                div()
                    .px_2p5()
                    .py_1()
                    .floating_surface(t)
                    .rounded(crate::style::r_md())
                    .t_caption()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(c(t.text))
                    .whitespace_nowrap()
                    .child(tip_label),
            )
            .child(
                // Small downward chat-bubble tail pointing at the indicator pill.
                div()
                    .mr(zpx(14.))
                    .mt(zpx(-1.))
                    .w(zpx(10.))
                    .h(zpx(6.))
                    .child(
                        gpui::canvas(
                            |_, _, _| (),
                            move |bounds, _, window, _| {
                                let x0 = f32::from(bounds.origin.x);
                                let y0 = f32::from(bounds.origin.y);
                                let w = f32::from(bounds.size.width);
                                let h = f32::from(bounds.size.height);
                                let mut fill_pb = gpui::PathBuilder::fill();
                                fill_pb.move_to(gpui::point(px(x0), px(y0)));
                                fill_pb.line_to(gpui::point(px(x0 + w), px(y0)));
                                fill_pb.line_to(gpui::point(px(x0 + w * 0.5), px(y0 + h)));
                                fill_pb.close();
                                if let Ok(path) = fill_pb.build() {
                                    window.paint_path(path, c(t.floating));
                                }
                                let mut stroke_pb = gpui::PathBuilder::stroke(px(1.));
                                stroke_pb.move_to(gpui::point(px(x0), px(y0)));
                                stroke_pb.line_to(gpui::point(px(x0 + w * 0.5), px(y0 + h)));
                                stroke_pb.line_to(gpui::point(px(x0 + w), px(y0)));
                                if let Ok(path) = stroke_pb.build() {
                                    window.paint_path(path, c(t.border));
                                }
                            },
                        )
                        .size_full(),
                    ),
            );

        Some(
            div()
                .absolute()
                .right(zpx(2.))
                .top(zpx(-38. - todo_expand_h + dy))
                .when(active_count > 0, |d| {
                    d.child(
                        div().absolute().right_0().bottom(zpx(34.)).child(
                            crate::motion::reveal_on_hover_curved(
                                "composer-subagents-bubble",
                                "composer-subagents-pill",
                                0.,
                                1.,
                                std::time::Duration::from_millis(160),
                                std::time::Duration::from_millis(110),
                                bubble,
                            )
                            .with_offset(0., 4.),
                        ),
                    )
                })
                .child(pill)
                .into_any_element(),
        )
    }

    /// Measure the shortcut as an indivisible element after the ghost text.
    /// It never reserves space in the editable textarea.
    fn render_suggestion_pill(
        &mut self,
        t: Tokens,
        window: &gpui::Window,
        cx: &mut Context<Self>,
    ) -> Option<SuggestionBadge> {
        let visible = self.can_accept_suggestion(cx);
        let exit = std::mem::take(&mut self.suggestion_pill_clicked)
            || self.composer.read(cx).value().is_empty();
        let reduced = self.reduced();
        let (opacity, dy) = self.suggestion_pill.step(
            visible,
            self.prompt_suggestion_at,
            exit,
            reduced,
            std::time::Instant::now(),
        )?;
        if self.suggestion_pill.animating() {
            window.request_animation_frame();
        }
        let shortcut = crate::keys::display_for_id(
            &self.state.ui_settings.shortcuts,
            "accept_prompt_suggestion",
            crate::keys::current_os(),
        )
        .unwrap_or_else(|| "Use".into());
        let width = SuggestionBadge::measure(&shortcut, window);
        let pill = div()
            .id("prompt-suggestion-pill")
            .relative()
            .top(zpx(dy))
            .flex_none()
            .w_full()
            .flex()
            .items_center()
            .h(zpx(SUGGESTION_PILL_H))
            .px(zpx(suggestion_flow::BADGE_PADDING))
            .rounded_full()
            .bg(c(mix_rgba(t.floating, t.text, PILL_TINT)))
            .t_caption()
            .text_color(c(t.text_muted))
            .opacity(opacity)
            .when(visible, |d| {
                d.cursor_pointer()
                    .role(gpui::Role::Button)
                    .aria_label("Use suggestion")
                    .hover(|s| s.text_color(c(t.text)))
                    .hover_fade(c(t.hover), None)
                    .keel_tooltip(move |_, cx| cx.new(|_| super::Tip::new("Use suggestion", t)).into())
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        cx.stop_propagation();
                        this.suggestion_pill_clicked = true;
                        this.accept_suggestion(window, cx)
                    }))
            })
            .child(div().min_w_0().truncate().child(shortcut));
        Some(SuggestionBadge {
            width,
            height: zpx(SUGGESTION_PILL_H),
            child: pill.into_any_element(),
        })
    }

    /// The `@` / `/` menu for this frame. The menu closes from many places
    /// (typing, picking, Escape, a click away, a send), so the change is read
    /// here against the last frame: opened (or switched between `@` and `/`)
    /// replays the rows' cascade; closed leaves a snapshot fading out.
    fn mention_menu_frame(&mut self, t: Tokens, cx: &mut Context<Self>) -> Option<AnyElement> {
        let last = self.mention_shown.take();
        let query = self.mention.clone();
        let matches = query
            .as_ref()
            .map(|mention| self.mention_matches_for(mention, cx))
            .unwrap_or_default();
        let now = query.filter(|mention| mention_menu::show_popup(mention.slash, matches.len()));
        // A query with no results isn't a dismissal of the input. Keep it
        // eligible for async matches, but hide the previous popup immediately.
        let no_results = self.mention.as_ref().is_some_and(|mention| !mention.slash)
            && now.is_none();
        let animate_exit = !self.reduced() && !self.menus_cut_now && !no_results;
        if !animate_exit {
            self.mention_leaving = None;
        }
        match (&last, &now) {
            (prev, Some(m)) if prev.as_ref().is_none_or(|p| p.slash != m.slash) => {
                self.mention_gen += 1;
                self.mention_leaving = None;
            }
            (Some(prev), None) if animate_exit => {
                self.mention_leave_gen += 1;
                let n = self.mention_leave_gen;
                self.mention_leaving = Some((n, prev.clone()));
                cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(crate::motion::POPOVER_OUT + std::time::Duration::from_millis(20))
                        .await;
                    let _ = this.update(cx, |this, cx| {
                        if this.mention_leaving.as_ref().is_some_and(|(m, _)| *m == n) {
                            this.mention_leaving = None;
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
            _ => {}
        }
        self.mention_shown = now.clone();
        match now {
            Some(m) => Some(self.render_mention_menu(m, matches, None, t, cx)),
            None => self.mention_leaving.clone().and_then(|(n, m)| {
                let matches = self.mention_matches_for(&m, cx);
                mention_menu::show_popup(m.slash, matches.len())
                    .then(|| self.render_mention_menu(m, matches, Some(n), t, cx))
            }),
        }
    }

    /// The `@` / `/` menu, floating above the composer. `@`: the picked
    /// GitLab repo's open issues (when one is picked), then the folder's files
    /// and folders. `/`: the harness's commands and skills. Click or
    /// Enter/Tab takes one. Rows cascade in when it opens, skeletons stand in
    /// while a list loads, and `leaving` draws its fade out after a close.
    fn render_mention_menu(
        &mut self,
        mention: super::Mention,
        matches: Vec<super::MentionItem>,
        leaving: Option<u64>,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let reduced = self.reduced();
        let root = self.mention_root();
        let project_label = self.projects.mention_label(self.current_chat.as_deref(), root.as_deref());
        let in_project = project_label.is_some();
        let loading = if in_project {
            self.projects.mention_loading(
                self.current_chat.as_deref(),
                root.as_deref(),
                &self.folder_paths,
                &self.folder_paths_loading,
            )
        } else {
            root.as_ref()
                .is_some_and(|r| !self.folder_paths.contains_key(r))
        };
        let has_files = in_project || root.is_some();
        let row = |id: String, active: bool| {
            div()
                .id(gpui::ElementId::Name(id.into()))
                .flex_none()
                .h(zpx(28.))
                .px_2()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .rounded(crate::style::r_md())
                .cursor_pointer()
                .t_body()
                .when(active, |d| d.bg(c(t.selected)))
                .when(!active, |d| d.hover_fade(c(t.hover), None))
        };
        let faint = |text: String| {
            div()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .t_small()
                .text_color(c(t.text_faint))
                .child(text)
        };
        let (mut bot_rows, mut issue_rows, mut file_rows, mut command_rows, mut frame_rows): (
            Vec<AnyElement>,
            Vec<AnyElement>,
            Vec<AnyElement>,
            Vec<AnyElement>,
            Vec<AnyElement>,
        ) = (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for (ix, item) in matches.into_iter().enumerate() {
            let active = ix == mention.active;
            let pick = item.clone();
            let accept = cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.accept_mention(Some(pick.clone()), false, window, cx);
            });
            let cascade_in = |r: gpui::Stateful<gpui::Div>| r.into_any_element();
            match item {
                super::MentionItem::Bot(bot) => {
                    let avatar_path = self.bot_avatar_path(&bot);
                    let model = self.bot_model_label(&bot);
                    let has_detail = !bot.tagline.trim().is_empty();
                    let option = row(format!("mention-bot-{}", bot.id), active)
                        .h(zpx(if has_detail { 42. } else { 32. }))
                        .when(leaving.is_none(), |r| {
                            r.role(gpui::Role::ListBoxOption)
                                .aria_selected(active)
                                .aria_label(mention_menu::bot_label(&bot.name, &bot.tagline, model.as_deref()))
                        })
                        .child(div().flex_none().size(zpx(20.)).flex().items_center().justify_center()
                            .child(crate::teammate_avatar::render_bot_avatar(
                                &bot.id, bot.appearance, avatar_path.as_deref(), bot.is_creator(),
                                crate::teammate_avatar::BotMood::Idle, 20., self.clock_epoch, t, reduced,
                            )))
                        .child(div().flex_1().min_w_0().flex().flex_col().justify_center()
                            .child(div().flex().items_center().gap_2().w_full()
                                .child(div().flex_1().min_w_0().truncate().t_body()
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(c(t.text)).child(bot.name))
                                .children(model.map(|name|
                                    div().max_w(zpx(112.)).min_w_0().truncate()
                                        .t_caption().text_color(c(t.text_faint)).child(name)
                                )))
                            .when(has_detail, |col| col.child(
                                div().min_w_0().truncate().t_small().text_color(c(t.text_muted))
                                    .child(bot.tagline)
                            )))
                        .on_click(accept);
                    bot_rows.push(cascade_in(option));
                }
                super::MentionItem::Frame(frame) => {
                    let target_id = frame.target_node_id();
                    let icon = super::frame_mentions::node_icon(&frame);
                    let (is_selected, drillable) = self
                        .active_design_mention_board()
                        .map(|board| {
                            let b = board.read(cx);
                            let selected = b
                                .selected_composer_nodes(
                                    self.current_chat.as_deref().unwrap_or_default(),
                                )
                                .iter()
                                .any(|n| n.target_node_id() == target_id);
                            (selected, b.composer_node_has_children(target_id))
                        })
                        .unwrap_or((false, false));
                    let breadcrumb = frame
                        .is_nested()
                        .then(|| frame.frame_name.clone())
                        .flatten();
                    let hover_frame = frame.clone();
                    let a11y_label = match &breadcrumb {
                        Some(parent) => format!("{}, in {parent}, #{target_id}", frame.name),
                        None => format!("Frame, {}, #{target_id}", frame.name),
                    };
                    frame_rows.push(cascade_in(
                        row(format!("mention-frame-{}-{}", frame.id, target_id), active)
                            .when(leaving.is_none(), |r| {
                                r.role(gpui::Role::ListBoxOption)
                                    .aria_selected(active)
                                    .aria_label(a11y_label)
                            })
                            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                                this.set_design_hover_highlight(
                                    (*hovered).then_some(&hover_frame),
                                    cx,
                                );
                            }))
                            .child(
                                div()
                                    .flex_none()
                                    .text_color(c(if active { t.info } else { t.text_muted }))
                                    .child(icon.el(zpx(13.))),
                            )
                            .child(if breadcrumb.is_some() {
                                div()
                                    .flex_none()
                                    .max_w(zpx(165.))
                                    .truncate()
                                    .text_color(c(t.text))
                                    .child(frame.name)
                            } else {
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(c(t.text))
                                    .child(frame.name)
                            })
                            .children(breadcrumb.map(|parent| {
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .t_small()
                                    .text_color(c(t.text_faint))
                                    .child(format!("in {parent}"))
                            }))
                            .when(is_selected, |r| {
                                r.child(
                                    div()
                                        .flex_none()
                                        .px_1()
                                        .rounded(zpx(3.))
                                        .bg(c(t.info).opacity(0.14))
                                        .t_caption()
                                        .text_color(c(t.info))
                                        .child("Selected"),
                                )
                            })
                            .when(drillable, |r| {
                                r.child(
                                    div()
                                        .flex_none()
                                        .px_1()
                                        .rounded(zpx(3.))
                                        .bg(c(t.surface))
                                        .t_caption()
                                        .text_color(c(t.text_faint))
                                        .child("Tab"),
                                )
                            })
                            .child(
                                div()
                                    .flex_none()
                                    .min_w(zpx(34.))
                                    .text_right()
                                    .t_caption()
                                    .text_color(c(t.text_faint))
                                    .child(format!("#{target_id}")),
                            )
                            .on_click(accept),
                    ));
                }
                super::MentionItem::Command(command) => {
                    command_rows.push(cascade_in(
                        row(format!("mention-cmd-{}", command.insert), active)
                            .child(div().flex_none().text_color(c(t.text)).child(
                                if command.skill {
                                    command
                                        .insert
                                        .strip_prefix("/skill:")
                                        .map(|n| format!("/{n}"))
                                        .unwrap_or_else(|| command.insert.clone())
                                } else {
                                    command.insert.clone()
                                },
                            ))
                            .when(command.project, |d| {
                                d.child(
                                    div()
                                        .flex_none()
                                        .px_1()
                                        .rounded(zpx(3.))
                                        .bg(c(t.surface))
                                        .t_caption()
                                        .text_color(c(t.text_faint))
                                        .child("project"),
                                )
                            })
                            .child(faint(command.description))
                            .on_click(accept),
                    ))
                }
                super::MentionItem::Issue(issue) => issue_rows.push(cascade_in(
                    row(format!("mention-issue-{}", issue.iid), active)
                        .when(leaving.is_none(), |r| r.role(gpui::Role::ListBoxOption)
                            .aria_selected(active).aria_label(format!("Issue {}, {}", issue.iid, issue.title)))
                        .child(
                            div()
                                .flex_none()
                                .text_color(c(t.text_muted))
                                .child(Icon::Issue.el(zpx(13.))),
                        )
                        .child(div().flex_1().min_w_0().truncate().text_color(c(t.text)).child(issue.title))
                        .child(div().flex_none().t_caption().text_color(c(t.text_faint)).child(format!("#{}", issue.iid)))
                        .on_click(accept),
                )),
                super::MentionItem::Path(path) => {
                    let folder = path.ends_with('/');
                    let trimmed = path.trim_end_matches('/');
                    let (dir, name) = match trimmed.rsplit_once('/') {
                        Some((dir, name)) => (format!("{dir}/"), name.to_string()),
                        None => (String::new(), trimmed.to_string()),
                    };
                    file_rows.push(cascade_in(
                        row(format!("mention-{path}"), active)
                            .when(leaving.is_none(), |r| r.role(gpui::Role::ListBoxOption)
                                .aria_selected(active).aria_label(format!("{}, {}", if folder { "Folder" } else { "File" }, path)))
                            .child(
                                div()
                                    .flex_none()
                                    .text_color(c(t.text_muted))
                                    .child(Icon::for_path(&path).el(zpx(13.))),
                            )
                            .child(div().flex_1().min_w_0().truncate().text_color(c(t.text)).child(if folder {
                                format!("{name}/")
                            } else {
                                name
                            }))
                            .when(!dir.is_empty(), |r| r.child(div().min_w_0().max_w(zpx(152.)).truncate()
                                .t_caption().text_color(c(t.text_faint)).child(dir)))
                            .on_click(accept),
                    ));
                }
            }
        }
        let mut items: Vec<AnyElement> = Vec::new();
        let width = if mention.slash {
            // `/`: the harness's commands and skills, nothing else.
            let harness = self.slash_harness();
            let name = self
                .harnesses
                .iter()
                .find(|h| h.id == harness)
                .map(|h| h.display_name.clone())
                .unwrap_or(harness);
            items.push(menu_label(format!("Commands & skills · {name}"), t).into_any_element());
            if !self.commands.contains_key(&self.commands_key()) {
                items.extend(skeleton_rows("mention-cmd-skel", 4, t, reduced));
            } else if command_rows.is_empty() {
                items.push(
                    menu_label(
                        if mention.query.is_empty() {
                            "None found for this harness"
                        } else {
                            "No matches"
                        },
                        t,
                    )
                    .into_any_element(),
                );
            }
            items.extend(command_rows);
            420.
        } else {
            // Match the keyboard's flattened order; headings are never options.
            // Only populated groups are shown.
            let mut groups = Vec::new();
            let mut group = |label: String, rows: Vec<AnyElement>| {
                if rows.is_empty() {
                    return;
                }
                if !groups.is_empty() {
                    groups.push(div().flex_none().h(zpx(5.)).into_any_element());
                }
                groups.push(menu_label(label, t).into_any_element());
                groups.extend(rows);
            };
            group("Teammates".into(), bot_rows);
            if self.design_frames_panel_visible() {
                group("Design board".into(), frame_rows);
                if let Some((_, project)) = &self.issue_repo {
                    if self.repo_issues.is_none() {
                        issue_rows.extend(skeleton_rows("mention-issue-skel", 2, t, reduced));
                    }
                    group(format!("Issues · {}", project.name), issue_rows);
                }
                if has_files && loading {
                    file_rows.extend(skeleton_rows("mention-file-skel", 2, t, reduced));
                }
                group(project_label.unwrap_or_else(|| "Files and folders".into()), file_rows);
            } else {
                if let Some((_, project)) = &self.issue_repo {
                    if self.repo_issues.is_none() {
                        issue_rows.extend(skeleton_rows("mention-issue-skel", 2, t, reduced));
                    }
                    group(format!("Issues · {}", project.name), issue_rows);
                }
                if has_files && loading {
                    file_rows.extend(skeleton_rows("mention-file-skel", 2, t, reduced));
                }
                group(project_label.unwrap_or_else(|| "Files and folders".into()), file_rows);
                group("Design board".into(), frame_rows);
            }
            items.push(div().id("mention-options")
                .when(leaving.is_none(), |r| r.role(gpui::Role::ListBox).aria_label("Mention suggestions"))
                .flex_none().w_full().flex().flex_col().children(groups).into_any_element());
            380.
        };
        let dismiss = cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
            this.mention = None;
            cx.notify();
        });
        floating_menu_at(
            "mention-menu",
            t,
            width,
            true,
            leaving,
            reduced,
            dismiss,
            items,
        )
    }

    /// Why the new chat could not be created, under the composer, until
    /// dismissed or the next attempt.
    fn render_create_error(&self, t: Tokens, cx: &mut Context<Self>) -> Option<AnyElement> {
        let message = self.create_error.clone()?;
        Some(
            div()
                .id("create-chat-error")
                .mt_2()
                .w_full()
                .px_3()
                .py_1p5()
                .rounded(crate::style::r_md())
                .bg(c(crate::style::with_alpha(t.danger, 0x1A)))
                .border_1()
                .border_color(c(crate::style::with_alpha(t.danger, 0x66)))
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .t_small()
                .text_color(c(t.text))
                .child(
                    div()
                        .flex_none()
                        .text_color(c(t.danger))
                        .child(Icon::Alert.el(zpx(13.))),
                )
                .child(div().flex_1().min_w_0().child(message))
                .child(
                    div()
                        .id("create-chat-error-dismiss")
                        .flex_none()
                        .cursor_pointer()
                        .text_color(c(t.text_faint))
                        .hover(|s| s.text_color(c(t.text)))
                        .child("Dismiss")
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.create_error = None;
                            cx.notify();
                        })),
                )
                .into_any_element(),
        )
    }

    /// Where the new chat will run (folder, branch) and, optionally, the
    /// GitLab repo its issue lives in. Right-aligned above the hero composer.
    fn render_hero_targets(
        &mut self,
        open: Option<Picker>,
        window: &gpui::Window,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (space_name, space_path) = self
            .state
            .target_space_for_new_session()
            .map(|s| (s.name.clone(), s.path.clone()))
            .unwrap_or_else(|| {
                if self.state.new_chat_no_project {
                    ("No project".into(), String::new())
                } else {
                    ("Choose folder".into(), String::new())
                }
            });
        let space = self.projects.folder_chip(
            (!space_path.is_empty()).then_some(space_path.as_str()),
            space_name,
        );
        // While a new folder's branches load, the previous label holds
        // (dimmed), so a folder change is one roll: old branch → new branch.
        let branch_label = self.state.branch_chip_label().unwrap_or_else(|| {
            if self.branch_label.now.is_empty() {
                "Branch".into()
            } else {
                self.branch_label.now.clone()
            }
        });
        let branch_label = self.branch_chip_label(branch_label, window);
        let divider = || div().w(zpx(1.)).h(zpx(14.)).flex_none().bg(c(t.border));
        target_tab_slot(
            target_tab(t)
                .child(self.picker_chip(
                    Picker::Folder, "folder-picker-btn", Some(Icon::Folder),
                    space.into_any_element(), 160., open, t, cx,
                ))
                .child(divider())
                .child(self.picker_chip(
                    Picker::Branch,
                    "branch-picker-btn",
                    Some(Icon::Branch),
                    branch_label,
                    BRANCH_LABEL_MAX,
                    open,
                    t,
                    cx,
                )),
        )
        .into_any_element()
    }

    pub(super) fn project_branch_picker(
        &mut self,
        t: Tokens,
        window: &gpui::Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let label = self.state.branch_chip_label().unwrap_or_else(|| "Branch".into());
        let label = self.branch_chip_label(label, window);
        self.picker_chip(
            Picker::Branch,
            "branch-picker-btn",
            Some(Icon::Branch),
            label,
            BRANCH_LABEL_MAX,
            self.open_picker(),
            t,
            cx,
        ).into_any_element()
    }

    /// One picked reference as a card: a document icon and `#33 Title` for
    /// an issue, the kind's icon and name for a file, folder, command or
    /// skill. It fades in; its × folds it away in place (fading as its width
    /// closes, so what follows slides over).
    fn ref_chip(&self, item: super::MentionItem, t: Tokens, cx: &mut Context<Self>) -> AnyElement {
        use gpui::AnimationExt as _;
        let reduced = self.reduced();
        let leaving = &self.refs_leaving;
        let widths = self.chip_widths.clone();
        let key = item.key();
        let live_frame_state = if let super::MentionItem::Frame(ref frame) = item {
            let owner = self.current_chat.as_deref();
            let live = owner
                .and_then(|chat| self.existing_design_editor(chat))
                .map(|editor| editor.read(cx).composer_node(owner.unwrap(), frame.target_node_id()));
            Some((frame.clone(), live))
        } else {
            None
        };
        let is_stale_frame = matches!(live_frame_state, Some((_, Some(None))));
        let frame_for_hover = live_frame_state.as_ref().map(|(frame, live)| {
            live.as_ref().and_then(|opt| opt.as_ref()).unwrap_or(frame).clone()
        });
        let (icon, tint, tag, label) = match &item {
            super::MentionItem::Frame(frame) => {
                let effective = live_frame_state
                    .as_ref()
                    .and_then(|(_, live)| live.as_ref().and_then(|opt| opt.as_ref()))
                    .unwrap_or(frame);
                let label = if effective.is_nested()
                    && let Some(ref parent) = effective.frame_name
                {
                    format!("{parent} › {}", effective.name)
                } else {
                    effective.name.clone()
                };
                (
                    super::frame_mentions::node_icon(effective)
                        .el(zpx(13.))
                        .into_any_element(),
                    if is_stale_frame { t.warning } else { t.info },
                    None,
                    label,
                )
            }
            super::MentionItem::Command(cmd) => (
                (if cmd.skill { Icon::Brain } else { Icon::Tool })
                    .el(zpx(13.))
                    .into_any_element(),
                t.text_muted,
                None,
                cmd.name.clone(),
            ),
            super::MentionItem::Issue(i) => (
                Icon::FileText.el(zpx(13.)).into_any_element(),
                t.success,
                Some(format!("#{}", i.iid)),
                i.title.clone(),
            ),
            super::MentionItem::Bot(bot) => (
                crate::teammate_avatar::render_bot_avatar(
                    &bot.id,
                    bot.appearance,
                    self.bot_avatar_path(bot).as_deref(),
                    bot.is_creator(),
                    crate::teammate_avatar::BotMood::Idle,
                    16.,
                    self.clock_epoch,
                    t,
                    reduced,
                ),
                t.text_muted,
                None,
                bot.name.clone(),
            ),
            super::MentionItem::Path(path) => {
                let name = path
                    .trim_end_matches('/')
                    .rsplit('/')
                    .next()
                    .unwrap_or(path);
                let folder = path.ends_with('/');
                (
                    Icon::for_path(path).el(zpx(13.)).into_any_element(),
                    if folder { t.accent } else { t.text_muted },
                    None,
                    if folder {
                        format!("{name}/")
                    } else {
                        name.to_string()
                    },
                )
            }
        };
        let exit = leaving.get(&key).copied();
        let width = widths.borrow().get(&key).copied();
        let remove = item;
        let is_design_chip = frame_for_hover.is_some();
        let hover_frame = frame_for_hover.clone();
        let click_frame = frame_for_hover.clone();
        let chip = div()
            .id(gpui::ElementId::Name(format!("ref-{key}").into()))
            .relative()
            .flex_none()
            .h(zpx(22.))
            .max_w(zpx(320.))
            // Folding: hold the width it had so the contents don't reflow.
            .when_some(width.filter(|_| exit.is_some()), |d, w| d.w(px(w)))
            .pl_2()
            .pr_1()
            .flex()
            .flex_row()
            .items_center()
            .gap_1p5()
            .rounded(crate::style::r_md())
            .bg(if is_design_chip {
                c(tint).opacity(if is_stale_frame { 0.14 } else { 0.10 })
            } else {
                c(t.surface)
            })
            .border_1()
            .border_color(if is_design_chip {
                c(tint).opacity(if is_stale_frame { 0.45 } else { 0.24 })
            } else {
                c(t.border)
            })
            .t_small()
            .when_some(hover_frame, |d, hf| {
                d.on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    this.set_design_hover_highlight((*hovered).then_some(&hf), cx);
                }))
            })
            .when_some(click_frame.filter(|_| !is_stale_frame), |d, cf| {
                d.cursor_pointer().on_click(cx.listener(move |this, _, window, cx| {
                    this.open_design_frame_result(&cf, window, cx);
                }))
            })
            .child(div().flex_none().text_color(c(tint)).child(icon))
            .children(tag.map(|tag| div().flex_none().text_color(c(t.text_faint)).child(tag)))
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_color(c(if is_design_chip { tint } else { t.text }))
                    .when(is_stale_frame, |d| d.line_through())
                    .child(label),
            )
            .child(
                div()
                    .id(gpui::ElementId::Name(format!("ref-remove-{key}").into()))
                    .flex_none()
                    .size(zpx(18.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(zpx(4.))
                    .cursor_pointer()
                    .text_color(c(t.text_faint))
                    .hover(|d| d.text_color(c(t.text)))
                    .hover_fade(c(t.hover), None)
                    .child(Icon::Close.sized(crate::icons::IconSize::Xs))
                    .when(exit.is_none(), |d| {
                        d.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.remove_ref(remove.clone(), cx)
                        }))
                    }),
            )
            // Its painted width, for the fold when it leaves.
            .when(exit.is_none(), |d| {
                let (widths, key) = (widths.clone(), key.clone());
                d.child(
                    gpui::canvas(
                        move |bounds, _, _| {
                            widths
                                .borrow_mut()
                                .insert(key.clone(), f32::from(bounds.size.width));
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .inset_0(),
                )
            });
        match exit {
            None => crate::motion::appear(
                chip,
                gpui::ElementId::Name(format!("ref-in-{key}").into()),
                crate::motion::BASE,
                4.,
                reduced,
            )
            .into_any_element(),
            Some(n) => {
                let full = width.unwrap_or(160.);
                div()
                    .flex_none()
                    .overflow_hidden()
                    .child(chip)
                    .with_animation(
                        gpui::ElementId::Name(format!("ref-out-{key}-{n}").into()),
                        gpui::Animation::new(crate::motion::SLOW)
                            .with_easing(crate::motion::ease_out),
                        move |el, d| {
                            // Gone from sight in the first half; the space closes
                            // over the whole run, taking the gap after it too.
                            el.opacity((1. - d * 1.8).max(0.))
                                .w(px(full * (1. - d)))
                                .mr(zpx(-CHIP_GAP * d))
                        },
                    )
                    .into_any_element()
            }
        }
    }

    /// Thumbnails of images waiting to be sent, with remove buttons. The row
    /// opens with the first image (or its spinner) and closes with the last,
    /// like the chips row, the last thumbnails staying put while it closes.
    fn render_pending_images(
        &mut self,
        t: Tokens,
        hero: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        use gpui::AnimationExt as _;
        let reduced = self.reduced();
        let closing = self.pending_images.is_empty() && self.attaching == 0;
        enum Tile<'a> {
            Ready(&'a super::PendingImage, Option<u64>),
            Preparing(uuid::Uuid, std::time::Instant, Option<std::sync::Arc<gpui::RenderImage>>),
        }
        let mut tiles: Vec<_> = if closing {&self.images_leaving} else {&self.pending_images}
            .iter()
            .map(|image| Tile::Ready(image, None))
            .collect();
        if !closing {
            tiles.extend(self.preparing_image_tiles().into_iter().map(|(id, at, px)| Tile::Preparing(id, at, px)));
            tiles.sort_unstable_by_key(|tile| match tile {
                Tile::Ready(image, _) => (image.visual.queued_at, image.visual.id),
                Tile::Preparing(id, at, _) => (*at, *id),
            });
            for (ix, image, n) in &self.images_folding {
                tiles.insert((*ix).min(tiles.len()), Tile::Ready(image, Some(*n)));
            }
        }
        if closing && (tiles.is_empty() || reduced) {
            return None;
        }

        let row = div().px_1().flex().flex_row().flex_wrap().gap_1p5()
            .children(tiles.into_iter().map(|tile| {
                let key = match &tile {
                    Tile::Ready(image, _) => image.visual.id,
                    Tile::Preparing(id, _, _) => *id,
                };
                let group = format!("composer-image-{key}");
                let slot = image_tile(t)
                    .id(gpui::ElementId::Name(group.clone().into()))
                    .hover_probe(group.clone())
                    .group(group.clone());
                let corner = || div()
                    .id("image-tile-action")
                    .role(gpui::Role::Button)
                    .absolute().top(zpx(3.)).right(zpx(3.)).size(zpx(18.))
                    .flex().items_center().justify_center().rounded_full()
                    .bg(gpui::rgba(0x000000A6)).text_color(gpui::rgb(0xFFFFFF))
                    .cursor_pointer().child(Icon::Close.sized(crate::icons::IconSize::Xs));
                match tile {
                    Tile::Preparing(id, started, preview) => slot
                        .child(image_loading_face(t, preview, reduced, true, started))
                        .child(reveal_on_hover("image-action-reveal", group.clone(), 0., 1.,
                            corner().aria_label("Cancel image preparation")
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    cx.stop_propagation();
                                    this.cancel_image_job(id, cx);
                                })),
                        ))
                        .into_any_element(),
                    Tile::Ready(image, exit) => {
                        let id = image.attachment.id.clone();
                        let path = image.path.clone();
                        let sharp = if let Some(sharp) = &image.visual.sharp {
                            gpui::img(sharp.clone())
                        } else {
                            gpui::img(path.clone())
                        };
                        let reveal = image.visual.reveal.as_ref().filter(|reveal| {
                            !reduced && !closing && exit.is_none()
                                && reveal.started.elapsed() < super::composer_images::IMAGE_TILE_REVEAL
                        });
                        let tile = slot.cursor_pointer()
                            .when(exit.is_none(), |d| {
                                d.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.open_lightbox(super::Lightbox::single_image(path.clone()), cx)
                                }))
                            })
                            .child(sharp.size_full().object_fit(gpui::ObjectFit::Cover))
                            .children(reveal.map(|reveal| {
                                // The decoded sprite is already underneath, so there is no
                                // flash or timed delay waiting on an asynchronous IMG asset.
                                let started = reveal.started;
                                let duration = super::composer_images::IMAGE_TILE_REVEAL;
                                image_loading_face(t, reveal.preview.clone(), false, false, image.visual.queued_at)
                                    .with_animation(
                                        "image-ready-handoff",
                                        gpui::Animation::new(duration.saturating_sub(started.elapsed())),
                                        move |el, _| {
                                            let phase = (started.elapsed().as_secs_f32() / duration.as_secs_f32()).min(1.);
                                            el.opacity(1. - crate::motion::ease_out(phase))
                                        },
                                    )
                            }))
                            .child(reveal_on_hover("image-action-reveal", group.clone(), 0., 1.,
                                corner().aria_label("Remove image")
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                        cx.stop_propagation();
                                        this.remove_image(&id, cx)
                                    })),
                            ));
                        if let Some(n) = exit {
                            // Gone from sight first, then fold its unchanged tile away.
                            div().flex_none().overflow_hidden().child(tile)
                                .with_animation(
                                    ("image-out", n as usize),
                                    gpui::Animation::new(crate::motion::SLOW).with_easing(crate::motion::ease_out),
                                    move |el, d| {
                                        el.opacity((1. - d * 1.8).max(0.))
                                            .w(zpx(56. * (1. - d)))
                                            .mr(zpx(-6. * d))
                                    },
                                )
                                .into_any_element()
                        } else {
                            tile.into_any_element()
                        }
                    }
                }
            }));
        let sized = move |el, p| reveal_row(el, p, 56. + 4., hero);
        let row = if reduced {
            row.pt_1().into_any_element()
        } else if closing {
            row.with_animation(
                ("images-row-out", self.images_gen as usize),
                gpui::Animation::new(crate::motion::SLOW).with_easing(crate::motion::ease_out),
                move |el, d| sized(el, 1. - d),
            )
            .into_any_element()
        } else {
            row.with_animation(
                ("images-row-in", self.images_row_gen as usize),
                gpui::Animation::new(crate::motion::BASE).with_easing(crate::motion::ease_out),
                move |el, d| if d >= 1. { el.pt_1() } else { sized(el, d) },
            )
            .into_any_element()
        };
        Some(row)
    }

    /// A chip that opens one picker; its menu floats above it.
    #[allow(clippy::too_many_arguments)]
    fn picker_chip(
        &mut self,
        picker: Picker,
        id: &'static str,
        icon: Option<Icon>,
        label: AnyElement,
        // The label's widest; past it, it ends in an ellipsis.
        max_label: f32,
        open: Option<Picker>,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let is_open = open == Some(picker);
        // These chips ride the hero panel's top edge, so their menus open
        // upward, clear of the composer instead of down over it.
        let phase = self.menu_phase(picker.menu_id(), is_open, cx);
        let closing = phase.flatten().is_some();
        let upward = self.projects.home.is_none();
        let menu = phase.map(|leaving| self.render_picker_menu(picker, leaving, upward, t, cx));
        // The chevron flips up while its menu shows: 180° on the entrance
        // curve opening, the quicker exit curve on close. Only the chip that
        // toggled animates, and never on plain load.
        let turn = std::f32::consts::PI;
        let chevron = Icon::ChevronDown.el(zpx(12.));
        let n = self.picker_chevron_gen[picker.slot()];
        let chevron: AnyElement = if self.reduced() || n == 0 || !(is_open || closing) {
            chevron
                .with_transformation(gpui::Transformation::rotate(gpui::radians(if is_open {
                    turn
                } else {
                    0.
                })))
                .into_any_element()
        } else {
            use gpui::AnimationExt as _;
            let (from, to) = if is_open { (0., turn) } else { (turn, 0.) };
            let duration = if is_open {
                crate::motion::BASE
            } else {
                crate::motion::FAST
            };
            chevron
                .with_animation(
                    gpui::ElementId::Name(format!("{}-chevron-{n}", picker.menu_id()).into()),
                    gpui::Animation::new(duration).with_easing(crate::motion::ease_out_strong),
                    move |icon, delta| {
                        icon.with_transformation(gpui::Transformation::rotate(gpui::radians(
                            from + (to - from) * delta,
                        )))
                    },
                )
                .into_any_element()
        };
        let shrink = if picker == Picker::Branch { 2. } else { 1. };
        let chip_bounds = self.picker_chip_bounds[picker.slot()].clone();
        div()
            .relative()
            .min_w_0()
            .flex_shrink(shrink)
            .child(
                gpui::canvas(move |b, _, _| chip_bounds.set(Some(b)), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
            .children(menu)
            .child(
                chip(id, t, is_open)
                    .min_w_0()
                    .overflow_hidden()
                    .when_some(icon, |d, icon| d.child(icon.el(zpx(13.)).flex_none()))
                    .child(
                        div()
                            .min_w_0()
                            .max_w(zpx(max_label))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(label),
                    )
                    .child(div().flex_none().text_color(c(t.text_faint)).child(chevron))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.open_picker_with_search(picker, window, cx)
                    })),
            )
    }

    /// The input in a box whose height eases to the text's as lines come and
    /// go (typing, a paste, a send clearing it), retargeting mid-move. The
    /// text keeps its own height inside, pinned to the top: lines already
    /// there hold still while new ones are revealed below (pinned to the
    /// bottom, a new line pushed them up at once, then they slid back down).
    /// Measured a frame late; a hero ↔ dock switch snaps (the drop has its
    /// own morph), as does reduced motion.
    fn ease_input_height(
        &mut self,
        input: gpui::Stateful<gpui::Div>,
        hero: bool,
        showing_suggestion: bool,
        window: &gpui::Window,
    ) -> gpui::Div {
        let now = std::time::Instant::now();
        let natural = self.composer_natural.clone();
        if self.composer_h_hero != hero {
            self.composer_h_hero = hero;
            self.composer_h = None;
            self.composer_line_h = 0.;
            natural.set(0.);
        }
        let measured = natural.get();
        if !showing_suggestion
            && measured > 0.
            && (self.composer_line_h == 0. || measured < self.composer_line_h)
        {
            self.composer_line_h = measured;
        }
        let reduced = self.reduced();
        if measured > 0. {
            match &mut self.composer_h {
                None => self.composer_h = Some(crate::motion::WidthTween::settled(measured)),
                Some(h) => {
                    h.retarget(measured, now, !reduced);
                }
            }
        }
        let measure = gpui::canvas(
            move |bounds, window, _| {
                let h = f32::from(bounds.size.height);
                if (natural.replace(h) - h).abs() >= 0.5 {
                    window.request_animation_frame();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0();
        let input = input.flex_none().child(measure);
        // Only editable text has the textarea's eight-row limit. Suggestions
        // use their natural height so the final word and badge stay visible.
        let cap = if showing_suggestion || self.composer_line_h <= 0. {
            f32::INFINITY
        } else {
            self.composer_line_h * COMPOSER_MAX_ROWS
        };
        match self.composer_h {
            // Held at the eased height even when settled: new text is measured
            // a frame late, and an unheld box showed it at full height for that
            // frame, then snapped back to ease open (the jiggle).
            Some(h) => {
                if h.animating(now) {
                    window.request_animation_frame();
                }
                div()
                    .h(px(h.value_at(now).min(cap)))
                    .overflow_hidden()
                    .child(input)
            }
            None => div()
                .when(cap.is_finite(), |d| d.max_h(px(cap)).overflow_hidden())
                .child(input),
        }
    }

    /// The branch chip's label, sized to its text (up to [`BRANCH_LABEL_MAX`],
    /// then an ellipsis). When the label changes its box eases from the old
    /// width to the new one (so the content-sized tab resizes smoothly) while
    /// the old label rolls out and the new one rolls in, like the model chip.
    /// Rapid changes retarget from the current width; reduced motion snaps.
    fn branch_chip_label(&mut self, label: String, window: &gpui::Window) -> AnyElement {
        use gpui::AnimationExt as _;
        let now = std::time::Instant::now();
        let reduced = self.reduced();
        let target = measure_small_label(window, &label).min(f32::from(zpx(BRANCH_LABEL_MAX)));
        let changed = label != self.branch_label.now;
        match &mut self.branch_chip_w {
            // First render: rest at the label's width, no growing from 0.
            None => self.branch_chip_w = Some(crate::motion::WidthTween::settled(target)),
            // Same text re-measured (zoom, font load): snap, don't animate.
            Some(w) => {
                w.retarget(target, now, changed && !reduced);
            }
        }
        if self.branch_label.commit(&label, now, !reduced) {
            self.branch_prev_w = self.branch_label_w;
        }
        self.branch_label_w = target;
        let width = self.branch_chip_w.expect("set above");

        let roll = self.branch_label.roll as usize;
        let rolling = roll > 0 && !reduced;
        let anim =
            || gpui::Animation::new(crate::motion::SLOW).with_easing(crate::motion::ease_out);
        // The width eases on an empty spacer; the labels are absolute
        // siblings over it. They must not be children of the width
        // animation: gpui keys an animation's children under its id, so a
        // new width generation, or the wrapper going away when the tween
        // ends, would reset the roll and play it again.
        let moving = width.animating(now) && !reduced;
        let spacer = div().h(zpx(ROLL_H));
        let spacer = if moving {
            let (from, to) = (width.from, width.to);
            spacer
                .with_animation(
                    ("branch-chip-w", width.generation as usize),
                    anim(),
                    move |el, d| el.w(px(from + (to - from) * d)),
                )
                .into_any_element()
        } else {
            spacer.w(px(width.to)).into_any_element()
        };
        let line = |text: String, w: f32| {
            div()
                .absolute()
                .left_0()
                .top_0()
                .h_full()
                .w(px(w))
                .flex()
                .items_center()
                .overflow_hidden()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(text),
                )
        };
        let now_line = |text: String| line(text, target).when(!moving, |d| d.max_w_full());
        let frame = div()
            .relative()
            .flex_shrink(1.)
            .min_w_0()
            .max_w_full()
            .h(zpx(ROLL_H))
            .overflow_hidden()
            .child(spacer);
        if !rolling {
            return frame.child(now_line(label)).into_any_element();
        }
        frame
            .child(now_line(label).with_animation(
                ("branch-chip-roll", roll * 2 + 1),
                anim(),
                |el, d| el.top(zpx(ROLL_TRAVEL * (1. - d))).opacity(d),
            ))
            .child(
                line(self.branch_label.prev.clone(), self.branch_prev_w).with_animation(
                    ("branch-chip-roll", roll * 2),
                    anim(),
                    |el, d| {
                        // Gone by two thirds of the way, so the two labels never pile up.
                        el.top(zpx(-ROLL_TRAVEL * d))
                            .opacity((1. - d * 1.5).max(0.))
                    },
                ),
            )
            .into_any_element()
    }

    fn permission_chip(
        &mut self,
        hero: bool,
        compact: bool,
        t: Tokens,
        window: &gpui::Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Div> {
        let permission_chip_bounds = self.permission_chip_bounds.clone();
        let show_permission_timing = !hero && self.current_chat.is_some();
        (self.permission_modes().len() > 1).then(|| {
            let is_open = self.show_permission_menu;
            let menu = self
                .menu_phase(PERMISSION_MENU_ID, is_open, cx)
                .map(|leaving| self.render_permission_menu(leaving, show_permission_timing, t, cx));
            let planning = self.plan_on();
            let full_access = !planning && self.effective_permission() == PermissionMode::FullAccess;
            let label = if planning {
                div()
                    .flex()
                    .items_center()
                    .whitespace_nowrap()
                    .text_color(c(t.accent))
                    .child(Icon::ListChecks.el(zpx(PERMISSION_ICON)))
                    .child(div().ml(zpx(PERMISSION_GAP)).child("Plan"))
                    .into_any_element()
            } else {
                self.permission_roll_label("composer-permission-chip-roll", window, compact)
            };
            div()
                .relative()
                .flex_none()
                .child(
                    gpui::canvas(
                        move |bounds, _, _| {
                            permission_chip_bounds.set(Some(bounds));
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .size_full(),
                )
                .children(menu)
                .child(
                    chip_with_tone("permission-picker-btn", t, is_open, full_access)
                        .child(label)
                        .child(
                            Icon::ChevronDown.el(zpx(10.)).text_color(if full_access {
                                c(t.danger).opacity(0.75)
                            } else {
                                c(t.text_faint)
                            }),
                        )
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            if this.menu_just_dismissed(PERMISSION_MENU_ID) {
                                return;
                            }
                            let open = !this.show_permission_menu;
                            this.set_picker(None, cx);
                            this.show_permission_menu = open;
                            cx.notify();
                        })),
                )
        })
    }

    fn render_permission_menu(
        &mut self,
        leaving: Option<u64>,
        show_permission_timing: bool,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let reduced = self.reduced();
        let current = self.effective_permission();
        let planning = self.plan_on();
        let mut items = vec![menu_label("Permissions", t).into_any_element()];
        let external = self.selected_harness_is_external();
        if self.selected_harness_supports_plan() {
            items.push(
                menu_item("permission-plan", t, true, planning)
                    .child(Icon::ListChecks.el(zpx(PERMISSION_ICON)))
                    .child(div().flex_1().child("Plan"))
                    .child(
                        div()
                            .flex_none()
                            .text_color(c(t.text_faint))
                            .child("Explore, clarify, then plan"),
                    )
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.select_plan(cx);
                        this.close_permission_menu(cx);
                    }))
                    .into_any_element(),
            );
        }
        items.extend(self.permission_modes().to_vec().into_iter().map(|mode| {
            menu_item(
                format!("permission-{}", mode.as_str()),
                t,
                true,
                !planning && mode == current,
            )
            .child(permission_icon(mode).el(zpx(PERMISSION_ICON)))
            .child(div().flex_1().child(composer_permission_label(mode, external)))
            .child(
                div()
                    .flex_none()
                    .text_color(c(t.text_faint))
                    .child(match (external, mode) {
                        (true, PermissionMode::Ask) => "Review agent requests",
                        (true, PermissionMode::FullAccess) => "Approve agent requests",
                        _ => permission_detail(mode),
                    }),
            )
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.select_permission(mode, cx);
                this.close_permission_menu(cx);
            }))
            .into_any_element()
        }));
        if show_permission_timing {
            items.push(menu_separator(t).mx_2().into_any_element());
            items.push(
                div()
                    .px_2()
                    .pt(zpx(3.))
                    .pb(zpx(6.))
                    .t_caption()
                    .text_color(c(t.text_muted))
                    .child("Applies at the next tool check, even mid-run.")
                    .into_any_element(),
            );
        }
        let dismiss = cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
            this.note_menu_dismissed(PERMISSION_MENU_ID);
            this.close_permission_menu(cx);
        });
        let (anchor, at) = match self.permission_chip_bounds.get() {
            Some(b) => (
                gpui::Anchor::BottomLeft,
                Some(gpui::point(b.left(), b.top())),
            ),
            None => (gpui::Anchor::BottomLeft, None),
        };
        super::floating_menu_positioned(
            PERMISSION_MENU_ID,
            t,
            300.,
            anchor,
            at,
            true,
            leaving,
            reduced,
            dismiss,
            items,
        )
    }

    /// The model chip's label rolls when the model changes. The old label
    /// slides out and fades as the new one slides
    /// in, upward for a model later in the list, downward for an earlier one.
    /// The chip's width eases to the new label's full width (see
    /// [`ChipWidth`]); only a row out of room squeezes it.
    fn model_roll_label(
        &mut self,
        id: &'static str,
        window: &gpui::Window,
        cap: Option<f32>,
        t: Tokens,
    ) -> AnyElement {
        let current = self.model_chip_parts();
        // Logo (13 px) + gap (6 px).
        let prefix_w = current.0.as_deref().map_or(0., |_| f32::from(zpx(13. + 6.)));
        let target = prefix_w + measure_label(window, &current.1, gpui::FontWeight::MEDIUM);
        let target = cap.map(|cap| target.min(cap)).unwrap_or(target);
        let prev = (self.model_prev_provider.clone(), self.model_prev.clone());
        let (roll, up) = (self.model_roll, self.model_roll_up);
        let line = move |(prov, text): (Option<String>, String)| {
            div()
                .h_full()
                .flex()
                .flex_row()
                .items_center()
                .gap(zpx(6.))
                .overflow_hidden()
                .when_some(prov, |d, p| {
                    d.child(super::model_picker::provider_mark(
                        &p,
                        13.,
                        c(t.text_muted),
                        t,
                    ))
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(text),
                )
        };
        let key = match &current.0 {
            Some(p) => format!("{p}/{}", current.1),
            None => current.1.clone(),
        };
        self.chip_label(
            ChipLabel::Model,
            id,
            &key,
            target,
            roll,
            up,
            line(current),
            line(prev),
        )
    }

    /// The permission chip's icon and name, rolling on a change like the
    /// model chip: upward toward Full access, downward toward Ask.
    fn permission_roll_label(
        &mut self,
        id: &'static str,
        window: &gpui::Window,
        icon_only: bool,
    ) -> AnyElement {
        let external = self.selected_harness_is_external();
        let row = move |mode: PermissionMode| {
            div()
                .flex()
                .items_center()
                .whitespace_nowrap()
                .child(permission_icon(mode).el(zpx(PERMISSION_ICON)))
                .when(!icon_only, |d| {
                    d.child(
                        div()
                            .ml(zpx(PERMISSION_GAP))
                            .child(composer_permission_label(mode, external)),
                    )
                })
        };
        let current = self.effective_permission();
        let prev = self.permission_prev;
        let target = if icon_only {
            f32::from(zpx(PERMISSION_ICON))
        } else {
            f32::from(zpx(PERMISSION_ICON + PERMISSION_GAP))
                + measure_label(
                    window,
                    composer_permission_label(current, external),
                    gpui::FontWeight::NORMAL,
                )
        };
        let rank = |m: PermissionMode| PermissionMode::ALL.iter().position(|x| *x == m);
        let up = rank(current) >= rank(prev);
        let roll = self.permission_roll;
        let key = if icon_only {
            format!("icon:{}", current.as_str())
        } else {
            current.as_str().to_string()
        };
        self.chip_label(
            ChipLabel::Permission,
            id,
            &key,
            target,
            roll,
            up,
            row(current),
            row(prev),
        )
    }

    /// The effort chip's label rolls directionally when the selected effort changes.
    fn effort_roll_label(
        &mut self,
        id: &'static str,
        current: String,
        window: &gpui::Window,
        t: Tokens,
    ) -> AnyElement {
        let target = measure_label(window, &current, gpui::FontWeight::NORMAL);
        let prev = self.effort_prev.clone();
        let (roll, up) = (self.effort_roll, self.effort_roll_up);
        let line = move |text: String| {
            div()
                .h_full()
                .flex()
                .items_center()
                .whitespace_nowrap()
                .text_color(c(t.text_muted))
                .child(text)
        };
        self.chip_label(
            ChipLabel::Effort,
            id,
            &current,
            target,
            roll,
            up,
            line(current.clone()),
            line(prev),
        )
    }

    /// A chip label whose width eases on an empty spacer while the labels
    /// roll over it as absolute layers, like the branch chip: gpui keys an
    /// animation's children under its id, so labels inside the width
    /// animation would replay their roll on every width generation.
    #[allow(clippy::too_many_arguments)]
    fn chip_label(
        &mut self,
        which: ChipLabel,
        id: &'static str,
        text: &str,
        target: f32,
        roll: u64,
        up: bool,
        now_el: gpui::Div,
        old_el: gpui::Div,
    ) -> AnyElement {
        use gpui::AnimationExt as _;
        let reduced = self.reduced();
        let now = std::time::Instant::now();
        let slot = match which {
            ChipLabel::Model => &mut self.model_chip_w,
            ChipLabel::Effort => &mut self.effort_chip_w,
            ChipLabel::Permission => &mut self.permission_chip_w,
        };
        slot.update(text, target, now, !reduced);
        let (width, prev_w) = (slot.tween.expect("set by update"), slot.prev_w);
        let anim =
            || gpui::Animation::new(crate::motion::SLOW).with_easing(crate::motion::ease_out);
        let moving = width.animating(now) && !reduced;
        let spacer = div().h(zpx(ROLL_H));
        let spacer = if moving {
            let (from, to) = (width.from, width.to);
            spacer
                .with_animation(
                    (which.width_id(), width.generation as usize),
                    anim(),
                    move |el, d| el.w(px(from + (to - from) * d)),
                )
                .into_any_element()
        } else {
            spacer.w(px(width.to)).into_any_element()
        };
        let layer = |el: gpui::Div, w: f32| {
            el.absolute()
                .left_0()
                .top_0()
                .h_full()
                .w(px(w))
                .overflow_hidden()
        };
        // At rest the label is held to the frame, so a frame squeezed by its
        // row ends the text in an ellipsis; while the width eases, the label
        // keeps its own width and the frame reveals it.
        let now_layer = |el: gpui::Div| layer(el, target).when(!moving, |d| d.max_w_full());
        // Shrinks only when its row lets it (the model chip, out of room).
        let frame = div()
            .relative()
            .flex_shrink(1.)
            .min_w_0()
            .h(zpx(ROLL_H))
            .overflow_hidden()
            .child(spacer);
        if roll == 0 || reduced {
            return frame.child(now_layer(now_el)).into_any_element();
        }
        let travel = if up { ROLL_TRAVEL } else { -ROLL_TRAVEL };
        let n = roll as usize;
        frame
            .child(
                now_layer(now_el).with_animation((id, n * 2 + 1), anim(), move |el, d| {
                    el.top(zpx(travel * (1. - d))).opacity(d)
                }),
            )
            .child(
                layer(old_el, prev_w).with_animation((id, n * 2), anim(), move |el, d| {
                    // Gone by two thirds of the way, so the two labels never pile up.
                    el.top(zpx(-travel * d)).opacity((1. - d * 1.5).max(0.))
                }),
            )
            .into_any_element()
    }

    /// The search box at the top of a hero picker's menu.
    pub(super) fn picker_search_box(&self, icon: Icon, t: Tokens) -> AnyElement {
        // Borderless, on the rows' inset, with a hairline under it: the
        // field reads as the menu's first row, not a box inside it. flex_none
        // so the scrolling panel never squeezes it below its height.
        div()
            .flex_none()
            .h(zpx(32.))
            .mb_1()
            .px_2()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(c(t.border))
            .t_small()
            .child(
                div()
                    .w(zpx(14.))
                    .flex_none()
                    .flex()
                    .justify_center()
                    .text_color(c(t.text_faint))
                    .child(icon.el(zpx(14.))),
            )
            .child(div().flex_1().min_w_0().child(self.picker_filter.clone()))
            .into_any_element()
    }

    /// A picker's menu; `leaving` renders its exit.
    /// `up`: opens above its anchor (the composer's bottom-row chips); the
    /// hero's folder / branch / repo chips open below.
    pub(super) fn render_picker_menu(
        &mut self,
        picker: Picker,
        leaving: Option<u64>,
        up: bool,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut items: Vec<AnyElement> = Vec::new();
        let id = picker.menu_id();
        let width = match picker {
            Picker::Folder => {
                let query = self.picker_query.clone();
                items.push(self.picker_search_box(Icon::Folder, t));
                items.extend(self.project_picker_rows(t, cx));
                let current = self.state.target_space_for_new_session();
                let is_no_project = |s: &crate::state::SpaceItem| self.state.is_scratch_space(s);
                let none_current =
                    self.state.new_chat_no_project || current.as_ref().is_some_and(&is_no_project);
                let current = current.map(|s| s.id);
                let mut spaces: Vec<_> = self
                    .state
                    .spaces
                    .values()
                    .filter(|s| {
                        !s.tombstoned
                            && s.device_id == self.state.local_device_id
                            && !is_no_project(s)
                    })
                    .cloned()
                    .collect();
                spaces.sort_by_key(|s| std::cmp::Reverse(s.created_at));
                let limit = if query.is_empty() {
                    MENU_ROWS
                } else {
                    MENU_SEARCH_ROWS
                };
                let (rows, more) = filter_rows(&spaces, &query, limit, |s| {
                    [s.name.as_str(), s.path.as_str()]
                });
                self.prefetch_branches(rows.iter().map(|s| s.path.clone()).collect(), cx);
                items.push(
                    menu_label(
                        if query.is_empty() {
                            "Recent folders"
                        } else {
                            "Matches"
                        },
                        t,
                    )
                    .into_any_element(),
                );
                if rows.is_empty() {
                    items.push(if spaces.is_empty() && query.is_empty() {
                        super::menu_empty_row(Icon::History, "No recent folders", t)
                            .into_any_element()
                    } else {
                        menu_label(
                            if spaces.is_empty() {
                                "No folders yet"
                            } else {
                                "No folders match"
                            },
                            t,
                        )
                        .into_any_element()
                    });
                }
                for space in rows {
                    let id = space.id.clone();
                    let row = menu_item(
                        format!("folder-{}", space.id),
                        t,
                        true,
                        self.projects.picked.is_none() && current.as_deref() == Some(&space.id),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_color(c(t.text))
                            .child(space.name.clone()),
                    )
                    .child(faint_path(space.path.clone(), t))
                    .on_click(cx.listener(
                        move |this, _: &ClickEvent, _, cx| {
                            this.state.new_chat_no_project = false;
                            this.state.new_chat_space = Some(id.clone());
                            this.projects.picked = None;
                            this.state.reset_branch_for_folder();
                            this.create_error = None;
                            this.set_picker(None, cx);
                        },
                    ));
                    items.push(row.into_any_element());
                }
                if more > 0 {
                    items.push(menu_label(more_hint(more, &query), t).into_any_element());
                }
                items.push(menu_separator(t).into_any_element());
                items.push(
                    menu_item("folder-none", t, true, none_current)
                        .child("No project")
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.set_picker(None, cx);
                            this.use_no_project_for_new_chat(cx);
                        }))
                        .into_any_element(),
                );
                items.push(
                    menu_item("folder-choose", t, true, false)
                        .child("Choose folder")
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.set_picker(None, cx);
                            this.pick_folder_for_new_chat(cx);
                        }))
                        .into_any_element(),
                );
                320.
            }
            Picker::Repo => {
                let reduced = self.reduced();
                items.push(self.picker_search_box(Icon::GitLab, t));
                let current = self
                    .issue_repo
                    .as_ref()
                    .map(|(host, p)| (host.clone(), p.id));
                items.push(
                    menu_item("repo-none", t, true, current.is_none())
                        .child("None")
                        .child(
                            div()
                                .t_small()
                                .text_color(c(t.text_faint))
                                .child("issue repo is optional"),
                        )
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.set_picker(None, cx);
                            this.select_issue_repo(None, cx);
                        }))
                        .into_any_element(),
                );
                match self.repo_projects.clone() {
                    None => items.extend(skeleton_rows("repo", 4, t, reduced)),
                    Some(Err(err)) => items.push(
                        menu_label(format!("Couldn't load projects: {err}"), t).into_any_element(),
                    ),
                    Some(Ok(projects)) if projects.is_empty() => items.push(
                        menu_label("Connect GitLab in Settings to pick a repo", t)
                            .into_any_element(),
                    ),
                    Some(Ok(projects)) => {
                        let query = self.picker_query.clone();
                        let limit = if query.is_empty() {
                            MENU_ROWS
                        } else {
                            MENU_SEARCH_ROWS
                        };
                        let (rows, more) = super::gitlab::filter_projects(&projects, &query, limit);
                        items.push(
                            menu_label(
                                if query.is_empty() {
                                    "Recent"
                                } else {
                                    "Matches"
                                },
                                t,
                            )
                            .into_any_element(),
                        );
                        if rows.is_empty() {
                            items.push(menu_label("No repos match", t).into_any_element());
                        }
                        for (host, project) in rows {
                            let selected = current.as_ref() == Some(&(host.clone(), project.id));
                            let pick = (host.clone(), project.clone());
                            let row =
                                menu_item(format!("repo-{host}-{}", project.id), t, true, selected)
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_color(c(t.text))
                                            .child(project.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .t_small()
                                            .text_color(c(t.text_faint))
                                            .child(project.path.clone()),
                                    )
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                        this.set_picker(None, cx);
                                        this.select_issue_repo(Some(pick.clone()), cx);
                                    }));
                            items.push(row.into_any_element());
                        }
                        if more > 0 {
                            items.push(menu_label(more_hint(more, &query), t).into_any_element());
                        }
                    }
                }
                320.
            }
            Picker::Model => {
                let (all, width) = self.render_model_menu(std::mem::take(&mut items), t, cx);
                items = all;
                width
            }
            Picker::Branch => {
                let (reduced, query) = (self.reduced(), self.picker_query.clone());
                let (selected, current, branches, loading, detached) = (
                    self.state.selected_branch.clone(),
                    self.state.current_branch.clone(),
                    self.state.available_branches.clone(),
                    self.branches_loading,
                    self.state.detached_head.clone(),
                );
                items.push(self.picker_search_box(Icon::Branch, t));
                if loading && branches.is_empty() {
                    items.extend(skeleton_rows("branch", 4, t, reduced));
                } else if branches.is_empty() {
                    items.push(menu_label("No branches (not a git repo?)", t).into_any_element());
                } else {
                    let limit = if query.is_empty() {
                        MENU_ROWS
                    } else {
                        MENU_SEARCH_ROWS
                    };
                    let (rows, more) = filter_rows(&branches, &query, limit, |b| [b.as_str()]);
                    if let Some(sha) = detached.filter(|_| query.is_empty()) {
                        items.push(
                            menu_label(format!("HEAD detached at {sha}"), t).into_any_element(),
                        );
                    }
                    items.push(
                        menu_label(
                            if query.is_empty() {
                                "Branches"
                            } else {
                                "Matches"
                            },
                            t,
                        )
                        .into_any_element(),
                    );
                    if rows.is_empty() {
                        items.push(menu_label("No branches match", t).into_any_element());
                    }
                    for name in rows {
                        let pick = name.clone();
                        let is_current = current.as_deref() == Some(name.as_str());
                        let row = menu_item(
                            format!("branch-option-{name}"),
                            t,
                            true,
                            selected.as_deref() == Some(name.as_str()),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .child(name.clone()),
                        )
                        // The checked-out branch: listed first, tagged.
                        .when(is_current, |d| {
                            d.child(
                                div()
                                    .flex_none()
                                    .px_1p5()
                                    .rounded(crate::style::r_sm())
                                    .bg(c(t.hover))
                                    .t_caption()
                                    .text_color(c(t.text_faint))
                                    .child("current"),
                            )
                        })
                        .on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| {
                                this.state.set_branch(Some(pick.clone()));
                                this.create_error = None;
                                this.set_picker(None, cx);
                            },
                        ));
                        items.push(row.into_any_element());
                    }
                    if more > 0 {
                        items.push(menu_label(more_hint(more, &query), t).into_any_element());
                    }
                }
                300.
            }
        };
        let dismiss = cx.listener(move |this, _: &gpui::MouseDownEvent, _, cx| {
            this.note_menu_dismissed(picker.menu_id());
            this.set_picker(None, cx);
        });
        if picker == Picker::Model {
            // Pin the horizontal anchor across model and effort changes.
            if self.model_menu.anchor_at.is_none() {
                self.model_menu.anchor_at = self
                    .model_chip_bounds
                    .get()
                    .map(|b| gpui::point(b.left().round(), (b.top() - zpx(5.)).round()));
            }
            let (anchor, at) = match self.model_menu.anchor_at {
                Some(mut at) => {
                    // Preserve horizontal alignment while tracking a moving composer.
                    if let Some(bounds) = self.model_chip_bounds.get() {
                        at.y = (bounds.top() - zpx(5.)).round();
                    }
                    (gpui::Anchor::BottomLeft, Some(at))
                }
                None => (
                    if up {
                        gpui::Anchor::BottomLeft
                    } else {
                        gpui::Anchor::TopLeft
                    },
                    None,
                ),
            };
            return super::model_picker::model_menu_shell(
                id,
                t,
                width,
                self.model_menu.has_usage,
                anchor,
                at,
                up,
                leaving.is_some(),
                self.model_menu.presence.look_at(std::time::Instant::now()),
                dismiss,
                items,
            );
        }
        // Anchor each picker directly to its own trigger chip (like the model
        // chip) so Folder opens above Folder and Branch opens above Branch,
        // clear of `target_tab`'s top edge (`mb_1` adds 4 px above `at.y`).
        let at = self.picker_chip_bounds[picker.slot()].get().map(|b| {
            let y = if up {
                (b.top() - zpx(4.)).round()
            } else {
                (b.bottom() + zpx(4.)).round()
            };
            gpui::point(b.left().round(), y)
        });
        let anchor = if up {
            gpui::Anchor::BottomLeft
        } else {
            gpui::Anchor::TopLeft
        };
        // Fit the menu to the room above the chip: a taller one would snap
        // back down and cover the trigger it belongs to.
        let max_h = at.map_or(360., |p| (f32::from(p.y) - 12.).clamp(160., 360.));
        super::floating_menu_positioned_with_max_h(
            id,
            t,
            width,
            max_h,
            anchor,
            at,
            up,
            leaving,
            self.reduced(),
            dismiss,
            items,
        )
    }
}

/// How far past its own height the docked panel still reaches, `elapsed`
/// into the hero-to-dock morph: `extra` at the start, gliding to exactly 0
/// on the last frame, so the final animated frame is the settled layout.
fn morph_extra(extra: f32, elapsed: std::time::Duration, duration: std::time::Duration) -> f32 {
    let t = (elapsed.as_secs_f32() / duration.as_secs_f32().max(1e-3)).clamp(0., 1.);
    if t >= 1. {
        return 0.;
    }
    (extra * (1. - crate::motion::glide_curve(t))).max(0.)
}

/// Space between the hero composer's rows (chips, input, controls).
const HERO_GAP: f32 = 10.;
/// The hero panel's side inset (about its corner radius) and its padding
/// above the text and below the controls.
const HERO_INSET: f32 = 16.;
const HERO_PAD_Y: f32 = 14.;
/// The attach button's padding around its glyph: (30 − 16) / 2.
const ATTACH_GLYPH_PAD: f32 = 7.;

/// Space between reference cards (and what a folding card gives back).
const CHIP_GAP: f32 = 6.;

/// Rows a picker menu (folder, branch, repo) lists before a search, and at
/// most during one.
const MENU_ROWS: usize = 6;
const MENU_SEARCH_ROWS: usize = 8;

const PERMISSION_MENU_ID: &str = "permission-picker-panel";
const PERMISSION_ICON: f32 = 13.;
const PERMISSION_GAP: f32 = 4.;

#[derive(Clone, Copy)]
enum ChipLabel {
    Model,
    Effort,
    Permission,
}

impl ChipLabel {
    fn width_id(self) -> &'static str {
        match self {
            ChipLabel::Model => "model-chip-w",
            ChipLabel::Effort => "effort-chip-w",
            ChipLabel::Permission => "permission-chip-w",
        }
    }
}

/// A chip label's eased width, the text it was measured for, and the width
/// of the label before (for the outgoing roll layer).
#[derive(Default)]
pub(super) struct ChipWidth {
    tween: Option<crate::motion::WidthTween>,
    text: String,
    w: f32,
    prev_w: f32,
}

impl ChipWidth {
    /// The same text re-measured (zoom, font load) snaps; new text eases.
    fn update(&mut self, text: &str, target: f32, now: std::time::Instant, animate: bool) {
        let changed = text != self.text;
        match &mut self.tween {
            // First render rests at the label's width, no growing from 0.
            None => self.tween = Some(crate::motion::WidthTween::settled(target)),
            Some(tween) => {
                tween.retarget(target, now, changed && animate);
            }
        }
        if changed {
            self.prev_w = self.w;
            self.text = text.to_string();
        }
        self.w = target;
    }
}

/// The suggestion pill's height, inside the reading line (22 px).
const SUGGESTION_PILL_H: f32 = 18.;
/// The pill's fill: the composer surface nudged a few percent toward the
/// text color. Solid, so text under it is hidden, in either scheme.
const PILL_TINT: f32 = 0.05;
/// The pill rises this far as it comes in, and sinks it as it goes.
const PILL_RISE: f32 = 2.;
const PILL_ENTER: std::time::Duration = std::time::Duration::from_millis(160);
/// Exits are quicker than entries.
const PILL_EXIT: std::time::Duration = std::time::Duration::from_millis(110);

/// `a` mixed toward `b` by `k`, opaque. Colors are `0xRRGGBBAA`.
fn mix_rgba(a: u32, b: u32, k: f32) -> u32 {
    let ch = |v: u32, s: u32| ((v >> s) & 0xFF) as f32;
    let m = |s: u32| ((ch(a, s) + (ch(b, s) - ch(a, s)) * k).round() as u32) << s;
    m(24) | m(16) | m(8) | 0xFF
}

/// The suggestion pill's entry and exit, stepped once per frame.
#[derive(Default, Clone, Copy)]
pub(super) struct PillMotion {
    shown: bool,
    enter: Option<std::time::Instant>,
    leave: Option<std::time::Instant>,
}

impl PillMotion {
    /// This frame's `(opacity, rise offset)`, or `None` when nothing draws.
    /// The entry plays only if the suggestion `arrived` within its length
    /// (one that comes back as the input empties appears at once); `exit`
    /// says whether a hide plays out or cuts.
    fn step(
        &mut self,
        visible: bool,
        arrived: Option<std::time::Instant>,
        exit: bool,
        reduced: bool,
        now: std::time::Instant,
    ) -> Option<(f32, f32)> {
        let progress = |since: std::time::Instant, len: std::time::Duration| {
            crate::motion::ease_out(
                (now.duration_since(since).as_secs_f32() / len.as_secs_f32()).min(1.),
            )
        };
        if visible {
            if !self.shown {
                self.shown = true;
                self.leave = None;
                self.enter = arrived.filter(|at| !reduced && now.duration_since(*at) < PILL_ENTER);
            }
            let p = self.enter.map_or(1., |at| progress(at, PILL_ENTER));
            if p >= 1. {
                self.enter = None;
            }
            return Some((p, PILL_RISE * (1. - p)));
        }
        if self.shown {
            self.shown = false;
            self.enter = None;
            self.leave = (exit && !reduced).then_some(now);
        }
        let p = progress(self.leave?, PILL_EXIT);
        if p >= 1. {
            self.leave = None;
            return None;
        }
        Some((1. - p, PILL_RISE * p))
    }

    /// Whether another frame is needed.
    fn animating(&self) -> bool {
        self.enter.is_some() || self.leave.is_some()
    }
}

fn composer_permission_label(mode: PermissionMode, external: bool) -> &'static str {
    match (external, mode) {
        (true, PermissionMode::Ask) => "Ask first",
        (true, PermissionMode::FullAccess) => "Auto-approve",
        _ => permission_label(mode),
    }
}

pub(super) fn permission_label(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::Ask => "Ask",
        PermissionMode::AutoEdit => "Auto-edit",
        PermissionMode::FullAccess => "Full access",
    }
}

fn permission_detail(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::Ask => "Asks before acting",
        PermissionMode::AutoEdit => "Edits run, commands ask",
        PermissionMode::FullAccess => "Nothing asks",
    }
}

pub(super) fn permission_icon(mode: PermissionMode) -> Icon {
    match mode {
        PermissionMode::Ask => Icon::Comment,
        PermissionMode::AutoEdit => Icon::FilePen,
        PermissionMode::FullAccess => Icon::Alert,
    }
}
/// The branch chip label's widest before truncating, leaving room for the
/// sibling folder and issue-repo chips inside the hero composer tab.
const BRANCH_LABEL_MAX: f32 = 210.;

/// Width of `text` in the chips' small type, at the current zoom.
fn measure_small_label(window: &gpui::Window, text: &str) -> f32 {
    measure_label(window, text, gpui::FontWeight::NORMAL)
}

/// A chip label's width at the small size and `weight`: the line shaped
/// as it will be drawn. Summing each glyph's raw advance came out short of
/// the drawn line (CoreText tracks and kerns the system font at small
/// sizes), so labels that fitted ended in an ellipsis.
pub(super) fn measure_label(window: &gpui::Window, text: &str, weight: gpui::FontWeight) -> f32 {
    if text.is_empty() {
        return 0.;
    }
    let run = gpui::TextRun {
        len: text.len(),
        font: gpui::Font {
            weight,
            ..gpui::font(crate::style::SANS)
        },
        color: gpui::black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let size = zpx(crate::style::SMALL.size);
    let width = f32::from(
        window
            .text_system()
            .shape_line(
                gpui::SharedString::from(text.to_string()),
                size,
                &[run],
                None,
            )
            .width,
    );
    // A pixel of slack so rounding never ellipsizes a label that fits.
    width.ceil() + 1.
}

/// The effort name's roll: the line box it rolls in, and how far each name
/// travels (less than a full line: a nudge, not a slot machine).
const ROLL_H: f32 = 16.;
const ROLL_TRAVEL: f32 = 9.;

/// An effort level as shown: "" is the harness default.
pub(super) fn effort_label(level: &str) -> String {
    match level {
        "" => "Default".into(),
        "xhigh" => "Extra high".into(),
        _ => capitalize(level),
    }
}

/// Record the composer slot's inner width (inside its px_4) from the slot's
/// outer `bounds`. A refresh asked for mid-draw is dropped, so a change
/// redraws on the next frame.
pub(super) fn record_slot(
    record: &std::cell::Cell<f32>,
    bounds: gpui::Bounds<gpui::Pixels>,
    window: &mut gpui::Window,
) {
    let inner =
        f32::from(bounds.size.width) - 2. * f32::from(gpui::rems(1.).to_pixels(window.rem_size()));
    if (record.get() - inner).abs() > 0.5 {
        record.set(inner);
        window.request_animation_frame();
    }
}

/// A composer row (chips, thumbnails) opening or closing at `p` (0 = gone,
/// 1 = full): one `line` of it, the 4 px padding above it (a box can't shrink
/// below its padding), and the hero panel's gap below it (cancelled by a
/// negative margin) all move together, so the input resizes smoothly.
/// Pixel-exact on purpose: the hero composer is centered, so it moves by
/// half of every height change. The total changes in even steps of real
/// (zoomed) pixels, so the panel and its text always land on whole pixels;
/// fractional steps made the placeholder wobble as it settled.
fn reveal_row(el: gpui::Div, p: f32, line: f32, hero: bool) -> gpui::Div {
    let (pad, below) = (4., if hero { HERO_GAP } else { 0. });
    let z = crate::style::zoom();
    let total = ((line + below) * z * p / 2.).round() * 2.;
    if total <= 0. {
        // Fully closed: out of the flow entirely. In it, the margin that
        // cancels the gap leaves a negative outer height, which the layout
        // floors at zero when sizing the panel: 12 px too tall for the
        // first and last frame, and the text jumped.
        return el
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .h_0()
            .overflow_hidden();
    }
    let height = (line * z * p).round().min(total);
    el.overflow_hidden()
        .pt(px((pad * z * p).round().min(height)))
        .max_h(px(height))
        .mb(px(total - height) - zpx(below))
}

/// Placeholder rows in the shape of a name-and-path row, shimmering in a
/// ripple, while a picker's list loads.
fn skeleton_rows(prefix: &'static str, count: usize, t: Tokens, reduced: bool) -> Vec<AnyElement> {
    (0..count)
        .map(|i| {
            let bar = |w: f32| {
                div()
                    .h(zpx(10.))
                    .w(zpx(w))
                    .rounded(zpx(3.))
                    .bg(c(t.surface))
            };
            let phase = i as f32 * 0.12;
            div()
                .h(zpx(28.))
                .px_2()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(div().w(zpx(14.)).flex_none())
                .child(crate::motion::shimmer(
                    bar(70. + 18. * (i % 3) as f32),
                    (prefix, i * 2),
                    phase,
                    c(t.hover),
                    reduced,
                ))
                .child(crate::motion::shimmer(
                    bar(110. - 14. * (i % 2) as f32),
                    (prefix, i * 2 + 1),
                    phase + 0.06,
                    c(t.hover),
                    reduced,
                ))
                .into_any_element()
        })
        .collect()
}

/// Model rows' height: `menu_item`'s 4 px padding around an 18 px line.
const MODEL_ROW_H: f32 = 26.;
const SKELETON_ROWS: usize = 4;

/// Placeholder model rows while a harness lists its models. Tinted like
/// the menu's own hover (a few percent of the text colour over the menu),
/// never an opaque fill: a soft pill where the label sits and a shorter one
/// where the id caption sits, and one faint band sweeping each row on the
/// shared clock (the trace lines' sweep, no per-row animation).
pub(super) fn model_skeleton(t: Tokens, clock_ms: f32, reduced: bool) -> Vec<AnyElement> {
    // (label width, id width): varied like real names and ids.
    const WIDTHS: [(f32, f32); SKELETON_ROWS] = [(92., 52.), (128., 70.), (76., 40.), (112., 60.)];
    (0..SKELETON_ROWS)
        .map(|i| {
            let (label_w, id_w) = WIDTHS[i];
            let pill = |w: f32, h: f32, a: f32| {
                div()
                    .flex_none()
                    .h(zpx(h))
                    .w(zpx(w))
                    .rounded_full()
                    .bg(c(t.text).opacity(a))
            };
            let band = (!reduced)
                .then(|| crate::trace_view::shimmer_left(clock_ms, i as f32 * 0.06))
                .flatten()
                .map(|left| {
                    let hl = c(t.text).opacity(0.05);
                    let clear = gpui::Hsla { a: 0., ..hl };
                    let half = |a: gpui::Hsla, b: gpui::Hsla| {
                        div().flex_1().h_full().bg(gpui::linear_gradient(
                            90.,
                            gpui::linear_color_stop(a, 0.),
                            gpui::linear_color_stop(b, 1.),
                        ))
                    };
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(gpui::relative(left))
                        .w(gpui::relative(0.6))
                        .flex()
                        .flex_row()
                        .child(half(clear, hl))
                        .child(half(hl, clear))
                });
            div()
                .relative()
                .overflow_hidden()
                .h(zpx(MODEL_ROW_H))
                .px_2()
                .rounded(crate::style::r_sm())
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                // The check column, empty as on unselected rows.
                .child(div().w(zpx(14.)).flex_none())
                .child(pill(label_w, 8., 0.08))
                .child(div().flex_1())
                .child(pill(id_w, 6., 0.05))
                .children(band)
                .into_any_element()
        })
        .collect()
}

/// A row's secondary text: a path, faint and cut short with an ellipsis.
fn faint_path(path: String, t: Tokens) -> impl IntoElement {
    div()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .t_small()
        .text_color(c(t.text_faint))
        .child(path)
}

/// Under a capped list: how many more matched, and how to reach them.
fn more_hint(more: usize, query: &str) -> String {
    if query.is_empty() {
        format!("{more} more — search to find them")
    } else {
        format!("{more} more — keep typing")
    }
}

/// How long a picker search waits after the last keystroke.
const PICKER_SEARCH_DELAY: std::time::Duration = std::time::Duration::from_millis(180);

/// A picker menu's rows: with no query the first `limit` (in the order
/// given), else up to `limit` whose `text` fields contain it, ignoring case.
/// Also how many more matched but aren't shown.
pub(super) fn filter_rows<'a, T, const N: usize>(
    rows: &'a [T],
    query: &str,
    limit: usize,
    text: impl Fn(&'a T) -> [&'a str; N],
) -> (Vec<&'a T>, usize) {
    let query = query.to_lowercase();
    let matching: Vec<&T> = rows
        .iter()
        .filter(|row| {
            query.is_empty()
                || text(row)
                    .iter()
                    .any(|field| field.to_lowercase().contains(&query))
        })
        .collect();
    let more = matching.len().saturating_sub(limit);
    (matching.into_iter().take(limit).collect(), more)
}

/// Height of the folder / branch / repo tab above the hero composer.
const TAB_HEIGHT: f32 = 34.;

/// Hero composer width: narrower than the transcript, like a search field.
pub(super) const HERO_COMPOSER_WIDTH: gpui::Pixels = px(640.);

/// "high" → "High".
fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// A round icon-only control (attach).
/// The editor's most rows (`auto_grow(1, 8)` in the view); the eased box
/// holds to that many lines.
const COMPOSER_MAX_ROWS: f32 = 8.;
/// Below this text width, inline, the composer stacks.
const FIT_MIN_TEXT: f32 = 260.;
/// Room for a layout to come back must beat the line by this much, so
/// resize jitter doesn't flip it.
const FIT_HYST: f32 = 16.;
/// Panel width that's neither text nor chips: border, padding, attach, gaps.
const FIT_FIXED: f32 = 66.;
/// Inline ⇄ stacked glide.
const FIT_MS: f32 = 200.;

/// How the docked composer lays out at its width.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct ComposerFit {
    /// Text on top at full width, controls in a row below.
    pub stacked: bool,
    /// 0 full chips; 1 the permission chip is just its icon; 2 the model
    /// name may also shrink, ellipsized, to what's left of the row.
    pub compact: u8,
}

/// Width of the left-hand chips (permission, project scope) at each
/// compaction level. Level 0 is the full labels, 1 drops the permission
/// name and shortens the scope chip, 2 keeps both as icons.
pub(super) fn composer_left_widths(permission: bool, scope: bool) -> [f32; 3] {
    let perm = |icon: bool| {
        if !permission {
            0.
        } else if icon {
            48.
        } else {
            130.
        }
    };
    let scope = |level: u8| {
        if !scope {
            0.
        } else {
            match level {
                0 => 180.,
                1 => 96.,
                _ => 44.,
            }
        }
    };
    [
        perm(false) + scope(0),
        perm(true) + scope(1),
        perm(true) + scope(2),
    ]
}

/// The layout for a panel `panel` wide, given the fixed room and the
/// controls' widths at each compaction level. `left` is the permission and
/// scope chips, which sit outside the measured model cluster. Inline only
/// at full chips, when the text keeps `min_text`; stacked otherwise, as
/// little compacted as fits. A layout comes back only with `hyst` to spare.
pub(super) fn fit_composer(
    panel: f32,
    fixed: f32,
    left: [f32; 3],
    ctrl: [f32; 3],
    prev: ComposerFit,
    min_text: f32,
    hyst: f32,
) -> ComposerFit {
    let text = panel - fixed - left[0] - ctrl[0];
    let need = if prev.stacked {
        min_text + hyst
    } else {
        min_text
    };
    if text >= need {
        return ComposerFit::default();
    }
    let room = panel - fixed;
    let was = if prev.stacked { prev.compact } else { 0 };
    let compact = (0..3u8)
        .find(|&k| left[k as usize] + ctrl[k as usize] + if k < was { hyst } else { 0. } <= room)
        .unwrap_or(2);
    ComposerFit {
        stacked: true,
        compact,
    }
}

impl KeelWindow {
    /// Decide the docked layout from last frame's measurements.
    fn update_composer_fit(&mut self) -> ComposerFit {
        let z = |v: f32| f32::from(zpx(v));
        // Mid-drop from the hero the panel is squeezed by the drop's widening:
        // decide from the slot it lands in instead, so the layout neither
        // flips nor glides during the handoff.
        let dropping = !self.floating_chat_full_view() && self.hero_exiting();
        let (slot, max) = (self.composer_slot.get(), self.composer_max.get());
        let panel = if dropping && slot > 0. && max > 0. {
            max.min(slot - z(32.))
        } else {
            self.composer_panel_w.get()
        };
        if panel <= 0. {
            return self.composer_fit;
        }
        let got = *self.composer_ctrl_w.borrow();
        // Levels not seen yet: guessed from the full width (slimmer now that
        // permission is in the top-left accessory).
        let full = if got[0] > 0. { got[0] } else { z(200.) };
        let guess = [full, full - z(40.), full - z(80.)];
        let ctrl = [0, 1, 2].map(|k| if got[k] > 0. { got[k] } else { guess[k] });
        let permission = self.permission_modes().len() > 1;
        let scope = self
            .current_chat
            .as_deref()
            .is_some_and(|id| self.projects.chat_project_id(id).is_some());
        let left = composer_left_widths(permission, scope).map(z);
        let next = fit_composer(
            panel,
            z(FIT_FIXED),
            left,
            ctrl,
            self.composer_fit,
            z(FIT_MIN_TEXT),
            z(FIT_HYST),
        );
        // The control row's shape changes on a resize; it eases between the
        // two shapes rather than switching in one frame.
        if next.stacked != self.composer_fit.stacked
            && self.composer_fit_known
            && !dropping
            && !self.reduced()
        {
            self.composer_fit_at = Some(std::time::Instant::now());
        }
        self.composer_fit = next;
        self.composer_fit_known = true;
        next
    }

    /// Eased progress (0→1) of the inline ⇄ stacked glide; `None` at rest.
    fn composer_fit_progress(&mut self, window: &gpui::Window) -> Option<f32> {
        let at = self.composer_fit_at?;
        let x = at.elapsed().as_secs_f32() * 1000. / FIT_MS;
        if x >= 1. || self.reduced() {
            self.composer_fit_at = None;
            return None;
        }
        window.request_animation_frame();
        Some(crate::motion::ease_out(x))
    }
}

fn icon_chip(id: &'static str, icon: Icon, t: Tokens) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .size(zpx(30.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .text_color(c(t.text_muted))
        .cursor_pointer()
        .hover(|s| s.text_color(c(t.text)))
        .hover_fade(c(t.hover), None)
        .child(icon.el(zpx(16.)))
}

/// Borderless control in the composer's picker row.
/// Harness logos sit 1 px under the text beside them (menu rows are `t_body`,
/// 13 px), centered on it. The logo SVGs are padded to one optical size, so a
/// solid mark doesn't read bigger than line art.

impl KeelWindow {
    /// Plan mode, beside the access and model controls. Off until this chat
    /// has a saved value. A new chat uses the hero's unsaved toggle.
    fn plan_on(&self) -> bool {
        self.plan_on_value()
    }
}

fn chip(id: &'static str, t: Tokens, active: bool) -> gpui::Stateful<gpui::Div> {
    chip_with_tone(id, t, active, false)
}

fn chip_with_tone(
    id: &'static str,
    t: Tokens,
    active: bool,
    danger: bool,
) -> gpui::Stateful<gpui::Div> {
    let fg = if danger {
        c(t.danger)
    } else if active {
        c(t.text)
    } else {
        c(t.text_muted)
    };
    let hover_fg = if danger { c(t.danger) } else { c(t.text) };
    div()
        .id(id)
        .h(zpx(26.))
        .px_2()
        .flex()
        .flex_row()
        .items_center()
        .gap_1()
        .rounded(crate::style::r_md())
        .t_small()
        .text_color(fg)
        .cursor_pointer()
        .when(danger, |s| s.font_weight(gpui::FontWeight::MEDIUM))
        .when(active, |s| s.bg(c(t.selected)))
        .hover(move |s| s.text_color(hover_fg))
        .hover_fade(c(t.hover), None)
}

/// Bounds the hero tab horizontally between the composer panel's top corners
/// so long folder / branch / repo labels shrink instead of overflowing past
/// the panel's right edge.
fn target_tab_slot(tab: gpui::Div) -> gpui::Div {
    div()
        .absolute()
        .bottom(gpui::relative(1.))
        .left(zpx(18.))
        .right(zpx(18.))
        // One pixel into the panel, over its top border, so they read as one piece.
        .mb(zpx(-1.))
        .flex()
        .flex_row()
        .child(tab)
}

/// The tab on the composer panel's top edge, top-left. The hero's pickers
/// and a chat's read-only targets share it, so the two cannot drift.
fn target_tab(t: Tokens) -> gpui::Div {
    div()
        .max_w_full()
        .min_w_0()
        .h(zpx(TAB_HEIGHT + 1.))
        .px_1()
        .pb(zpx(1.))
        .flex()
        .flex_row()
        .items_center()
        .gap_0p5()
        .rounded_t(zpx(12.))
        .bg(c(t.floating))
        .border_1()
        .border_b_0()
        .border_color(c(t.border))
}

#[cfg(test)]
mod slider_tests {
    use super::*;

    #[test]
    fn subagent_pill_distinguishes_waiting_from_running() {
        assert_eq!(subagent_pill_tip(3, 3), "View running subagents");
        assert_eq!(subagent_pill_tip(3, 2), "2 running · 1 waiting for input");
        assert_eq!(subagent_pill_tip(3, 0), "Waiting for input");
        assert_eq!(subagent_pill_tip(0, 0), "View subagents");
    }

    #[test]
    fn subagent_nodes_take_turns_and_loop_on_the_chat_clock() {
        let period = crate::motion::DOT_GRID_PERIOD;
        let start = subagent_node_opacities(std::time::Duration::ZERO);
        assert_eq!(start, subagent_node_opacities(period));
        for i in 0..3 {
            let levels = subagent_node_opacities(period * i / 3);
            assert_eq!(levels[i as usize], 1.);
            assert!(levels.iter().filter(|&&v| v < 0.1).count() == 2);
        }
    }

    #[test]
    fn the_suggestion_pill_rises_in_and_sinks_out_faster() {
        use std::time::{Duration, Instant};
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let mut m = PillMotion::default();
        // A fresh suggestion rises in, under 300 ms, then holds.
        assert_eq!(
            m.step(true, Some(t0), true, false, t0),
            Some((0., PILL_RISE))
        );
        let (o, dy) = m.step(true, Some(t0), true, false, ms(80)).unwrap();
        assert!(o > 0.5 && o < 1. && dy > 0. && dy < PILL_RISE, "{o} {dy}");
        assert!(m.animating());
        assert_eq!(m.step(true, Some(t0), true, false, ms(160)), Some((1., 0.)));
        assert!(!m.animating());
        // Cleared (or clicked): it sinks out, quicker than it came in.
        assert_eq!(
            m.step(false, Some(t0), true, false, ms(1000)),
            Some((1., 0.))
        );
        assert!(m.step(false, Some(t0), true, false, ms(1060)).unwrap().0 < 0.5);
        assert_eq!(m.step(false, Some(t0), true, false, ms(1110)), None);
        assert!(!m.animating());
        assert!(PILL_EXIT < PILL_ENTER && PILL_ENTER < Duration::from_millis(300));
    }

    #[test]
    fn keyboard_changes_and_reduced_motion_show_the_pill_at_once() {
        use std::time::{Duration, Instant};
        let t0 = Instant::now();
        let later = t0 + Duration::from_secs(5);
        let mut m = PillMotion::default();
        // Back after the input emptied: no entry.
        assert_eq!(m.step(true, Some(t0), false, false, later), Some((1., 0.)));
        // Typing hides it with no exit.
        assert_eq!(m.step(false, Some(t0), false, false, later), None);
        assert!(!m.animating());
        // Reduced motion: neither plays.
        let mut r = PillMotion::default();
        assert_eq!(r.step(true, Some(later), true, true, later), Some((1., 0.)));
        assert_eq!(r.step(false, Some(later), true, true, later), None);
        assert!(SUGGESTION_PILL_H <= crate::style::READING.line);
    }

    #[test]
    fn the_pill_fill_is_solid_and_just_off_the_surface() {
        assert_eq!(mix_rgba(0x00000000, 0xFFFFFFFF, 0.5), 0x808080FF);
        let fill = mix_rgba(0xEEEAE4FF, 0x1E1D1BFF, PILL_TINT);
        assert_eq!(fill & 0xFF, 0xFF);
        let red = (fill >> 24) as i32;
        assert!((0xEE - red) > 0 && (0xEE - red) < 16, "{fill:08X}");
    }

    #[test]
    fn a_disabled_send_uses_recessed_surface_and_quiet_ink() {
        for dark in [false, true] {
            let t = keel_theme::resolve_theme(None, dark);
            let (on_bg, on_fg, on) = send_look(true, t);
            let (off_bg, off_fg, off) = send_look(false, t);
            assert_eq!((on_bg, on_fg, on), (c(t.text), c(t.text_on_accent), 1.));
            assert_ne!(off_bg, on_bg);
            assert_ne!(off_fg, on_fg);
            assert_eq!(off, 1.);
        }
    }

    #[test]
    fn composer_stacks_when_the_text_would_be_squeezed_with_hysteresis() {
        let ctrl = [330., 260., 220.];
        let fit = |panel: f32, prev: ComposerFit| {
            fit_composer(panel, 66., [0., 0., 0.], ctrl, prev, 260., 16.)
        };
        let inline = ComposerFit::default();
        // Wide: inline. The line is 66 + 330 + 260 = 656.
        assert_eq!(fit(720., inline), inline);
        assert_eq!(fit(656., inline), inline);
        let stacked = fit(655., inline);
        assert!(stacked.stacked);
        assert_eq!(stacked.compact, 0);
        // Back to inline only past the line plus 16 px: no flip on jitter.
        assert!(fit(660., stacked).stacked);
        assert!(fit(671., stacked).stacked);
        assert_eq!(fit(672., stacked), inline);
        // Narrower: the permission chip goes to its icon, then the model
        // name shortens; never anything wider than the room.
        assert_eq!(fit(380., stacked).compact, 1);
        let tight = fit(300., stacked);
        assert_eq!(
            tight,
            ComposerFit {
                stacked: true,
                compact: 2
            }
        );
        assert_eq!(
            fit(200., stacked).compact,
            2,
            "the most compact, even if over"
        );
        // Growing back needs the 16 px too.
        assert_eq!(fit(330., tight).compact, 2);
        assert_eq!(fit(342., tight).compact, 1);
        let one = fit(342., tight);
        assert_eq!(fit(400., one).compact, 1);
        assert_eq!(fit(412., one).compact, 0);
        // The screenshot's ~350 px column stacks.
        assert!(fit(350., inline).stacked);
    }

    #[test]
    fn project_scope_forces_a_tighter_composer_before_the_row_overflows() {
        let ctrl = [160., 140., 100.];
        let left = composer_left_widths(true, true);
        let stacked = ComposerFit {
            stacked: true,
            compact: 0,
        };
        let wide = fit_composer(560., 66., left, ctrl, ComposerFit::default(), 260., 16.);
        assert!(wide.stacked);
        assert_eq!(wide.compact, 0);
        let mid = fit_composer(400., 66., left, ctrl, stacked, 260., 16.);
        assert_eq!(mid.compact, 1, "permission icon and a short scope label");
        let tight = fit_composer(280., 66., left, ctrl, mid, 260., 16.);
        assert_eq!(tight.compact, 2);
    }

    #[test]
    fn hero_morph_lands_on_the_settled_layout() {
        use std::time::Duration;
        let d = Duration::from_millis(380);
        assert!((morph_extra(120., Duration::ZERO, d) - 120.).abs() < 0.1);
        let mid = morph_extra(120., Duration::from_millis(190), d);
        assert!(mid > 0. && mid < 120.);
        // The last frame and after: no extra height left to snap away.
        assert_eq!(morph_extra(120., d, d), 0.);
        assert_eq!(morph_extra(120., Duration::from_secs(2), d), 0.);
        // Shrinks every frame, never back up.
        let steps: Vec<f32> = (0..=38)
            .map(|i| morph_extra(120., Duration::from_millis(i * 10), d))
            .collect();
        assert!(steps.windows(2).all(|w| w[1] <= w[0]));
    }

    #[test]
    fn each_picker_has_its_own_chevron_slot() {
        // One slot per picker, so opening one menu does not flip the others.
        assert_eq!(
            [
                Picker::Model.slot(),
                Picker::Branch.slot(),
                Picker::Folder.slot(),
                Picker::Repo.slot(),
            ],
            [0, 1, 2, 3]
        );
    }

    #[test]
    fn effort_labels() {
        assert_eq!(effort_label(""), "Default");
        assert_eq!(effort_label("xhigh"), "Extra high");
        assert_eq!(effort_label("max"), "Max");
    }
}
