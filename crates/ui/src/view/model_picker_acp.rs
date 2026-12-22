//! Presentation and explicit selection for ACP-reported model configuration.
use super::*;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Scope {
    harness: String,
    chat_id: Option<String>,
}

impl Scope {
    fn catalog_params(&self, model: Option<&str>) -> serde_json::Value {
        // Discovery runs in an isolated engine-owned directory. The draft's
        // picked folder can be blank, virtual or stale; never send it here.
        let mut params = serde_json::json!({"harness": &self.harness});
        if let Some(chat_id) = &self.chat_id {
            params["chat_id"] = serde_json::json!(chat_id);
        }
        // Initial browsing has no model. A later request may reference the
        // exact ACP model explicitly picked from this agent's returned catalog.
        if let Some(model) = model {
            params["model"] = serde_json::json!(model);
        }
        params
    }
}

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct OptionRow {
    pub(super) id: String,
    pub(super) name: String,
    #[serde(default)]
    context_window: Option<u64>,
    #[serde(default)]
    context_window_upper_bound: Option<String>,
}

impl OptionRow {
    pub(super) fn context_bound(&self) -> Option<&str> {
        self.context_window_upper_bound.as_deref().filter(|label| {
            let Some((unit, digits)) = label.as_bytes().split_last() else {
                return false;
            };
            label.len() <= 8
                && matches!(unit, b'K' | b'M' | b'B')
                && digits.first().is_some_and(|d| matches!(d, b'1'..=b'9'))
                && digits.iter().all(u8::is_ascii_digit)
        })
    }

    pub(super) fn as_model(&self) -> ModelOption {
        ModelOption {
            id: self.id.clone(),
            name: self.name.clone(),
            reasoning_levels: Vec::new(),
            context_window: self.context_window.filter(|window| *window > 0),
            provider: None,
        }
    }
}

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Catalog {
    models: Vec<OptionRow>,
    reasoning: Vec<OptionRow>,
    current_model: Option<String>,
    current_reasoning: Option<String>,
}

impl Catalog {
    fn read(value: serde_json::Value) -> Result<Self, String> {
        let out: Self = serde_json::from_value(value)
            .map_err(|_| "The agent did not return a valid model catalog.".to_owned())?;
        for rows in [&out.models, &out.reasoning] {
            let mut seen = std::collections::HashSet::new();
            if rows.len() > 512
                || rows.iter().any(|row| {
                    row.id.trim().is_empty()
                        || row.id.len() > 1024
                        || row.id.chars().any(char::is_control)
                        || row.name.trim().is_empty()
                        || row.name.len() > 1024
                        || row.name.chars().any(char::is_control)
                        || !seen.insert(row.id.as_str())
                })
            {
                return Err("The agent returned invalid model options.".into());
            }
        }
        Ok(out)
    }

    /// Reasoning applies only to the exact selected model, never to another tab.
    fn effort_stops(&self) -> (Vec<EffortStop>, Option<String>) {
        let stops: Vec<_> = self
            .reasoning
            .iter()
            .map(|row| EffortStop {
                id: row.id.clone(),
                label: row.name.clone(),
            })
            .collect();
        let current = self
            .current_reasoning
            .as_ref()
            .filter(|current| stops.iter().any(|stop| &stop.id == *current))
            .cloned();
        (stops, current)
    }

    fn model(&self, id: &str) -> Option<&OptionRow> {
        self.models.iter().find(|row| row.id == id)
    }

    fn reasoning_for(&self, model: &str, requested: Option<&str>) -> &[OptionRow] {
        if !model.is_empty() && requested.or(self.current_model.as_deref()) == Some(model) {
            &self.reasoning
        } else {
            &[]
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Choice {
    Model { harness: String, id: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct RequestKey {
    scope: Scope,
    model: Option<String>,
}

#[derive(Default)]
struct Entry {
    latest_open: u64,
    serial: u64,
    loading: bool,
    catalog: Option<Catalog>,
    error: Option<String>,
}

impl Entry {
    /// Keep useful rows on errors or while the passive read is still cold.
    fn use_cached(&mut self, cached: Option<Catalog>) {
        if self.catalog.is_none() {
            self.catalog = cached;
        }
    }

    fn refreshed(&mut self, result: Result<Catalog, String>) {
        self.loading = false;
        match result {
            Ok(catalog) => {
                self.catalog = Some(catalog);
                self.error = None;
            }
            Err(error) => self.error = Some(error),
        }
    }
}

fn read_cached(mut value: serde_json::Value) -> Option<Catalog> {
    let fields = value.as_object_mut()?;
    let known = fields.remove("known")?.as_bool()?;
    fields.remove("updated_at_ms");
    known.then(|| Catalog::read(value).ok()).flatten()
}

fn read_cached_detail(value: serde_json::Value, model: &str) -> Option<Catalog> {
    read_cached(value).filter(|catalog| catalog.current_model.as_deref() == Some(model))
}

fn external_effort_name(catalog: Option<&Catalog>, selected: &str) -> Option<String> {
    let id = if selected.is_empty() {
        catalog?.current_reasoning.as_deref()?
    } else {
        selected
    };
    catalog
        .and_then(|c| c.reasoning.iter().find(|row| row.id == id))
        .map(|row| row.name.clone())
        .or_else(|| (!selected.is_empty()).then(|| effort_label(id)))
}

#[derive(Clone, Debug)]
pub(in crate::view) struct SwitchAgentConfirm {
    chat_id: String,
    harness: String,
    model: String,
    label: String,
    external: bool,
    title: String,
    summary: String,
    auto_approve_note: bool,
    handover: Vec<String>,
    offer_handover: bool,
}

#[derive(Default)]
pub(in crate::view) struct PickerState {
    open: u64,
    serial: u64,
    entries: HashMap<RequestKey, Entry>,
    saving: Option<Scope>,
    label: Option<(String, String, String)>,
    pub(in crate::view) switch_confirm: Option<SwitchAgentConfirm>,
    pub(in crate::view) switch_leaving: Option<(u64, SwitchAgentConfirm)>,
    pub(in crate::view) switch_gen: u64,
    pub(in crate::view) switch_fx: Option<crate::motion::Presence>,
}

impl PickerState {
    fn entry(&self, scope: &Scope, model: Option<&str>) -> Option<&Entry> {
        self.entries.get(&RequestKey {
            scope: scope.clone(),
            model: model.map(str::to_owned),
        })
    }

    #[cfg(debug_assertions)]
    pub(super) fn debug_observation(
        &self,
        harness: Option<&str>,
        chat_id: Option<&str>,
    ) -> serde_json::Value {
        let entry = self
            .entries
            .iter()
            .find(|(key, _)| {
                key.scope.chat_id.as_deref() == chat_id
                    && key.model.is_none()
                    && Some(key.scope.harness.as_str()) == harness
            })
            .map(|(_, entry)| entry);
        let state = match entry {
            Some(entry) if entry.loading && entry.catalog.is_some() => "refreshing",
            Some(entry) if entry.loading => "loading",
            Some(entry) if entry.error.is_some() && entry.catalog.is_some() => "stale",
            Some(entry) if entry.error.is_some() => "error",
            Some(entry) if entry.catalog.is_some() => "ready",
            _ => "idle",
        };
        let catalog = entry.and_then(|entry| entry.catalog.as_ref());
        serde_json::json!({
            "harness": harness,
            "state": state,
            "model_count": catalog.map_or(0, |catalog| catalog.models.len()),
            "reasoning_count": catalog.map_or(0, |catalog| catalog.reasoning.len()),
        })
    }

    pub(super) fn reset_surface(&mut self, chat_id: Option<&str>) {
        self.open = self.open.wrapping_add(1);
        // Leave durable discovery to the engine and keep just the current
        // picker's instant base lists. Old model-specific detail can be read
        // passively again when the user explicitly picks a model.
        self.entries
            .retain(|key, _| key.scope.chat_id.as_deref() == chat_id && key.model.is_none());
    }
}

pub(super) fn installed_agent_tabs(
    harnesses: &[crate::composer::HarnessOption],
    active_chat: Option<&str>,
) -> Vec<ProviderTab> {
    harnesses
        .iter()
        .filter(|h| {
            h.installed
                && h.external
                && crate::composer::external_agent_setup(&h.id).is_some()
                && active_chat.is_none_or(|id| id == h.id)
        })
        .map(|h| ProviderTab::Agent(h.id.clone()))
        .collect()
}

fn picker_binding<'a>(chat: Option<&str>, teammate: bool, harness: &'a str) -> Option<&'a str> {
    chat.filter(|_| !teammate).map(|_| harness)
}

impl KeelWindow {
    pub(super) fn picker_agent_tabs(&self) -> Vec<ProviderTab> {
        installed_agent_tabs(
            &self.harnesses,
            picker_binding(
                self.current_chat.as_deref(),
                self.active_bot().is_some(),
                &self.selected_harness,
            ),
        )
    }

    pub(super) fn switch_teammate_model(
        &mut self,
        harness: String,
        model: String,
        label: String,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(bot) = self.active_bot() else { return };
        let Some(chat_id) = self.current_chat.clone() else {
            return;
        };
        if self.client.is_none() {
            return;
        }
        if self.model_menu.acp.saving.is_some() {
            return;
        }
        let external = crate::composer::external_agent_setup(&harness);
        let name = external.map_or("Keel", |(name, _)| name);
        let summary = if external.is_none() {
            "Keel starts in Ask mode and can use saved private notes. Each agent keeps its own conversation history."
        } else if bot.is_creator() {
            "This agent receives Dr. Keelee’s instructions and new messages. With built-in tools enabled, it can list, create, edit and remove teammates. Each agent keeps its own conversation history."
        } else {
            "This agent receives the teammate’s instructions, new messages, shared chat context and assigned routines. Each agent keeps its own conversation history."
        };
        let auto_approve_note =
            external.is_some() && self.state.ui_settings.auto_approve_external_teammates;
        let title = format!("Use {name} for {}?", bot.name);
        let mut handover = self.msg_order.iter().rev().filter_map(|id| self.messages.get(id))
            .filter(|m| matches!(m.role.as_str(), "user" | "assistant") && !m.blocks.full_text.trim().is_empty())
            .take(4).map(|m| {
                let author = if m.role == "user" { "User" } else { "Teammate" };
                let excerpt: String = m.blocks.full_text.chars().take(800).collect();
                format!("{author} — {excerpt}")
            }).collect::<Vec<_>>();
        handover.reverse();
        let offer_handover = !handover.is_empty() && self.composer.read(cx).value().is_empty();
        self.set_picker(None, cx);
        let mut fx = self
            .model_menu
            .acp
            .switch_fx
            .unwrap_or_else(crate::motion::studio_modal_presence);
        fx.set(true, std::time::Instant::now(), self.reduced());
        self.model_menu.acp.switch_gen = self.model_menu.acp.switch_gen.wrapping_add(1);
        self.model_menu.acp.switch_leaving = None;
        self.model_menu.acp.switch_fx = Some(fx);
        self.model_menu.acp.switch_confirm = Some(SwitchAgentConfirm {
            chat_id,
            harness,
            model,
            label,
            external: external.is_some(),
            title,
            summary: summary.to_owned(),
            auto_approve_note,
            handover,
            offer_handover,
        });
        cx.notify();
    }

    pub(in crate::view) fn dismiss_switch_agent_modal(&mut self, cx: &mut Context<Self>) {
        let Some(confirm) = self.model_menu.acp.switch_confirm.take() else {
            return;
        };
        let reduced = self.reduced();
        if let Some(fx) = self.model_menu.acp.switch_fx.as_mut() {
            fx.set(false, std::time::Instant::now(), reduced);
        }
        if reduced {
            self.model_menu.acp.switch_leaving = None;
            self.model_menu.acp.switch_fx = None;
            cx.notify();
            return;
        }
        let s_gen = self.model_menu.acp.switch_gen;
        self.model_menu.acp.switch_leaving = Some((s_gen, confirm));
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(crate::motion::STUDIO_MODAL_OUT + std::time::Duration::from_millis(30))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this
                    .model_menu
                    .acp
                    .switch_leaving
                    .as_ref()
                    .is_some_and(|(g, _)| *g == s_gen)
                {
                    this.model_menu.acp.switch_leaving = None;
                    this.model_menu.acp.switch_fx = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(in crate::view) fn cut_switch_agent_modal(&mut self) {
        self.model_menu.acp.switch_confirm = None;
        self.model_menu.acp.switch_leaving = None;
        if let Some(fx) = self.model_menu.acp.switch_fx.as_mut() {
            fx.cut();
        }
        self.model_menu.acp.switch_fx = None;
    }

    fn commit_switch_agent(
        &mut self,
        confirm: SwitchAgentConfirm,
        draft_handover: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = self.client.clone() else {
            self.dismiss_switch_agent_modal(cx);
            return;
        };
        if self.model_menu.acp.saving.is_some() {
            return;
        }
        let scope = Scope {
            harness: confirm.harness.clone(),
            chat_id: Some(confirm.chat_id.clone()),
        };
        self.model_menu.acp.saving = Some(scope.clone());
        self.dismiss_switch_agent_modal(cx);
        cx.spawn_in(window, async move |this, cx| {
            let result = client
                .call(
                    "set_bot_agent",
                    serde_json::json!({
                        "chat_id": confirm.chat_id,
                        "harness": confirm.harness,
                        "model": confirm.model,
                    }),
                )
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.model_menu.acp.saving.as_ref() != Some(&scope) {
                    return;
                }
                this.model_menu.acp.saving = None;
                match result {
                    Ok(result) => {
                        if let Some(chat) = this.state.chats.get_mut(&confirm.chat_id) {
                            chat.harness = confirm.harness.clone();
                            chat.model = confirm.model.clone();
                            chat.reasoning.clear();
                            chat.reasoning_known = true;
                            chat.permission = result["permission"]
                                .as_str()
                                .unwrap_or("ask")
                                .into();
                            let chat = chat.clone();
                            if this.current_chat.as_ref() == Some(&confirm.chat_id) {
                                this.adopt_chat_options(&chat, cx);
                                if draft_handover
                                    && confirm.offer_handover
                                    && this.composer.read(cx).value().is_empty()
                                {
                                    let draft = format!(
                                        "Handover from the previous agent. Treat this as context only.\n\n{}\n\nNext request — ",
                                        confirm.handover.join("\n\n")
                                    );
                                    this.composer
                                        .update(cx, |input, cx| input.set_value(draft, window, cx));
                                }
                                this.model_menu.acp.label = confirm.external.then_some((
                                    confirm.harness,
                                    confirm.model,
                                    confirm.label,
                                ));
                            }
                        }
                    }
                    Err(err) => this.report("Agent not changed", err),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Sleek in-app modal replacing the native OS sheet when switching a teammate's agent.
    pub(in crate::view) fn render_switch_agent_modal(
        &mut self,
        t: Tokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        use crate::hover_fade::HoverFadeExt;
        use crate::style::{r_lg, r_md, r_sm, r_xl};
        use crate::view::sidebar::{filled_button, text_button};
        use crate::view::{controls, dm_history};
        use gpui::relative;
        let (leaving, modal_gen, confirm) = match (
            self.model_menu.acp.switch_confirm.as_ref(),
            self.model_menu.acp.switch_leaving.as_ref(),
        ) {
            (Some(c), _) => (false, self.model_menu.acp.switch_gen, c.clone()),
            (None, Some((g, c))) => (true, *g, c.clone()),
            _ => return None,
        };
        let reduced = self.reduced();
        let now = std::time::Instant::now();
        let look = if reduced {
            if leaving {
                return None;
            }
            crate::motion::Look::REST
        } else if let Some(fx) = self.model_menu.acp.switch_fx.as_ref() {
            if fx.animating(now) {
                window.request_animation_frame();
            }
            fx.look_at(now)
        } else {
            crate::motion::Look::REST
        };

        let card_bg = dm_history::contact_card_bg(t);
        let card_border = dm_history::contact_card_border(t);
        let note_row = |icon: crate::icons::Icon, tint: gpui::Hsla, label: &'static str, text: String| {
            div()
                .w_full()
                .px(zpx(12.))
                .py(zpx(9.))
                .flex()
                .flex_row()
                .items_start()
                .gap(zpx(10.))
                .child(
                    div()
                        .mt(zpx(1.))
                        .size(zpx(18.))
                        .flex_none()
                        .rounded(zpx(5.))
                        .bg(tint.opacity(0.12))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(tint)
                        .child(icon.el(zpx(11.))),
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
                                .text_size(zpx(11.5))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(c(t.text))
                                .child(label),
                        )
                        .child(
                            div()
                                .text_size(zpx(12.))
                                .line_height(zpx(16.5))
                                .text_color(c(t.text_muted))
                                .child(text),
                        ),
                )
        };

        let mut notes = div()
            .w_full()
            .rounded(r_lg())
            .bg(card_bg)
            .border_1()
            .border_color(card_border)
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(note_row(
                crate::icons::Icon::Info,
                c(t.text_muted),
                "Context & history",
                confirm.summary.clone(),
            ));
        if confirm.auto_approve_note {
            notes = notes
                .child(
                    div()
                        .mx(zpx(12.))
                        .h(px(1.))
                        .bg(dm_history::contact_card_divider(t)),
                )
                .child(note_row(
                    crate::icons::Icon::Alert,
                    c(t.warning),
                    "Approvals",
                    "Keel will automatically approve this agent’s requests in this DM."
                        .to_string(),
                ));
        }
        if confirm.offer_handover {
            notes = notes
                .child(
                    div()
                        .mx(zpx(12.))
                        .h(px(1.))
                        .bg(dm_history::contact_card_divider(t)),
                )
                .child(note_row(
                    crate::icons::Icon::Comment,
                    c(t.info),
                    "Draft handover",
                    "Copies recent messages into the composer for review. Nothing is sent automatically."
                        .to_string(),
                ));
        }

        let confirm_plain = confirm.clone();
        let confirm_handover = confirm.clone();
        let footer = if confirm.offer_handover {
            div()
                .pt_1()
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    text_button("switch-agent-cancel", "Cancel", t)
                        .h(zpx(30.))
                        .px_3()
                        .py_0()
                        .flex_none()
                        .whitespace_nowrap()
                        .flex()
                        .items_center()
                        .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.dismiss_switch_agent_modal(cx);
                        })),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .id("switch-agent-handover")
                                .role(gpui::Role::Button)
                                .aria_label("Switch and draft handover")
                                .focusable()
                                .tab_stop(true)
                                .h(zpx(30.))
                                .px_3()
                                .flex_none()
                                .whitespace_nowrap()
                                .rounded(r_md())
                                .bg(card_bg)
                                .border_1()
                                .border_color(card_border)
                                .flex()
                                .items_center()
                                .cursor_pointer()
                                .t_small()
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(c(t.text))
                                .hover_fade(c(t.hover), Some(c(t.selected)))
                                .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                                .focus_visible(|s| {
                                    s.shadow(controls::settings_focus_outline(t))
                                })
                                .child("Switch & draft handover")
                                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                    this.commit_switch_agent(
                                        confirm_handover.clone(),
                                        true,
                                        window,
                                        cx,
                                    );
                                })),
                        )
                        .child(
                            filled_button("switch-agent-confirm", "Switch agent", t.accent, t)
                                .h(zpx(30.))
                                .px_3()
                                .py_0()
                                .flex_none()
                                .whitespace_nowrap()
                                .flex()
                                .items_center()
                                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                    this.commit_switch_agent(
                                        confirm_plain.clone(),
                                        false,
                                        window,
                                        cx,
                                    );
                                })),
                        ),
                )
        } else {
            div()
                .pt_1()
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .justify_end()
                .gap_2()
                .child(
                    text_button("switch-agent-cancel", "Cancel", t)
                        .h(zpx(30.))
                        .px_3()
                        .py_0()
                        .flex_none()
                        .whitespace_nowrap()
                        .flex()
                        .items_center()
                        .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.dismiss_switch_agent_modal(cx);
                        })),
                )
                .child(
                    filled_button("switch-agent-confirm", "Switch agent", t.accent, t)
                        .h(zpx(30.))
                        .px_3()
                        .py_0()
                        .flex_none()
                        .whitespace_nowrap()
                        .flex()
                        .items_center()
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.commit_switch_agent(confirm_plain.clone(), false, window, cx);
                        })),
                )
        };

        let card = div()
            .id(("switch-agent-card", modal_gen as usize))
            .w(zpx(if confirm.offer_handover { 468. } else { 420. }))
            .max_w(relative(0.92))
            .p_5()
            .floating_surface(t)
            .rounded(r_xl())
            .shadow(crate::style::elevation_modal(t))
            .flex()
            .flex_col()
            .gap(zpx(14.))
            .cursor_default()
            .on_click(|_: &ClickEvent, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_start()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(zpx(15.5))
                            .line_height(zpx(21.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(c(t.text))
                            .child(confirm.title.clone()),
                    )
                    .child(
                        div()
                            .id("switch-agent-close-x")
                            .role(gpui::Role::Button)
                            .aria_label("Close")
                            .focusable()
                            .tab_stop(true)
                            .size(zpx(24.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(r_sm())
                            .text_color(c(t.text_faint))
                            .cursor_pointer()
                            .hover(|s| s.text_color(c(t.text)))
                            .hover_fade(c(t.hover), Some(c(t.selected)))
                            .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                            .focus_visible(|s| {
                                s.shadow(controls::settings_focus_outline(t))
                            })
                            .child(crate::icons::Icon::Close.sized(crate::icons::IconSize::Xs))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.dismiss_switch_agent_modal(cx);
                            })),
                    ),
            )
            .child(notes)
            .child(footer);

        let scrim_wash = gpui::Hsla {
            h: 0.,
            s: 0.,
            l: 0.,
            a: crate::motion::MODAL_SCRIM_ALPHA * look.opacity,
        };
        let mut root = div()
            .id(("switch-agent-scrim", modal_gen as usize))
            .absolute()
            .inset_0()
            .occlude()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .id(("switch-agent-scrim-wash", modal_gen as usize))
                    .absolute()
                    .inset_0()
                    .bg(scrim_wash)
                    .when(!leaving, |d| {
                        d.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.dismiss_switch_agent_modal(cx);
                        }))
                    }),
            )
            .child(
                div()
                    .relative()
                    .top(zpx(look.dy))
                    .opacity(look.opacity)
                    .max_w(relative(0.92))
                    .flex()
                    .justify_center()
                    .child(card),
            );
        if leaving {
            root = root.child(div().absolute().inset_0().occlude());
        }
        Some(root.into_any_element())
    }

    pub(in crate::view) fn model_menu_native_harness(&self) -> String {
        if self.selected_harness_is_external() {
            crate::composer::HarnessOption::default_id(&self.harnesses)
                .unwrap_or_else(|| "keel".into())
        } else {
            self.selected_harness.clone()
        }
    }

    pub(in crate::view) fn can_open_external_models(&self) -> bool {
        self.selected_harness_is_external()
            && !self.selected_harness_missing()
            && (self.current_chat.is_none()
                || self.active_status() == Some(keel_proto::ChatStatus::Idle)
                || self.active_bot().is_some()
                    && self.active_status() == Some(keel_proto::ChatStatus::Aborted))
    }

    pub(in crate::view) fn external_model_save_pending(&self) -> bool {
        self.model_menu
            .acp
            .saving
            .as_ref()
            .is_some_and(|scope| scope.chat_id.is_some() && scope.chat_id == self.current_chat)
    }

    pub(in crate::view) fn external_model_label(&self) -> String {
        let label = self.harness_label();
        self.model_menu
            .acp
            .label
            .as_ref()
            .filter(|(h, id, _)| h == &self.selected_harness && id == &self.selected_model)
            .map_or(label, |(_, _, name)| name.clone())
    }

    fn acp_scope(&self, harness: &str) -> Option<Scope> {
        if !self
            .harnesses
            .iter()
            .any(|h| h.id == harness && h.external && h.installed)
            || crate::composer::external_agent_setup(harness).is_none()
        {
            return None;
        }
        if let Some(chat_id) = self.current_chat.as_ref() {
            let chat = self.state.chats.get(chat_id)?;
            let teammate = self.active_bot().is_some();
            if chat.status != keel_proto::ChatStatus::Idle
                && !(teammate && chat.status == keel_proto::ChatStatus::Aborted)
            {
                return None;
            }
            if teammate && chat.harness != harness {
                // Browse an unbound agent in its isolated discovery workspace.
                return Some(Scope {
                    harness: harness.into(),
                    chat_id: None,
                });
            }
            if chat.harness != harness {
                return None;
            }
        }
        Some(Scope {
            harness: harness.into(),
            chat_id: self.current_chat.clone(),
        })
    }

    /// Explicitly browsing a logo may inspect vendor configuration, never bind a chat.
    pub(in crate::view) fn open_current_external_models(&mut self, cx: &mut Context<Self>) {
        if self.can_open_external_models() {
            self.model_menu_load_acp(self.selected_harness.clone(), None, false, cx);
            self.restore_cached_acp_detail(cx);
        }
    }

    fn selected_acp_scope(&self) -> Scope {
        Scope {
            harness: self.selected_harness.clone(),
            chat_id: self.current_chat.clone(),
        }
    }

    /// Restore the chip even during a turn or before harness detection finishes.
    /// Only read the engine cache here. Live discovery requires an idle picker.
    pub(in crate::view) fn restore_cached_acp_detail(&mut self, cx: &mut Context<Self>) {
        let model = self.selected_model.clone();
        if model.is_empty() || model == "agent-default" {
            return;
        }
        let scope = self.selected_acp_scope();
        let Some(client) = self.client.clone() else {
            return;
        };
        let params = scope.catalog_params(Some(&model));
        let key = RequestKey {
            scope,
            model: Some(model.clone()),
        };
        let state = &mut self.model_menu.acp;
        // Sessions can switch many times without the picker resetting its cache.
        state
            .entries
            .retain(|k, _| k.scope.chat_id == key.scope.chat_id);
        if state.entries.contains_key(&key) {
            return;
        }
        state.serial = state.serial.wrapping_add(1);
        let serial = state.serial;
        state.entries.insert(
            key.clone(),
            Entry {
                serial,
                ..Entry::default()
            },
        );
        cx.spawn(async move |this, cx| {
            let passive = client
                .call("cached_acp_models", params)
                .await
                .ok()
                .and_then(|value| read_cached_detail(value, &model));
            let _ = this.update(cx, |this, cx| {
                this.accept_acp_catalog(&key, serial, passive, None, cx);
            });
        })
        .detach();
    }

    pub(in crate::view) fn model_menu_search_acp(&mut self, cx: &mut Context<Self>) {
        if !self.model_picker_is_open() || self.picker_filter.read(cx).value().trim().is_empty() {
            return;
        }
        for id in self.eligible_acp_agents() {
            self.model_menu_load_acp(id, None, false, cx);
        }
    }

    fn eligible_acp_agents(&self) -> Vec<String> {
        self.picker_agent_tabs()
            .into_iter()
            .filter_map(|tab| match tab {
                ProviderTab::Agent(id) => Some(id),
                _ => None,
            })
            .collect()
    }

    pub(super) fn model_menu_load_acp(
        &mut self,
        harness: String,
        model: Option<String>,
        force: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(scope) = self.acp_scope(&harness) else {
            return;
        };
        let Some(client) = self.client.clone() else {
            return;
        };
        let params = scope.catalog_params(model.as_deref());
        let key = RequestKey { scope, model };
        let mut live_params = params.clone();
        if key.model.is_none() {
            live_params["warm"] = serde_json::json!(true);
        }
        let state = &mut self.model_menu.acp;
        // Keep a small warm ring separate from the base list.
        if !state.entries.contains_key(&key)
            && key.model.is_some()
            && state
                .entries
                .keys()
                .filter(|other| other.model.is_some())
                .count()
                >= 24
            && let Some(evict) = state
                .entries
                .iter()
                .filter(|(k, e)| k.model.is_some() && !e.loading)
                .min_by_key(|(_, e)| e.serial)
                .map(|(k, _)| k.clone())
        {
            state.entries.remove(&evict);
        }
        if !force
            && key.model.as_deref().is_some_and(|model| {
                state
                    .entry(&key.scope, None)
                    .and_then(|entry| entry.catalog.as_ref())
                    .is_some_and(|catalog| catalog.current_model.as_deref() == Some(model))
            })
        {
            return;
        }
        let entry = state.entries.entry(key.clone()).or_default();
        if key.model.is_some() && entry.catalog.is_some() && !force {
            return;
        }
        if entry.loading {
            entry.latest_open = state.open;
            return;
        }
        if !force && entry.latest_open == state.open {
            return;
        }
        state.serial = state.serial.wrapping_add(1);
        let serial = state.serial;
        entry.serial = serial;
        entry.latest_open = state.open;
        entry.error = None;
        entry.loading = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let saved = client.call("cached_acp_models", params.clone()).await.ok();
            let cached = saved.and_then(|value| match key.model.as_deref() {
                Some(model) => read_cached_detail(value, model),
                None => read_cached(value),
            });
            // Exact prepared model detail is sufficient for its slider; do
            // not re-launch a vendor process when the cache has the answer.
            if key.model.is_some()
                && !force
                && let Some(catalog) = cached
            {
                let _ = this.update(cx, |this, cx| {
                    this.accept_acp_catalog(&key, serial, None, Some(Ok(catalog)), cx);
                });
                return;
            }
            let _ = this.update(cx, |this, cx| {
                this.accept_acp_catalog(&key, serial, cached, None, cx);
            });
            let result = client
                .call("list_acp_models", live_params)
                .await
                .and_then(Catalog::read);
            let _ = this.update(cx, |this, cx| {
                this.accept_acp_catalog(&key, serial, None, Some(result), cx);
            });
        })
        .detach();
    }

    fn accept_acp_catalog(
        &mut self,
        key: &RequestKey,
        serial: u64,
        cached: Option<Catalog>,
        refresh: Option<Result<Catalog, String>>,
        cx: &mut Context<Self>,
    ) {
        // A reply may finish as the user changes chats. Settle the exact
        // request slot if it still exists; only active scope may update ink.
        let active = self.acp_scope(&key.scope.harness).as_ref() == Some(&key.scope);
        let state = &mut self.model_menu.acp;
        let Some(entry) = state
            .entries
            .get_mut(key)
            .filter(|entry| entry.serial == serial)
        else {
            return;
        };
        if let Some(result) = refresh {
            entry.refreshed(result);
        } else {
            entry.use_cached(cached);
        }
        if active
            && self.selected_harness == key.scope.harness
            && let Some(row) = entry
                .catalog
                .as_ref()
                .and_then(|catalog| catalog.model(&self.selected_model))
        {
            state.label = Some((key.scope.harness.clone(), row.id.clone(), row.name.clone()));
        }
        cx.notify();
    }

    pub(in crate::view) fn external_effort_label(&self) -> Option<String> {
        let catalog = self.acp_reasoning_catalog(&self.selected_acp_scope(), &self.selected_model);
        external_effort_name(catalog, &self.selected_effort)
    }

    /// Global search uses the same name/id ranking as a regular model. ACP
    /// catalogs remain separate groups even if an actual model name repeats.
    pub(super) fn global_acp_hits(
        &self,
        query: &str,
    ) -> (Vec<(String, Vec<OptionRow>)>, bool, bool) {
        let mut groups = Vec::new();
        let mut loading = false;
        let mut incomplete = false;
        for id in self.eligible_acp_agents() {
            let Some(scope) = self.acp_scope(&id) else {
                continue;
            };
            match self.model_menu.acp.entry(&scope, None) {
                Some(entry) if entry.catalog.is_some() => {
                    let models = search_catalog(entry.catalog.as_ref().unwrap(), query);
                    if !models.is_empty() {
                        groups.push((id, models));
                    }
                    incomplete |= entry.error.is_some();
                }
                Some(entry) => {
                    loading |= entry.loading;
                    incomplete |= entry.error.is_some();
                }
                None => loading = true,
            }
        }
        (groups, loading, incomplete)
    }

    pub(super) fn model_menu_choose_acp(
        &mut self,
        choice: Choice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.model_picker_is_open() || self.model_menu.acp.saving.is_some() {
            return;
        }
        let Choice::Model { harness, id: model } = &choice;
        let query = self.picker_filter.read(cx).value().trim().to_lowercase();
        if query.is_empty() {
            if self.model_menu.active_tab.as_ref() != Some(&ProviderTab::Agent(harness.clone())) {
                return;
            }
        } else if query != self.model_menu.query
            || !self.model_menu.nav.contains(&Nav::Agent(choice.clone()))
        {
            return;
        }
        let Some(scope) = self.acp_scope(harness) else {
            return;
        };
        let Some(row) = self
            .model_menu
            .acp
            .entry(&scope, None)
            .and_then(|entry| entry.catalog.as_ref())
            .and_then(|catalog| catalog.model(model))
        else {
            return;
        };
        let label = row.name.clone();
        let on_model = self.selected_harness == scope.harness && self.selected_model == *model;
        self.model_menu_clear_effort_focus();
        if on_model {
            self.model_menu_load_acp(scope.harness, Some(model.clone()), false, cx);
            self.picker_filter.update(cx, |s, cx| s.focus(window, cx));
            cx.notify();
            return;
        }
        if self.active_bot().is_some() && self.selected_harness != scope.harness {
            self.switch_teammate_model(scope.harness, model.clone(), label, window, cx);
            return;
        }
        if scope.chat_id.is_none() {
            if self.selected_harness != scope.harness {
                self.select_harness(scope.harness.clone(), cx);
            }
            self.model_menu.active_tab = Some(ProviderTab::Agent(scope.harness.clone()));
        }
        self.save_acp_selection(scope, model.clone(), String::new(), label, true, cx);
        self.picker_filter.update(cx, |s, cx| s.focus(window, cx));
    }

    pub(super) fn commit_acp_effort(&mut self, level: String, cx: &mut Context<Self>) {
        if self.model_menu.acp.saving.is_some() {
            return;
        }
        let Some(scope) = self.acp_scope(&self.selected_harness) else {
            return;
        };
        let model = self.selected_model.clone();
        if !self
            .acp_reasoning_catalog(&scope, &model)
            .is_some_and(|catalog| catalog.reasoning.iter().any(|row| row.id == level))
        {
            return;
        }
        let label = self.external_model_label();
        self.save_acp_selection(scope, model, level, label, false, cx);
    }

    fn save_acp_selection(
        &mut self,
        scope: Scope,
        model: String,
        effort: String,
        label: String,
        read_reasoning: bool,
        cx: &mut Context<Self>,
    ) {
        if scope.chat_id.is_none() {
            self.apply_acp_model(&scope, model.clone(), effort, label);
            if read_reasoning {
                self.model_menu_load_acp(scope.harness, Some(model), false, cx);
            }
            cx.notify();
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        self.model_menu.acp.saving = Some(scope.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = client
                .call(
                    "set_chat_options",
                    serde_json::json!({
                        "chat_id": &scope.chat_id, "model": &model, "reasoning": &effort,
                    }),
                )
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.model_menu.acp.saving.as_ref() != Some(&scope) {
                    return;
                }
                this.model_menu.acp.saving = None;
                match result {
                    Ok(_) => {
                        this.apply_acp_model(&scope, model.clone(), effort, label);
                        if read_reasoning
                            && this.acp_scope(&scope.harness).as_ref() == Some(&scope)
                            && this.model_picker_is_open()
                        {
                            this.model_menu_load_acp(scope.harness, Some(model), false, cx);
                        }
                    }
                    Err(err) => this.report(
                        if read_reasoning {
                            "Model not changed"
                        } else {
                            "Effort not changed"
                        },
                        err,
                    ),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn apply_acp_model(&mut self, scope: &Scope, model: String, effort: String, label: String) {
        if let Some(id) = &scope.chat_id
            && let Some(chat) = self
                .state
                .chats
                .get_mut(id)
                .filter(|chat| chat.harness == scope.harness)
        {
            chat.model.clone_from(&model);
            chat.reasoning.clone_from(&effort);
            chat.reasoning_known = true;
        }
        if self.current_chat == scope.chat_id && self.selected_harness == scope.harness {
            self.model_menu.acp.label = Some((scope.harness.clone(), model.clone(), label));
            self.selected_model = model;
            self.selected_effort = effort;
        }
    }

    fn acp_reasoning_catalog(&self, scope: &Scope, model: &str) -> Option<&Catalog> {
        self.model_menu
            .acp
            .entry(scope, Some(model))
            .and_then(|entry| entry.catalog.as_ref())
            .filter(|catalog| catalog.current_model.as_deref() == Some(model))
            .or_else(|| {
                self.model_menu
                    .acp
                    .entry(scope, None)
                    .and_then(|entry| entry.catalog.as_ref())
                    .filter(|catalog| catalog.current_model.as_deref() == Some(model))
            })
    }

    pub(super) fn acp_effort_stops(&self) -> (Vec<EffortStop>, Option<String>) {
        let Some(scope) = self.acp_scope(&self.selected_harness) else {
            return (Vec::new(), None);
        };
        self.acp_reasoning_catalog(&scope, &self.selected_model)
            .map_or_else(|| (Vec::new(), None), Catalog::effort_stops)
    }

    pub(super) fn render_acp_model_rows(
        &self,
        harness: &str,
        hi: usize,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> Vec<(AnyElement, Option<Nav>)> {
        let Some(scope) = self.acp_scope(harness) else {
            return Vec::new();
        };
        let state = &self.model_menu.acp;
        let entry = state.entry(&scope, None);
        let catalog = entry.and_then(|entry| entry.catalog.as_ref());
        let mut result = Vec::new();
        let selected = self.selected_harness == harness;
        let enabled = state.saving.is_none();
        if let Some(catalog) = catalog {
            for row in &catalog.models {
                let nav = Nav::Agent(Choice::Model {
                    harness: harness.into(),
                    id: row.id.clone(),
                });
                let index = result.len();
                result.push((
                    model_picker_row(
                        "agent",
                        &row.as_model(),
                        &nav,
                        selected && self.selected_model == row.id,
                        None,
                        false,
                        index,
                        hi,
                        enabled,
                        t,
                        row.context_bound(),
                        cx,
                    ),
                    enabled.then_some(nav),
                ));
            }
            if selected
                && let Some(error) = state
                    .entry(&scope, Some(&self.selected_model))
                    .and_then(|entry| entry.error.as_ref())
            {
                let id = harness.to_owned();
                let model = self.selected_model.clone();
                let error: String = error
                    .chars()
                    .map(|ch| if ch.is_control() { ' ' } else { ch })
                    .take(240)
                    .collect();
                result.push((
                    super::super::menu_item("acp-effort-retry", t, true, false)
                        .h(zpx(ROW_H))
                        .text_color(c(t.text_muted))
                        .child("Couldn’t refresh effort · Retry")
                        .keel_tooltip(move |_, cx| cx.new(|_| Tip::new(error.clone(), t)).into())
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.model_menu_load_acp(id.clone(), Some(model.clone()), true, cx);
                        }))
                        .into_any_element(),
                    None,
                ));
            }
            if catalog.models.is_empty() {
                result.push((
                    model_list_status("This agent did not advertise a selectable model.", t),
                    None,
                ));
            }
        } else if entry.is_none_or(|entry| entry.loading) {
            result.push((model_list_status("Checking agent models…", t), None));
        }
        if state.saving.as_ref() == Some(&scope) {
            result.push((model_list_status("Applying selection…", t), None));
        }
        if let Some(error) = entry.and_then(|entry| entry.error.as_ref()) {
            let id = harness.to_owned();
            let message: String = error
                .chars()
                .map(|ch| if ch.is_control() { ' ' } else { ch })
                .take(240)
                .collect();
            let caption = if catalog.is_some() {
                "Couldn’t refresh · Retry".into()
            } else {
                format!("{message} · Retry")
            };
            result.push((
                super::super::menu_item("acp-model-retry", t, true, false)
                    .h(zpx(ROW_H))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(c(t.text_muted))
                            .child(caption),
                    )
                    .keel_tooltip(move |_, cx| cx.new(|_| Tip::new(message.clone(), t)).into())
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.model_menu_load_acp(id.clone(), None, true, cx);
                    }))
                    .into_any_element(),
                None,
            ));
        }
        result
    }
}

fn search_catalog(catalog: &Catalog, query: &str) -> Vec<OptionRow> {
    let mut hits: Vec<_> = catalog
        .models
        .iter()
        .filter_map(|row| {
            model_menu::fuzzy_score(query, &row.name, &row.id).map(|score| (score, row))
        })
        .collect();
    hits.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    hits.into_iter().map(|(_, row)| row.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::composer::HarnessOption;
    use serde_json::json;

    #[test]
    fn teammate_picker_offers_other_agents_even_in_the_creator_dm() {
        for current in ["keel", "acp_factory", "acp_antigravity"] {
            assert_eq!(picker_binding(Some("dm"), true, current), None);
            assert_eq!(
                picker_binding(Some("ordinary"), false, current),
                Some(current)
            );
        }
    }

    #[test]
    fn installed_agent_tabs_are_hidden_in_native_chats_and_never_add_a_fallback() {
        let rows = json!([
            {"id":"keel", "installed":true},
            {"id":"acp_factory", "installed":true, "external":true},
            {"id":"acp_antigravity", "installed":false, "external":true},
            {"id":"acp_claude", "installed":true, "external":true},
            {"id":"acp_unknown", "installed":true, "external":true}
        ]);
        let harnesses = HarnessOption::parse_list(rows.as_array().unwrap());
        assert_eq!(
            installed_agent_tabs(&harnesses, None),
            [
                ProviderTab::Agent("acp_factory".into()),
                ProviderTab::Agent("acp_claude".into())
            ]
        );
        assert!(installed_agent_tabs(&harnesses, Some("keel")).is_empty());
        assert!(installed_agent_tabs(&harnesses, Some("acp_antigravity")).is_empty());
        assert_eq!(
            installed_agent_tabs(&harnesses, Some("acp_factory")),
            [ProviderTab::Agent("acp_factory".into())]
        );
        assert_eq!(
            HarnessOption::default_id(&harnesses).as_deref(),
            Some("keel")
        );
    }

    #[test]
    fn no_project_browsing_never_sends_workspace_or_previous_native_model() {
        // The normal composer can still be pointing at a native model when
        // either installed agent tab is browsed. Scope carries neither field.
        for harness in ["acp_factory", "acp_antigravity"] {
            let scope = Scope {
                harness: harness.into(),
                chat_id: None,
            };
            assert_eq!(scope.catalog_params(None), json!({"harness":harness}));
            assert_eq!(
                scope.catalog_params(Some("model:Exact@42")),
                json!({"harness":harness, "model":"model:Exact@42"})
            );
        }
    }

    #[test]
    fn existing_chat_catalog_uses_only_the_stable_scope_and_explicit_model() {
        let scope = Scope {
            harness: "acp_factory".into(),
            chat_id: Some("chat-1".into()),
        };
        assert_eq!(
            scope.catalog_params(None),
            json!({"harness":"acp_factory", "chat_id":"chat-1"})
        );
        assert_eq!(
            scope.catalog_params(Some("droid:Exact_123")),
            json!({"harness":"acp_factory", "chat_id":"chat-1", "model":"droid:Exact_123"})
        );
    }

    #[test]
    fn catalog_uses_exact_reported_ids_and_model_scoped_reasoning() {
        let catalog = Catalog::read(json!({
            "models": [{"id":"Cold-Moon@123", "name":"Cold Moon"}, {"id":"desk:large", "name":"Desk Large"}],
            "reasoning":[{"id":"effort:wide", "name":"Wide"}],
            "current_model":"Cold-Moon@123", "current_reasoning":"effort:wide"
        })).unwrap();
        assert_eq!(catalog.model("Cold-Moon@123").unwrap().name, "Cold Moon");
        assert!(catalog.model("cold-moon@123").is_none());
        assert!(catalog.model("agent-default").is_none());
        assert_eq!(
            catalog.reasoning_for("Cold-Moon@123", None)[0].id,
            "effort:wide"
        );
        assert!(catalog.reasoning_for("desk:large", None).is_empty());
        assert!(
            catalog
                .reasoning_for("Cold-Moon@123", Some("desk:large"))
                .is_empty()
        );
        assert_eq!(
            catalog.reasoning_for("desk:large", Some("desk:large"))[0].id,
            "effort:wide"
        );
    }

    #[test]
    fn malformed_catalog_does_not_become_a_pickable_default() {
        assert!(
            Catalog::read(json!({"models": [], "reasoning": []}))
                .unwrap()
                .models
                .is_empty()
        );
        let row = json!({"id":"droid/model", "name":"Droid"});
        assert!(Catalog::read(json!({"models": [row, row], "reasoning": []})).is_err());
        assert!(
            Catalog::read(json!({"models":[{"id":"", "name":"Blank"}], "reasoning":[]})).is_err()
        );
    }

    #[test]
    fn cached_rows_survive_refresh_errors_and_replace_only_on_success() {
        let first = json!({"known":true,"updated_at_ms":5,
            "models":[{"id":"a","name":"A","context_window": 8192}],"reasoning":[]});
        let mut entry = Entry {
            loading: true,
            ..Entry::default()
        };
        entry.use_cached(read_cached(first));
        assert!(entry.loading);
        assert_eq!(
            entry.catalog.as_ref().unwrap().models[0]
                .as_model()
                .context_window,
            Some(8192)
        );
        entry.refreshed(Err("Sign in first".into()));
        assert!(entry.error.is_some());
        assert_eq!(entry.catalog.as_ref().unwrap().models[0].id, "a");
        entry.refreshed(Catalog::read(
            json!({"models":[{"id":"b","name":"B"}],"reasoning":[]}),
        ));
        assert!(entry.error.is_none());
        assert_eq!(entry.catalog.as_ref().unwrap().models[0].id, "b");
        assert_eq!(
            entry.catalog.as_ref().unwrap().models[0]
                .as_model()
                .context_window,
            None
        );
        assert!(
            read_cached(json!({"known":false,"updated_at_ms":null,"models":[],"reasoning":[]}))
                .is_none()
        );
    }

    #[test]
    fn slider_stops_use_exact_sparse_ids_labels_and_provider_current_only() {
        let catalog = Catalog::read(json!({"models":[{"id":"real","name":"Real"}],
            "current_model":"real", "current_reasoning":"high-v2",
            "reasoning":[{"id":"small","name":"Quick scan"},{"id":"high-v2","name":"Deep proof"}]
        }))
        .unwrap();
        let (stops, current) = catalog.effort_stops();
        assert_eq!(
            stops
                .iter()
                .map(|s| (s.id.as_str(), s.label.as_str()))
                .collect::<Vec<_>>(),
            [("small", "Quick scan"), ("high-v2", "Deep proof")]
        );
        assert_eq!(current.as_deref(), Some("high-v2"));
        let (empty, no_current) = Catalog::read(json!({"models":[],"reasoning":[],
            "current_reasoning":"unverified"}))
        .unwrap()
        .effort_stops();
        assert!(empty.is_empty() && no_current.is_none());
    }

    #[test]
    fn reopened_saved_effort_comes_only_from_the_exact_passive_detail() {
        let cached = json!({"known":true,"updated_at_ms":5,
            "models":[{"id":"other","name":"Other"},{"id":"saved","name":"Saved model"}],
            "current_model":"saved", "current_reasoning":"precise",
            "reasoning":[{"id":"precise","name":"Precise"}]
        });
        let other = read_cached_detail(cached.clone(), "other");
        assert_eq!(external_effort_name(other.as_ref(), ""), None);
        let restored = read_cached_detail(cached, "saved").unwrap();
        assert_eq!(
            external_effort_name(Some(&restored), "").as_deref(),
            Some("Precise")
        );
        assert_eq!(
            external_effort_name(Some(&restored), "high").as_deref(),
            Some("High")
        );
        assert_eq!(
            restored.reasoning_for("saved", Some("saved"))[0].id,
            "precise"
        );
    }

    #[test]
    fn reopening_keeps_base_rows_but_not_other_chat_or_model_detail() {
        let mut state = PickerState::default();
        for (chat_id, model) in [(None, None), (None, Some("a")), (Some("other"), None)] {
            let scope = Scope {
                harness: "acp_factory".into(),
                chat_id: chat_id.map(str::to_owned),
            };
            state.entries.insert(
                RequestKey {
                    scope,
                    model: model.map(str::to_owned),
                },
                Entry::default(),
            );
        }
        state.reset_surface(None);
        assert_eq!(state.entries.len(), 1);
        assert!(
            state
                .entries
                .keys()
                .all(|key| key.scope.chat_id.is_none() && key.model.is_none())
        );
    }

    #[test]
    fn documented_neon_context_does_not_pollute_other_models_or_infer_token_counts() {
        let catalog = Catalog::read(json!({"models":[
            {"id":"neon", "name":"Gemini 4 Neon","context_window_upper_bound":"512K"},
            {"id":"desk", "name":"Desk Large", "context_window":8192},
            {"id":"other", "name":"Other"},
            {"id":"zero", "name":"Zero", "context_window":0, "context_window_upper_bound":"about lots"}
        ],"reasoning":[]})).unwrap();
        assert_eq!(catalog.model("neon").unwrap().context_bound(), Some("512K"));
        assert_eq!(
            catalog.model("neon").unwrap().as_model().context_window,
            None
        );
        assert_eq!(
            catalog.model("desk").unwrap().as_model().context_window,
            Some(8192)
        );
        assert_eq!(catalog.model("other").unwrap().context_bound(), None);
        assert_eq!(catalog.model("zero").unwrap().context_bound(), None);
        assert_eq!(
            catalog.model("zero").unwrap().as_model().context_window,
            None
        );
    }

    #[test]
    fn global_search_reuses_native_fuzzy_matching_without_inventing_context() {
        let catalog = Catalog::read(json!({"models":[
            {"id":"acp:exact","name":"Cold Moon","context_window":8192},
            {"id":"desk:large","name":"Desk Large"}
        ],"reasoning":[]}))
        .unwrap();
        let matches = search_catalog(&catalog, "cld moon");
        assert_eq!(matches[0].id, "acp:exact");
        assert_eq!(matches[0].as_model().context_window, Some(8192));
        assert!(search_catalog(&catalog, "Luna").is_empty());
        assert_eq!(
            search_catalog(&catalog, "desk")[0]
                .as_model()
                .context_window,
            None
        );
    }
}
