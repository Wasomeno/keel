//! Settings → Accounts: model providers, OAuth / device sign-in flows,
//! inline masked API key editor, and two-click disconnect confirmation.

use gpui::{AnyElement, ClickEvent, Context, ElementId, IntoElement, div, prelude::*};
use keel_theme::Tokens;

use super::super::KeelWindow;
use super::controls::{ButtonKind, button, card_group_header, icon_button, labeled_toggle, settings_card, setting_row_info};
use super::{
    Account, ApiKeyEditState, CustomCheck, CustomFormTarget, CustomProtocolUi, HarnessStatus,
    SavedEndpoint, SignInUi, parse_context_windows,
};
use crate::icons::Icon;
use crate::style::{KeelStyled, MONO, c, r_md, zpx};

/// Caption under the "Model providers" label.
const PROVIDERS_CAPTION: &str = "Sign-in opens in your browser. Credentials stay local to Keel.";
const EXTERNAL_CAPTION: &str = "Install and sign in outside Keel, then refresh. Tool settings apply from the next turn in Keel only.";
/// Caption under the "Custom endpoints" label.
const CUSTOM_CAPTION: &str = "OpenAI- or Anthropic-compatible servers. Keys stay on this Mac.";
/// Model chips shown after a check before "+N more".
const CUSTOM_CHIPS: usize = 6;

/// `http://` or `https://`, then a host, and no spaces: enough to enable
/// Check. The engine normalizes and validates for real.
pub(in crate::view) fn is_http_url(text: &str) -> bool {
    let text = text.trim();
    let Some((scheme, rest)) = text.split_once("://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    (scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
        && !host.is_empty()
        && !host.starts_with(':')
        && !host.contains('@')
        && !text.contains(char::is_whitespace)
}

/// The first `cap` models and how many more there are.
pub(in crate::view) fn chip_split(models: &[String], cap: usize) -> (&[String], usize) {
    let shown = models.len().min(cap);
    (&models[..shown], models.len() - shown)
}

/// Split a comma-, semicolon-, or newline-separated model list into trimmed,
/// deduplicated model ids while keeping order.
pub(super) fn parse_manual_models(text: &str) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for raw in text.split([',', ';', '\n']) {
        let id = raw.trim();
        if !id.is_empty() && seen.insert(id.to_string()) {
            out.push(id.to_string());
        }
    }
    out
}

/// Why Save is off for `name`, if it is: empty (no message), or a name
/// another saved endpoint has, ignoring case. The engine also rejects
/// built-in provider names.
pub(super) fn custom_name_issue(
    name: &str,
    saved: &[SavedEndpoint],
    editing: Option<&str>,
) -> Option<&'static str> {
    let name = name.trim();
    if name.is_empty() {
        return Some("");
    }
    let lower = name.to_lowercase();
    saved
        .iter()
        .any(|s| Some(s.id.as_str()) != editing && s.name.to_lowercase() == lower)
        .then_some("Another endpoint has this name")
}

/// A custom endpoint row's top line: the network tile, name and subline,
/// then `rhs`.
pub(super) fn custom_row_header(
    icon: Icon,
    name: String,
    subline: String,
    rhs: AnyElement,
    t: Tokens,
) -> gpui::Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(zpx(12.))
        .child(
            div()
                .size(zpx(28.))
                .flex_none()
                .rounded(r_md())
                .bg(c(t.input))
                .border_1()
                .border_color(c(t.border))
                .flex()
                .items_center()
                .justify_center()
                .child(icon.el(zpx(15.)).text_color(c(t.text_muted))),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(div().t_body().text_color(c(t.text)).child(name))
                .child(
                    div()
                        .t_small()
                        .text_color(c(t.text_muted))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(subline),
                ),
        )
        .child(rhs)
}

impl KeelWindow {
    /// Keel’s native agent and its connected providers.
    pub(in crate::view) fn load_agent_status(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let res = client
                .call(
                    "harness_status",
                    serde_json::json!({ "check_sign_in": true }),
                )
                .await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(v) => {
                        let rows = v["harnesses"]
                            .as_array()
                            .map(|r| r.iter().map(HarnessStatus::parse).collect());
                        this.harness_status = Some(rows.unwrap_or_default());
                        this.load_custom_endpoints(cx);
                        this.load_mcp_servers(cx);
                    }
                    Err(err) => this.report("couldn't check the agents", err),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn refresh_external_agents(&mut self, cx: &mut Context<Self>) {
        if self.external_agents_refreshing {
            return;
        }
        let Some(client) = self.client.clone() else { return; };
        self.external_agents_refreshing = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = client.call(
                "harness_status",
                serde_json::json!({ "check_sign_in": false }),
            ).await;
            let _ = this.update(cx, |this, cx| {
                this.external_agents_refreshing = false;
                this.provider_usage.invalidate("acp_factory");
                this.provider_usage.invalidate("acp_claude");
                match result {
                    Ok(v) if v["harnesses"].is_array() => {
                        let statuses = this.harness_status.get_or_insert_with(Vec::new);
                        statuses.retain(|row| !row.external);
                        statuses.extend(v["harnesses"].as_array().into_iter().flatten()
                            .map(HarnessStatus::parse).filter(|row| row.external));
                        this.load_harnesses(cx);
                    }
                    Ok(_) => this.report("Couldn't check external agents", "Invalid response"),
                    Err(err) => this.report("Couldn't check external agents", err),
                }
                cx.notify();
            });
        }).detach();
    }

    fn start_sign_in(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        self.sign_in = Some((
            id.clone(),
            SignInUi {
                state: "starting".into(),
                ..Default::default()
            },
        ));
        cx.notify();
        cx.spawn(async move |this, cx| {
            if let Err(err) = client
                .call("sign_in", serde_json::json!({ "provider": id }))
                .await
            {
                let _ = this.update(cx, |this, cx| {
                    this.sign_in = Some((
                        id.clone(),
                        SignInUi {
                            state: "failed".into(),
                            message: err,
                            ..Default::default()
                        },
                    ));
                    cx.notify();
                });
                return;
            }
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(500))
                    .await;
                let Ok(v) = client
                    .call("sign_in_status", serde_json::json!({ "provider": id }))
                    .await
                else {
                    continue;
                };
                let next = SignInUi::parse(&v);
                let over = this
                    .update(cx, |this, cx| {
                        let Some(last) = this
                            .sign_in
                            .as_ref()
                            .filter(|(p, _)| *p == id)
                            .map(|(_, s)| s.clone())
                        else {
                            return true;
                        };
                        let fresh = last.state != next.state || last.url != next.url;
                        if fresh && next.state == "device" {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                next.code.clone(),
                            ));
                        }
                        if fresh
                            && matches!(next.state.as_str(), "browser" | "device")
                            && !next.url.is_empty()
                        {
                            cx.open_url(&next.url);
                        }
                        let over = match next.state.as_str() {
                            "done" => {
                                this.switch_gen += 1;
                                this.auth_landed = Some((id.clone(), this.switch_gen));
                                this.sign_in = None;
                                this.load_agent_status(cx);
                                this.refresh_models(cx);
                                true
                            }
                            "idle" => {
                                this.sign_in = None;
                                true
                            }
                            state => {
                                let failed = state == "failed";
                                this.sign_in = Some((id.clone(), next));
                                failed
                            }
                        };
                        cx.notify();
                        over
                    })
                    .unwrap_or(true);
                if over {
                    break;
                }
            }
        })
        .detach();
    }

    fn refresh_models(&mut self, cx: &mut Context<Self>) {
        self.provider_usage.invalidate("openai");
        self.models.clear();
        self.models_ready_at.clear();
        self.models_error.clear();
        let harness = self.selected_harness.clone();
        if !harness.is_empty() {
            self.ensure_models(harness, cx);
        }
    }

    fn cancel_sign_in(&mut self, cx: &mut Context<Self>) {
        let Some((id, _)) = self.sign_in.take() else {
            return;
        };
        if let Some(client) = self.client.clone() {
            cx.spawn(async move |_, _| {
                let _ = client
                    .call("sign_in_cancel", serde_json::json!({ "provider": id }))
                    .await;
            })
            .detach();
        }
        cx.notify();
    }

    pub(in crate::view) fn bump_account_state(&mut self, provider: &str) {
        self.account_state_seq
            .entry(provider.to_string())
            .and_modify(|n| *n += 1)
            .or_insert(1);
    }

    pub(in crate::view) fn open_api_key_edit(
        &mut self,
        provider: String,
        is_update: bool,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((prev, _)) = self.account_confirm.take() {
            self.bump_account_state(&prev);
        }
        self.api_key_closing = None;
        self.switch_gen += 1;
        let seq = self.switch_gen;
        self.api_key_edit = Some(ApiKeyEditState {
            provider,
            is_update,
            saving: false,
            revealed: false,
            error: None,
            seq,
        });
        let placeholder = if is_update {
            "Enter new API key"
        } else {
            "Enter API key"
        };
        self.api_key_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
            input.set_masked(true, window, cx);
            input.set_placeholder(placeholder, window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    pub(in crate::view) fn cancel_api_key_edit(
        &mut self,
        window: Option<&mut gpui::Window>,
        cx: &mut Context<Self>,
    ) {
        let taken = self.api_key_edit.take();
        if let Some(window) = window {
            self.api_key_input.update(cx, |input, cx| {
                input.set_value("", window, cx);
                input.set_masked(true, window, cx);
            });
        }
        if self.reduced() || self.menus_cut {
            self.api_key_closing = None;
        } else if let Some(edit) = taken {
            let provider = edit.provider;
            let seq = edit.seq;
            self.api_key_closing = Some((provider.clone(), seq));
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(160))
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if this.api_key_closing.as_ref() == Some(&(provider.clone(), seq)) {
                        this.api_key_closing = None;
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        cx.notify();
    }

    fn toggle_api_key_revealed(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        let Some(edit) = &mut self.api_key_edit else {
            return;
        };
        edit.revealed = !edit.revealed;
        let masked = !edit.revealed;
        self.api_key_input
            .update(cx, |input, cx| input.set_masked(masked, window, cx));
        cx.notify();
    }

    pub(in crate::view) fn save_api_key(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        let Some(edit) = &mut self.api_key_edit else {
            return;
        };
        if edit.saving {
            return;
        }
        let provider = edit.provider.clone();
        let api_key = self.api_key_input.read(cx).value().trim().to_string();
        if api_key.is_empty() {
            edit.error = Some("Paste an API key first".into());
            cx.notify();
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        edit.saving = true;
        edit.error = None;
        self.api_key_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
            input.set_masked(true, window, cx);
        });
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = client
                .call(
                    "set_provider_api_key",
                    serde_json::json!({ "provider": provider, "api_key": api_key }),
                )
                .await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(_) => {
                        this.api_key_edit = None;
                        this.api_key_closing = None;
                        this.switch_gen += 1;
                        this.auth_landed = Some((provider.clone(), this.switch_gen));
                        this.bump_account_state(&provider);
                        this.load_agent_status(cx);
                        this.refresh_models(cx);
                    }
                    Err(err) => {
                        if let Some(edit) = &mut this.api_key_edit
                            && edit.provider == provider
                        {
                            edit.saving = false;
                            edit.error = Some(err);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(in crate::view) fn arm_account_confirm(&mut self, provider: String, cx: &mut Context<Self>) {
        if self.account_busy.as_deref() == Some(provider.as_str()) {
            return;
        }
        if let Some((prev, _)) = self.account_confirm.take()
            && prev != provider
        {
            self.bump_account_state(&prev);
        }
        if let Some(edit) = self.api_key_edit.take() {
            self.api_key_closing = None;
            let _ = edit;
        }
        self.account_confirm_gen += 1;
        let seq = self.account_confirm_gen;
        self.account_confirm = Some((provider.clone(), seq));
        self.bump_account_state(&provider);
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(5))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this
                    .account_confirm
                    .as_ref()
                    .is_some_and(|(_, g)| *g == seq)
                {
                    this.cancel_account_confirm(cx);
                }
            });
        })
        .detach();
    }

    pub(in crate::view) fn cancel_account_confirm(&mut self, cx: &mut Context<Self>) {
        let Some((provider, _)) = self.account_confirm.take() else {
            return;
        };
        self.bump_account_state(&provider);
        cx.notify();
    }

    fn confirm_account_disconnect(&mut self, provider: String, cx: &mut Context<Self>) {
        self.account_confirm = None;
        self.bump_account_state(&provider);
        self.disconnect_provider(provider, cx);
    }

    fn disconnect_provider(&mut self, provider: String, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        self.account_busy = Some(provider.clone());
        if self
            .auth_landed
            .as_ref()
            .is_some_and(|(p, _)| *p == provider)
        {
            self.auth_landed = None;
        }
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = client
                .call(
                    "disconnect_provider",
                    serde_json::json!({ "provider": provider }),
                )
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.account_busy.as_deref() == Some(provider.as_str()) {
                    this.account_busy = None;
                    this.bump_account_state(&provider);
                }
                match res {
                    Ok(_) => {
                        this.load_agent_status(cx);
                        this.refresh_models(cx);
                    }
                    Err(err) => this.report("disconnect failed", err),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn load_custom_endpoints(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let res = client.call("custom_endpoints", serde_json::json!({})).await;
            let _ = this.update(cx, |this, cx| {
                if let Ok(v) = res {
                    let mut saved = SavedEndpoint::parse_list(&v);
                    // A row on its way out stays until its exit ends.
                    if let Some(leaving) = this.custom.leaving.clone()
                        && let Some(row) = this.custom.saved.iter().find(|s| s.id == leaving)
                        && !saved.iter().any(|s| s.id == leaving)
                    {
                        saved.push(row.clone());
                    }
                    this.custom.saved = saved;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Open the one custom endpoint form: blank for a new endpoint, or
    /// pre-filled (and already checked) for a saved one. Another open form
    /// is replaced in place.
    fn open_custom_form(
        &mut self,
        target: CustomFormTarget,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        if self.custom.form.as_ref() == Some(&target) {
            return;
        }
        let saved = match target.id() {
            Some(id) => match self.custom.saved.iter().find(|s| s.id == id) {
                Some(s) => Some(s.clone()),
                None => return,
            },
            None => None,
        };
        if let Some((prev, _)) = self.account_confirm.take() {
            self.bump_account_state(&prev);
        }
        self.switch_gen += 1;
        let url = saved
            .as_ref()
            .map(|s| s.base_url.clone())
            .unwrap_or_default();
        let name = saved.as_ref().map(|s| s.name.clone()).unwrap_or_default();
        let has_key = saved.as_ref().is_some_and(|s| s.has_key);
        let custom = &mut self.custom;
        custom.protocol = saved.as_ref().map(|s| s.protocol).unwrap_or_default();
        custom.form = Some(target);
        custom.seq = self.switch_gen;
        custom.closing = None;
        custom.saving = false;
        custom.save_error = None;
        custom.revealed = false;
        custom.manual_models = false;
        // A saved endpoint opens already checked, so renaming needs no re-check.
        match saved.filter(|s| !s.models.is_empty()) {
            Some(s) => {
                custom.check = CustomCheck::Ok {
                    base_url: s.base_url,
                    models: s.models,
                    model_context_windows: s.model_context_windows,
                };
                custom.checked_input = Some((url.clone(), String::new()));
            }
            None => {
                custom.check = CustomCheck::Idle;
                custom.checked_input = None;
            }
        }
        let key_hint = if has_key {
            "Leave empty to keep the saved key"
        } else {
            "Optional"
        };
        self.custom_name_input.update(cx, |input, cx| {
            input.set_value(name, window, cx);
            input.focus(window, cx);
        });
        self.custom_key_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
            input.set_masked(true, window, cx);
            input.set_placeholder(key_hint, window, cx);
        });
        self.custom_url_input
            .update(cx, |input, cx| input.set_value(url, window, cx));
        self.custom_models_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        cx.notify();
    }

    fn close_custom_form(&mut self, window: Option<&mut gpui::Window>, cx: &mut Context<Self>) {
        let Some(target) = self.custom.form.take() else {
            return;
        };
        self.custom.check = CustomCheck::Idle;
        self.custom.checked_input = None;
        self.custom.manual_models = false;
        self.custom.saving = false;
        self.custom.save_error = None;
        if let Some(window) = window {
            self.custom_key_input.update(cx, |input, cx| {
                input.set_value("", window, cx);
                input.set_masked(true, window, cx);
            });
            self.custom_models_input
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
        self.start_custom_exit(target, cx);
        cx.notify();
    }

    /// Toggle manual / curated model id entry. When turning it on after a
    /// successful check, pre-fill the input with the discovered models so the
    /// user can trim a large gateway list down to the models they want.
    fn toggle_custom_manual_models(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        self.custom.manual_models = !self.custom.manual_models;
        self.custom.save_error = None;
        if self.custom.manual_models {
            let current = self.custom_models_input.read(cx).value().trim().to_string();
            let prefill = if current.is_empty()
                && let CustomCheck::Ok { models, .. } = &self.custom.check
            {
                Some(models.join(", "))
            } else {
                None
            };
            self.custom_models_input.update(cx, |input, cx| {
                if let Some(list) = prefill {
                    input.set_value(list, window, cx);
                }
                input.focus(window, cx);
            });
        }
        cx.notify();
    }

    /// Keep the closed form on screen for its FAST exit, then drop it.
    fn start_custom_exit(&mut self, target: CustomFormTarget, cx: &mut Context<Self>) {
        if self.reduced() {
            self.custom.closing = None;
            return;
        }
        let seq = self.custom.seq;
        self.custom.closing = Some((target, seq));
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(crate::motion::FAST).await;
            let _ = this.update(cx, |this, cx| {
                if this.custom.closing.as_ref().is_some_and(|(_, s)| *s == seq) {
                    this.custom.closing = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// A typed URL or key makes the last check stale; the name does not.
    pub(in crate::view) fn custom_inputs_changed(&mut self, cx: &mut Context<Self>) {
        let current = (
            self.custom_url_input.read(cx).value().trim().to_string(),
            self.custom_key_input.read(cx).value().trim().to_string(),
        );
        let custom = &mut self.custom;
        let mut changed = custom.save_error.take().is_some();
        let stale = match &custom.check {
            CustomCheck::Ok { .. } | CustomCheck::Error(_) | CustomCheck::Checking => {
                custom.checked_input.as_ref() != Some(&current)
            }
            CustomCheck::Idle => false,
        };
        if stale {
            custom.check = CustomCheck::Idle;
            custom.checked_input = None;
            changed = true;
        }
        if changed {
            cx.notify();
        }
    }

    /// Picking the other standard makes any finished (or running) check stale.
    fn set_custom_protocol(&mut self, next: CustomProtocolUi, cx: &mut Context<Self>) {
        let custom = &mut self.custom;
        if custom.protocol == next {
            return;
        }
        custom.protocol = next;
        custom.check = CustomCheck::Idle;
        custom.checked_input = None;
        custom.save_error = None;
        cx.notify();
    }

    fn toggle_custom_key_revealed(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        self.custom.revealed = !self.custom.revealed;
        let masked = !self.custom.revealed;
        self.custom_key_input
            .update(cx, |input, cx| input.set_masked(masked, window, cx));
        cx.notify();
    }

    /// Asks the engine for the endpoint's models. Editing a saved endpoint
    /// passes its id, so its saved key is reused on the same host.
    pub(in crate::view) fn check_custom_endpoint(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.custom.form.clone() else {
            return;
        };
        if self.custom.check == CustomCheck::Checking || self.custom.saving {
            return;
        }
        let url = self.custom_url_input.read(cx).value().trim().to_string();
        if !is_http_url(&url) {
            return;
        }
        let key = self.custom_key_input.read(cx).value().trim().to_string();
        let Some(client) = self.client.clone() else {
            return;
        };
        self.custom.check = CustomCheck::Checking;
        self.custom.save_error = None;
        self.custom.checked_input = Some((url.clone(), key.clone()));
        let asked = self.custom.checked_input.clone();
        cx.notify();
        let mut params = serde_json::json!({
            "base_url": url,
            "protocol": self.custom.protocol.as_str(),
        });
        if !key.is_empty() {
            params["api_key"] = serde_json::Value::String(key);
        }
        if let Some(id) = target.id() {
            params["id"] = serde_json::Value::String(id.to_string());
        }
        cx.spawn(async move |this, cx| {
            let res = client.call("probe_custom_models", params).await;
            let _ = this.update(cx, |this, cx| {
                // A newer check, an edit, or another form owns the state now.
                if this.custom.form.as_ref() != Some(&target)
                    || this.custom.checked_input != asked
                    || this.custom.check != CustomCheck::Checking
                {
                    return;
                }
                this.custom.check = match res {
                    Ok(v) => {
                        let models: Vec<String> = v["models"]
                            .as_array()
                            .map(|m| {
                                m.iter()
                                    .filter_map(|id| id.as_str().map(str::to_string))
                                    .collect()
                            })
                            .unwrap_or_default();
                        let base_url = v["base_url"].as_str().unwrap_or_default().to_string();
                        let model_context_windows =
                            parse_context_windows(&v["model_context_windows"]);
                        if models.is_empty() || base_url.is_empty() {
                            CustomCheck::Error("The endpoint listed no models".into())
                        } else {
                            CustomCheck::Ok {
                                base_url,
                                models,
                                model_context_windows,
                            }
                        }
                    }
                    Err(err) => CustomCheck::Error(one_line(&err)),
                };
                this.custom.check_seq += 1;
                cx.notify();
            });
        })
        .detach();
    }

    /// Create or update the form's endpoint with the models its check listed,
    /// or with the manually entered / curated model list.
    fn save_custom_endpoint(&mut self, _window: &mut gpui::Window, cx: &mut Context<Self>) {
        let Some(target) = self.custom.form.clone() else {
            return;
        };
        if self.custom.saving {
            return;
        }
        let (base_url, models, model_context_windows) = if self.custom.manual_models {
            let url = self.custom_url_input.read(cx).value().trim().to_string();
            let manual = parse_manual_models(&self.custom_models_input.read(cx).value());
            if !is_http_url(&url) || manual.is_empty() {
                return;
            }
            let (resolved_base, existing_windows) = match &self.custom.check {
                CustomCheck::Ok {
                    base_url,
                    model_context_windows,
                    ..
                } => (base_url.clone(), model_context_windows.clone()),
                _ => (url, std::collections::BTreeMap::new()),
            };
            let kept_windows: std::collections::BTreeMap<String, u32> = existing_windows
                .into_iter()
                .filter(|(k, _)| manual.contains(k))
                .collect();
            (resolved_base, manual, kept_windows)
        } else {
            let CustomCheck::Ok {
                base_url,
                models,
                model_context_windows,
            } = self.custom.check.clone()
            else {
                return;
            };
            (base_url, models, model_context_windows)
        };
        let name = self.custom_name_input.read(cx).value().trim().to_string();
        if custom_name_issue(&name, &self.custom.saved, target.id()).is_some() {
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        let key = self.custom_key_input.read(cx).value().trim().to_string();
        let mut params = serde_json::json!({
            "name": name,
            "base_url": base_url,
            "models": models,
            "protocol": self.custom.protocol.as_str(),
        });
        if !model_context_windows.is_empty() {
            params["model_context_windows"] = serde_json::json!(model_context_windows);
        }
        if let Some(id) = target.id() {
            params["id"] = serde_json::Value::String(id.to_string());
        }
        if !key.is_empty() {
            params["api_key"] = serde_json::Value::String(key);
        }
        self.custom.saving = true;
        self.custom.save_error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = client.call("set_custom_endpoint", params).await;
            let _ = this.update(cx, |this, cx| {
                if this.custom.form.as_ref() != Some(&target) {
                    return;
                }
                this.custom.saving = false;
                match res {
                    Ok(v) => {
                        if let Some(saved) = SavedEndpoint::parse(&v["endpoint"]) {
                            let id = saved.id.clone();
                            match this.custom.saved.iter_mut().find(|s| s.id == id) {
                                Some(row) => {
                                    *row = SavedEndpoint {
                                        has_key: row.has_key,
                                        ..saved
                                    }
                                }
                                None => this.custom.saved.push(saved),
                            }
                            // A new row rises in; an edited one stays put.
                            if target == CustomFormTarget::New {
                                this.switch_gen += 1;
                                this.custom.landed = Some((id, this.switch_gen));
                            }
                        }
                        this.close_custom_form(None, cx);
                        this.load_custom_endpoints(cx);
                        this.refresh_models(cx);
                    }
                    Err(err) => this.custom.save_error = Some(one_line(&err)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Re-probe a saved custom endpoint's models and context windows in place.
    fn refresh_custom_endpoint(&mut self, id: String, cx: &mut Context<Self>) {
        if self.custom.refreshing.is_some() || self.account_busy.as_deref() == Some(id.as_str()) {
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        if self
            .custom
            .refresh_error
            .as_ref()
            .is_some_and(|(eid, _)| *eid == id)
        {
            self.custom.refresh_error = None;
        }
        self.custom.refreshing = Some(id.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = client
                .call("refresh_custom_endpoint", serde_json::json!({ "id": id }))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.custom.refreshing.as_deref() == Some(id.as_str()) {
                    this.custom.refreshing = None;
                }
                match res {
                    Ok(v) => {
                        if let Some(updated) = SavedEndpoint::parse(&v["endpoint"])
                            && let Some(row) = this.custom.saved.iter_mut().find(|s| s.id == id)
                        {
                            *row = updated;
                        }
                        this.refresh_models(cx);
                    }
                    Err(err) => {
                        this.custom.refresh_error = Some((id, one_line(&err)));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn confirm_custom_remove(&mut self, id: String, cx: &mut Context<Self>) {
        self.account_confirm = None;
        self.bump_account_state(&id);
        let Some(client) = self.client.clone() else {
            return;
        };
        self.account_busy = Some(id.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = client
                .call("remove_custom_endpoint", serde_json::json!({ "id": id }))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.account_busy.as_deref() == Some(id.as_str()) {
                    this.account_busy = None;
                    this.bump_account_state(&id);
                }
                match res {
                    Ok(_) => {
                        this.drop_custom_row(id, cx);
                        this.refresh_models(cx);
                    }
                    Err(err) => this.report("couldn't remove the endpoint", err),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The removed row leaves on FAST (fade, drop 4px); reduced cuts.
    fn drop_custom_row(&mut self, id: String, cx: &mut Context<Self>) {
        if self.custom.landed.as_ref().is_some_and(|(l, _)| *l == id) {
            self.custom.landed = None;
        }
        if self.reduced() {
            self.custom.saved.retain(|s| s.id != id);
            return;
        }
        self.custom.leaving = Some(id.clone());
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(crate::motion::FAST).await;
            let _ = this.update(cx, |this, cx| {
                if this.custom.leaving.as_deref() == Some(id.as_str()) {
                    this.custom.leaving = None;
                    this.custom.saved.retain(|s| s.id != id);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(in crate::view) fn agent_unavailable(&self) -> bool {
        self.harness_status
            .as_ref()
            .and_then(|rows| rows.iter().find(|row| row.id == "keel"))
            .is_some_and(|row| !row.installed)
    }

    pub(super) fn render_accounts_tab(&mut self, t: Tokens, cx: &mut Context<Self>) -> gpui::Div {
        let external_section = self.render_external_agents(t, cx);
        let Some(h) = self
            .harness_status
            .as_ref()
            .and_then(|rows| rows.iter().find(|row| row.id == "keel"))
            .cloned()
        else {
            return div()
                .flex()
                .flex_col()
                .gap(zpx(24.))
                .child(card_group_header("Model providers", Some(PROVIDERS_CAPTION), None, t))
                .children(external_section);
        };

        if !h.installed {
            return div()
                .flex()
                .flex_col()
                .child(card_group_header("Model providers", None, None, t))
                .child(settings_card(
                    vec![
                        div()
                            .py(zpx(12.))
                            .flex()
                            .flex_col()
                            .gap(zpx(4.))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(zpx(8.))
                                    .t_body()
                                    .text_color(c(t.danger))
                                    .child(Icon::Alert.el(zpx(14.)))
                                    .child("Keel harness is unavailable"),
                            )
                            .child(
                                div()
                                    .t_small()
                                    .text_color(c(t.text_muted))
                                    .child("Restart Keel to retry."),
                            ),
                    ],
                    t,
                ))
                .children(external_section);
        }

        let rows: Vec<gpui::Div> = h
            .accounts
            .clone()
            .unwrap_or_default()
            .into_iter()
            .enumerate()
            .map(|(ix, account)| self.render_account_row(ix, account, t, cx))
            .collect();

        div()
            .flex()
            .flex_col()
            .gap(zpx(24.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(card_group_header(
                        "Model providers",
                        Some(PROVIDERS_CAPTION),
                        None,
                        t,
                    ))
                    .child(settings_card(rows, t)),
            )
            .children(external_section)
            .when(h.accounts.is_some(), |d| {
                d.child(self.render_custom_section(t, cx))
            })
    }

    fn agent_tool_settings(&self, id: &str, t: Tokens, cx: &mut Context<Self>) -> gpui::Div {
        use keel_proto::settings::AgentTools;
        let mut prefs = self.state.ui_settings.agent_tools.get(id).copied().unwrap_or_default();
        let mut panel = div().flex().flex_col().mt(zpx(8.));
        let options: [(&str, Option<&str>, fn(&mut AgentTools) -> &mut bool); 8] = [
            ("Keel built-in tools", Some("The agent controls approvals for tools it uses."), |p| &mut p.builtins),
            ("Keel UI", Some("Show interactive cards and previews in chat."), |p| &mut p.ui),
            ("Browser", None, |p| &mut p.browser),
            ("3D Modeling", None, |p| &mut p.modeling),
            ("Design Bank", None, |p| &mut p.design_bank),
            ("Design Frames", None, |p| &mut p.design_frames),
            ("Keel built-in skills", Some("Read Keel’s bundled instructions on demand."), |p| &mut p.skills),
            ("Share installed MCP servers", Some("Allow this agent to use enabled servers with your connected accounts."), |p| &mut p.user_servers),
        ];
        for (index, (label, hint, field)) in options.into_iter().enumerate() {
            let nested = (1..=5).contains(&index);
            if nested && !prefs.builtins { continue; }
            let agent = id.to_owned();
            let control = labeled_toggle(
                format!("agent-tools-{id}-{index}"), label, *field(&mut prefs), t,
                cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let settings = &mut this.state.ui_settings;
                    let value = field(settings.agent_tools.entry(agent.clone()).or_default());
                    *value = !*value;
                    if let Err(err) = settings.write_to(&this.state.data_dir.join("ui-settings.json")) {
                        let value = field(settings.agent_tools.entry(agent.clone()).or_default());
                        *value = !*value;
                        this.report("Couldn’t save agent tools", err.to_string());
                    }
                    cx.notify();
                }),
            );
            panel = panel.child(setting_row_info(t, label, hint, control.into_any_element())
                .when(nested, |row| row.ml(zpx(20.))));
        }
        panel
    }

    fn render_external_agents(&mut self, t: Tokens, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let agents: Vec<_> = self.harness_status.as_ref()?.iter()
            .filter(|row| row.external).cloned().collect();
        let rows: Vec<_> = agents.iter()
            .filter_map(|row| {
                let (name, install_url) = crate::composer::external_agent_setup(&row.id)?;
                let caption = if row.installed {
                    "Detected on this Mac"
                } else {
                    "Not installed"
                };
                let action = if row.installed {
                    let id = row.id.clone();
                    let open = self.expanded_agent_tools.as_ref() == Some(&id);
                    button(format!("agent-tools-{id}"), if open { "Done" } else { "Tools" },
                        ButtonKind::Ghost, true, t)
                        .aria_label(format!("Configure {name} tools"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.expanded_agent_tools = (!open).then(|| id.clone());
                            cx.notify();
                        })).into_any_element()
                } else {
                    button(
                        format!("install-{}", row.id),
                        "Install",
                        ButtonKind::Ghost,
                        true,
                        t,
                    )
                    .aria_label(format!("Install {name}: open setup instructions"))
                    .on_click(move |_, _, cx| cx.open_url(install_url))
                    .into_any_element()
                };
                let limits = if row.installed { self.usage_panel(&row.id, false, t, cx) } else { None };
                Some(div().flex().flex_col().py(zpx(10.)).child(custom_row_header(
                    Icon::harness(&row.id), name.to_owned(), caption.to_owned(), action, t,
                )).children(limits)
                    .when(row.installed && self.expanded_agent_tools.as_ref() == Some(&row.id), |d| {
                        d.child(self.agent_tool_settings(&row.id, t, cx))
                    }))
            }).collect();
        if rows.is_empty() { return None; }
        let enabled = !self.external_agents_refreshing && self.client.is_some();
        let refresh = button(
            "external-agents-refresh",
            if self.external_agents_refreshing { "Checking…" } else { "Refresh" },
            ButtonKind::Ghost,
            enabled,
            t,
        )
        .aria_label("Refresh external agent availability")
        .on_click(cx.listener(|this, _, _, cx| this.refresh_external_agents(cx)))
        .into_any_element();
        Some(div().flex().flex_col()
             .child(card_group_header("External agents", Some(EXTERNAL_CAPTION), Some(refresh), t))
             .child(settings_card(rows, t)))
    }

    /// "Custom endpoints": one compact row per saved endpoint, then the new
    /// endpoint form while adding. Empty, it is just the header, its caption
    /// and the Add button.
    fn render_custom_section(&self, t: Tokens, cx: &mut Context<Self>) -> gpui::Div {
        let custom = &self.custom;
        let adding = custom.form == Some(CustomFormTarget::New);
        let add_closing =
            custom.form.is_none() && matches!(&custom.closing, Some((CustomFormTarget::New, _)));
        let add_btn = (!adding).then(|| {
            button("custom-add", "Add endpoint", ButtonKind::Ghost, true, t)
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.open_custom_form(CustomFormTarget::New, window, cx)
                }))
                .into_any_element()
        });
        let mut rows: Vec<AnyElement> = custom
            .saved
            .iter()
            .map(|endpoint| self.render_custom_row(endpoint, t, cx))
            .collect();
        if adding || add_closing {
            let target = CustomFormTarget::New;
            let (seq, closing) = match &custom.closing {
                Some((CustomFormTarget::New, seq)) if !adding => (*seq, true),
                _ => (custom.seq, false),
            };
            let header = custom_row_header(
                Icon::Network,
                "New endpoint".to_string(),
                "Any OpenAI- or Anthropic-compatible server".to_string(),
                div().into_any_element(),
                t,
            );
            // Saved, the whole block leaves as the new row rises in.
            let block = div()
                .flex()
                .flex_col()
                .py(zpx(10.))
                .pb(zpx(14.))
                .child(header)
                .child(self.render_custom_form(&target, seq, false, t, cx));
            rows.push(if closing && !self.reduced() {
                use gpui::AnimationExt as _;
                block
                    .with_animation(
                        ElementId::Name(format!("custom-new-out-{seq}").into()),
                        gpui::Animation::new(crate::motion::FAST)
                            .with_easing(crate::motion::ease_out),
                        |el, delta| el.opacity(1. - delta).relative().top(zpx(4. * delta)),
                    )
                    .into_any_element()
            } else {
                block.into_any_element()
            });
        }

        div()
            .flex()
            .flex_col()
            .child(card_group_header(
                "Custom endpoints",
                Some(CUSTOM_CAPTION),
                add_btn,
                t,
            ))
            .when(!rows.is_empty(), |d| d.child(settings_card(rows, t)))
    }

    /// A saved endpoint: network tile, name, `host · standard · N models`,
    /// Edit and Remove (two-click danger confirm); Edit opens the form
    /// inline under it. A new row rises in on BASE; a removed one fades out
    /// on FAST; reduced cuts.
    fn render_custom_row(
        &self,
        endpoint: &SavedEndpoint,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use gpui::AnimationExt as _;

        let reduced = self.reduced();
        let custom = &self.custom;
        let id = endpoint.id.clone();
        let target = CustomFormTarget::Edit(id.clone());
        let editing = custom.form.as_ref() == Some(&target);
        let closing_seq = match &custom.closing {
            Some((closing, seq)) if custom.form.is_none() && *closing == target => Some(*seq),
            _ => None,
        };
        let busy = self.account_busy.as_deref() == Some(id.as_str());
        let refreshing = custom.refreshing.as_deref() == Some(id.as_str());
        let refresh_err = custom
            .refresh_error
            .as_ref()
            .filter(|(eid, _)| *eid == id)
            .map(|(_, msg)| msg.clone());
        let confirming = self
            .account_confirm
            .as_ref()
            .is_some_and(|(confirm, _)| *confirm == id);

        let rhs: AnyElement = if editing {
            div().into_any_element()
        } else if busy || refreshing {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(zpx(6.))
                .t_small()
                .text_color(c(t.text_muted))
                .child(crate::motion::spin(
                    Icon::Spinner.el(zpx(12.)).text_color(c(t.text_faint)),
                    ElementId::Name(format!("custom-busy-{id}").into()),
                    reduced,
                ))
                .child(if refreshing {
                    "Refreshing…"
                } else {
                    "Removing…"
                })
                .into_any_element()
        } else if confirming {
            let confirm_id = id.clone();
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(zpx(6.))
                .child(
                    div()
                        .mr(zpx(4.))
                        .t_small()
                        .text_color(c(t.text_muted))
                        .child("Remove endpoint?"),
                )
                .child(
                    button(
                        format!("custom-cancel-rm-{id}"),
                        "Cancel",
                        ButtonKind::Secondary,
                        true,
                        t,
                    )
                    .on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| this.cancel_account_confirm(cx)),
                    ),
                )
                .child(
                    button(
                        format!("custom-confirm-rm-{id}"),
                        "Remove",
                        ButtonKind::Danger,
                        true,
                        t,
                    )
                    .on_click(cx.listener(
                        move |this, _: &ClickEvent, _, cx| {
                            this.confirm_custom_remove(confirm_id.clone(), cx)
                        },
                    )),
                )
                .into_any_element()
        } else {
            let refresh_id = id.clone();
            let edit_id = id.clone();
            let remove_id = id.clone();
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(zpx(6.))
                .child(
                    icon_button(format!("custom-refresh-{id}"), Icon::Reload, t)
                        .size(zpx(26.))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.refresh_custom_endpoint(refresh_id.clone(), cx)
                        })),
                )
                .child(
                    button(
                        format!("custom-edit-{id}"),
                        "Edit",
                        ButtonKind::Secondary,
                        true,
                        t,
                    )
                    .on_click(cx.listener(
                        move |this, _: &ClickEvent, window, cx| {
                            this.open_custom_form(
                                CustomFormTarget::Edit(edit_id.clone()),
                                window,
                                cx,
                            )
                        },
                    )),
                )
                .child(
                    button(
                        format!("custom-remove-{id}"),
                        "Remove",
                        ButtonKind::Ghost,
                        true,
                        t,
                    )
                    .on_click(cx.listener(
                        move |this, _: &ClickEvent, _, cx| {
                            this.arm_account_confirm(remove_id.clone(), cx)
                        },
                    )),
                )
                .into_any_element()
        };

        let open = editing || closing_seq.is_some();
        let row = div()
            .flex()
            .flex_col()
            .py(zpx(10.))
            .pb(zpx(if open { 14. } else { 10. }))
            .child(custom_row_header(
                Icon::Network,
                endpoint.name.clone(),
                endpoint.subline(),
                rhs,
                t,
            ))
            .when_some(refresh_err.filter(|_| !open), |d, err| {
                d.child(
                    div()
                        .pl(zpx(40.))
                        .pt(zpx(6.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(zpx(6.))
                        .t_small()
                        .text_color(c(t.danger))
                        .child(Icon::Alert.el(zpx(12.)))
                        .child(err),
                )
            })
            .when(open, |d| {
                let (seq, closing) = match closing_seq {
                    Some(seq) => (seq, true),
                    None => (custom.seq, false),
                };
                d.child(self.render_custom_form(&target, seq, closing, t, cx))
            });

        if reduced {
            return row.into_any_element();
        }
        if custom.leaving.as_deref() == Some(id.as_str()) {
            return row
                .with_animation(
                    ElementId::Name(format!("custom-row-out-{id}").into()),
                    gpui::Animation::new(crate::motion::FAST).with_easing(crate::motion::ease_out),
                    |el, delta| el.opacity(1. - delta).relative().top(zpx(4. * delta)),
                )
                .into_any_element();
        }
        match &custom.landed {
            Some((landed, n)) if *landed == id => row
                .with_animation(
                    ElementId::Name(format!("custom-row-in-{id}-{n}").into()),
                    gpui::Animation::new(crate::motion::BASE)
                        .with_easing(crate::motion::ease_out_strong),
                    |el, delta| el.opacity(delta).relative().top(zpx(4. * (1. - delta))),
                )
                .into_any_element(),
            _ => row.into_any_element(),
        }
    }

    /// The endpoint form (standard, name, URL, key, Check, models, Save),
    /// indented under its row. In on BASE (rise 4px), out on FAST (drop 4px)
    /// while `closing`; reduced cuts.
    fn render_custom_form(
        &self,
        target: &CustomFormTarget,
        seq: u64,
        closing: bool,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use gpui::AnimationExt as _;

        let reduced = self.reduced();
        let custom = &self.custom;
        let field = |label: &'static str, input: AnyElement| {
            div()
                .flex()
                .flex_col()
                .gap(zpx(4.))
                .child(div().t_caption().text_color(c(t.text_faint)).child(label))
                .child(input)
        };
        let input_box = |focus, error: bool| {
            crate::view::controls::input_shell(t, focus, error)
                .w_full()
                .pr(zpx(4.))
                .gap(zpx(4.))
        };
        let name_text = self.custom_name_input.read(cx).value().trim().to_string();
        let name_issue = custom_name_issue(&name_text, &custom.saved, target.id());
        let url_text = self.custom_url_input.read(cx).value().trim().to_string();
        let url_ok = is_http_url(&url_text);
        let url_error =
            matches!(custom.check, CustomCheck::Error(_)) || (!url_text.is_empty() && !url_ok);
        let checking = custom.check == CustomCheck::Checking;
        let checked = matches!(custom.check, CustomCheck::Ok { .. });
        let manual_list = parse_manual_models(&self.custom_models_input.read(cx).value());
        let manual_ready = custom.manual_models && url_ok && !manual_list.is_empty();

        let standard = div().flex().flex_row().child(self.render_segmented_control(
            "custom-standard",
            &[
                (CustomProtocolUi::OpenAi.label(), CustomProtocolUi::OpenAi),
                (
                    CustomProtocolUi::Anthropic.label(),
                    CustomProtocolUi::Anthropic,
                ),
            ],
            custom.protocol,
            84.,
            t,
            cx,
            |this, next, cx| this.set_custom_protocol(next, cx),
        ));
        let name_box = input_box(gpui::Focusable::focus_handle(self.custom_name_input.read(cx), cx), name_issue.is_some_and(|why| !why.is_empty())).child(
            div()
                .flex_1()
                .min_w_0()
                .t_small()
                .child(self.custom_name_input.clone()),
        );
        let url_box = input_box(gpui::Focusable::focus_handle(self.custom_url_input.read(cx), cx), url_error).child(
            div()
                .flex_1()
                .min_w_0()
                .font_family(MONO)
                .t_small()
                .child(self.custom_url_input.clone()),
        );
        let eye = icon_button(
            "custom-key-eye",
            if custom.revealed {
                Icon::EyeOff
            } else {
                Icon::Eye
            },
            t,
        )
        .size(zpx(22.))
        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
            this.toggle_custom_key_revealed(window, cx)
        }));
        let key_box = input_box(gpui::Focusable::focus_handle(self.custom_key_input.read(cx), cx), false)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .font_family(MONO)
                    .t_small()
                    .child(self.custom_key_input.clone()),
            )
            .child(eye);

        let models_box = input_box(gpui::Focusable::focus_handle(self.custom_models_input.read(cx), cx), false).child(
            div()
                .flex_1()
                .min_w_0()
                .font_family(MONO)
                .t_small()
                .child(self.custom_models_input.clone()),
        );
        let manual_toggle_label = if custom.manual_models {
            "Use discovered models"
        } else if checked {
            "Filter models"
        } else {
            "Enter models manually"
        };
        let manual_btn = button(
            "custom-manual-models",
            manual_toggle_label,
            ButtonKind::Ghost,
            !custom.saving,
            t,
        )
        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
            this.toggle_custom_manual_models(window, cx)
        }));

        let can_check = url_ok && !checking && !custom.saving;
        let check_btn = button(
            "custom-check",
            if checking { "Checking…" } else { "Check" },
            if checked || manual_ready {
                ButtonKind::Secondary
            } else {
                ButtonKind::Primary
            },
            can_check,
            t,
        )
        .when(can_check, |b| {
            b.on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.check_custom_endpoint(cx)))
        });
        let cancel_btn = button("custom-cancel", "Cancel", ButtonKind::Secondary, true, t)
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.close_custom_form(Some(window), cx)
            }));
        let can_save = (checked || manual_ready) && !custom.saving && name_issue.is_none();
        let save_btn =
            button(
                "custom-save",
                if custom.saving { "Saving…" } else { "Save" },
                if checked || manual_ready {
                    ButtonKind::Primary
                } else {
                    ButtonKind::Secondary
                },
                can_save,
                t,
            )
            .when(can_save, |b| {
                b.on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.save_custom_endpoint(window, cx)
                }))
            });

        let result: Option<AnyElement> = match &custom.check {
            CustomCheck::Idle => None,
            CustomCheck::Checking => Some(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(6.))
                    .t_small()
                    .text_color(c(t.text_muted))
                    .child(crate::motion::spin(
                        Icon::Spinner.el(zpx(12.)).text_color(c(t.text_faint)),
                        ElementId::Name("custom-check-spin".into()),
                        reduced,
                    ))
                    .child("Asking the endpoint for its models")
                    .into_any_element(),
            ),
            CustomCheck::Ok {
                base_url, models, ..
            } => {
                let (shown, more) = chip_split(models, CUSTOM_CHIPS);
                let chip = |text: String| {
                    div()
                        .px(zpx(6.))
                        .py(zpx(2.))
                        .rounded(r_md())
                        .bg(c(t.hover))
                        .t_caption()
                        .text_color(c(t.text_muted))
                        .child(text)
                };
                let list = div()
                    .flex()
                    .flex_col()
                    .gap(zpx(6.))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(zpx(6.))
                            .t_small()
                            .text_color(c(t.text_muted))
                            .child(Icon::Check.el(zpx(12.)).text_color(c(t.success)))
                            .child(format!(
                                "{} {} at {base_url}",
                                models.len(),
                                if models.len() == 1 { "model" } else { "models" }
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .gap(zpx(4.))
                            .children(shown.iter().cloned().map(chip))
                            .when(more > 0, |d| d.child(chip(format!("+{more} more")))),
                    );
                Some(
                    crate::motion::appear(
                        list,
                        ElementId::Name(format!("custom-models-{}", custom.check_seq).into()),
                        crate::motion::SLOW,
                        4.,
                        reduced,
                    )
                    .into_any_element(),
                )
            }
            CustomCheck::Error(why) => Some(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(6.))
                    .t_small()
                    .text_color(c(t.danger))
                    .child(Icon::Alert.el(zpx(12.)))
                    .child(why.clone())
                    .into_any_element(),
            ),
        };

        let panel = div()
            .pl(zpx(40.))
            .pt(zpx(10.))
            .flex()
            .flex_col()
            .gap(zpx(10.))
            .child(field("Name", name_box.into_any_element()))
            .when_some(name_issue.filter(|why| !why.is_empty()), |d, why| {
                d.child(div().t_small().text_color(c(t.danger)).child(why))
            })
            .child(field("Standard", standard.into_any_element()))
            .child(field("Base URL", url_box.into_any_element()))
            .child(field("API key", key_box.into_any_element()))
            .when(custom.manual_models, |d| {
                d.child(field(
                    "Models (comma-separated)",
                    models_box.into_any_element(),
                ))
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(8.))
                    .child(check_btn)
                    .child(manual_btn)
                    .child(div().flex_1())
                    .child(cancel_btn)
                    .child(save_btn),
            )
            .children(result)
            .when_some(custom.save_error.clone(), |d, err| {
                d.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(zpx(6.))
                        .t_small()
                        .text_color(c(t.danger))
                        .child(Icon::Alert.el(zpx(12.)))
                        .child(err),
                )
            });
        // In on BASE (rise 4px), out on FAST (drop 4px); reduced cuts.
        if reduced {
            panel.into_any_element()
        } else if closing {
            panel
                .with_animation(
                    ElementId::Name(format!("custom-form-out-{seq}").into()),
                    gpui::Animation::new(crate::motion::FAST).with_easing(crate::motion::ease_out),
                    |el, delta| el.opacity(1. - delta).relative().top(zpx(4. * delta)),
                )
                .into_any_element()
        } else {
            panel
                .with_animation(
                    ElementId::Name(format!("custom-form-in-{seq}").into()),
                    gpui::Animation::new(crate::motion::BASE)
                        .with_easing(crate::motion::ease_out_strong),
                    |el, delta| el.opacity(delta).relative().top(zpx(4. * (1. - delta))),
                )
                .into_any_element()
        }
    }

    fn render_account_row(
        &mut self,
        _ix: usize,
        account: Account,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        use gpui::AnimationExt as _;

        let reduced = self.reduced();
        let active = self
            .sign_in
            .as_ref()
            .filter(|(id, _)| *id == account.id)
            .map(|(_, s)| s.clone());
        let editing = self
            .api_key_edit
            .as_ref()
            .filter(|e| e.provider == account.id)
            .cloned();
        let closing_seq = self
            .api_key_closing
            .as_ref()
            .filter(|(id, _)| *id == account.id && editing.is_none())
            .map(|(_, seq)| *seq);
        let confirming = self
            .account_confirm
            .as_ref()
            .is_some_and(|(id, _)| *id == account.id);
        let state_seq = self
            .account_state_seq
            .get(&account.id)
            .copied()
            .unwrap_or(0);
        let busy = self.account_busy.as_deref() == Some(account.id.as_str());

        // Quiet actions are ghost, the outlined sign-in is secondary, and the
        // second click that actually disconnects is the danger confirm.
        let small_button = |id: String, label: &'static str, primary: bool| {
            button(
                id,
                label,
                if primary {
                    ButtonKind::Secondary
                } else {
                    ButtonKind::Ghost
                },
                true,
                t,
            )
        };
        let outline_button = |id: String, label: &'static str, _emphasis: bool| {
            button(id, label, ButtonKind::Secondary, true, t)
        };
        let danger_outline_button =
            |id: String, label: &'static str| button(id, label, ButtonKind::Ghost, true, t);
        let confirm_pill =
            |id: String, label: &'static str| button(id, label, ButtonKind::Danger, true, t);

        // Keep subline only for active sign-in / error states or concise hint
        let mut subline: Option<(String, u32)> = None;

        let state: AnyElement = if editing.is_some() {
            if account.signed_in {
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(6.))
                    .t_small()
                    .text_color(c(t.text_muted))
                    .child(Icon::Check.el(zpx(13.)).text_color(c(t.success)))
                    .child(account.credential())
                    .into_any_element()
            } else {
                div().into_any_element()
            }
        } else if account.signed_in && active.is_none() {
            let rhs = if busy {
                let spinner = crate::motion::spin(
                    Icon::Spinner.el(zpx(12.)).text_color(c(t.text_faint)),
                    ElementId::Name(format!("acct-busy-{}", account.id).into()),
                    reduced,
                );
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(6.))
                    .px(zpx(8.))
                    .py(zpx(4.))
                    .t_small()
                    .text_color(c(t.text_muted))
                    .child(spinner)
                    .child(if account.detail == "oauth" {
                        "Disconnecting…"
                    } else {
                        "Removing…"
                    })
            } else if confirming {
                let id_confirm = account.id.clone();
                let is_oauth = account.detail == "oauth";
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(6.))
                    .child(
                        div()
                            .mr(zpx(4.))
                            .t_small()
                            .text_color(c(t.text_muted))
                            .child(if is_oauth {
                                "Disconnect?"
                            } else {
                                "Remove key?"
                            }),
                    )
                    .child(
                        outline_button(format!("acct-cancel-{}", account.id), "Cancel", false)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.cancel_account_confirm(cx)
                            })),
                    )
                    .child(
                        confirm_pill(
                            format!("acct-confirm-{}", account.id),
                            if is_oauth { "Disconnect" } else { "Remove" },
                        )
                        .on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| {
                                this.confirm_account_disconnect(id_confirm.clone(), cx)
                            },
                        )),
                    )
            } else {
                let status = div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(6.))
                    .t_small()
                    .text_color(c(t.text_muted))
                    .child(Icon::Check.el(zpx(13.)).text_color(c(t.success)))
                    .child(account.credential());
                let status_el = match &self.auth_landed {
                    Some((id, n)) if *id == account.id => crate::motion::appear(
                        status,
                        ElementId::Name(format!("auth-landed-{id}-{n}").into()),
                        crate::motion::SLOW,
                        4.,
                        reduced,
                    )
                    .into_any_element(),
                    _ => status.into_any_element(),
                };
                let separator = || div().w(gpui::px(1.)).h(zpx(12.)).bg(c(t.border));
                if account.detail == "oauth" {
                    let id = account.id.clone();
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(zpx(8.))
                        .child(status_el)
                        .child(separator())
                        .child(
                            danger_outline_button(
                                format!("acct-disconnect-{}", account.id),
                                "Disconnect",
                            )
                            .on_click(cx.listener(
                                move |this, _: &ClickEvent, _, cx| {
                                    this.arm_account_confirm(id.clone(), cx)
                                },
                            )),
                        )
                } else if account.detail == "api_key" {
                    let id_edit = account.id.clone();
                    let id_rm = account.id.clone();
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(zpx(8.))
                        .child(status_el)
                        .child(separator())
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(zpx(6.))
                                .child(
                                    outline_button(
                                        format!("apikey-edit-{}", account.id),
                                        "Edit",
                                        false,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _: &ClickEvent, window, cx| {
                                            this.open_api_key_edit(
                                                id_edit.clone(),
                                                true,
                                                window,
                                                cx,
                                            )
                                        },
                                    )),
                                )
                                .child(
                                    danger_outline_button(
                                        format!("apikey-remove-{}", account.id),
                                        "Remove",
                                    )
                                    .on_click(cx.listener(
                                        move |this, _: &ClickEvent, _, cx| {
                                            this.arm_account_confirm(id_rm.clone(), cx)
                                        },
                                    )),
                                ),
                        )
                } else {
                    div().flex().flex_row().items_center().child(status_el)
                }
            };

            if state_seq > 0 {
                let dur = if reduced {
                    std::time::Duration::from_millis(90)
                } else if confirming {
                    crate::motion::BASE
                } else {
                    crate::motion::FAST
                };
                let ease = if confirming {
                    crate::motion::ease_out_strong
                } else {
                    crate::motion::ease_out
                };
                let shift = if reduced {
                    0.
                } else if confirming {
                    4.
                } else {
                    -3.
                };
                rhs.with_animation(
                    ElementId::Name(format!("acct-rhs-{}-{state_seq}", account.id).into()),
                    gpui::Animation::new(dur).with_easing(ease),
                    move |el, delta| el.opacity(delta).relative().left(zpx(shift * (1. - delta))),
                )
                .into_any_element()
            } else {
                rhs.into_any_element()
            }
        } else if let Some(sign_in) = active.filter(|s| s.state != "failed") {
            let spinner = crate::motion::spin(
                Icon::Spinner.el(zpx(12.)).text_color(c(t.text_faint)),
                ElementId::Name(format!("signin-spin-{}", account.id).into()),
                reduced,
            );
            subline = Some((
                match sign_in.state.as_str() {
                    "browser" => "Finish signing in in your browser".to_string(),
                    "device" => "Code copied — confirm on the page that opened".to_string(),
                    "working" if !sign_in.message.is_empty() => {
                        sign_in.message.trim_end_matches('.').to_string()
                    }
                    _ => "Starting sign-in".to_string(),
                },
                t.text_muted,
            ));
            let reopen = (!sign_in.url.is_empty()).then(|| {
                let url = sign_in.url.clone();
                small_button(format!("signin-open-{}", account.id), "Open again", false)
                    .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| cx.open_url(&url)))
            });
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(zpx(4.))
                .when(sign_in.state == "device", |d| {
                    d.child(
                        div()
                            .mr(zpx(4.))
                            .px(zpx(8.))
                            .py(zpx(2.))
                            .rounded(r_md())
                            .bg(c(t.hover))
                            .font_family(MONO)
                            .t_small()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(c(t.text))
                            .child(sign_in.code.clone()),
                    )
                })
                .when(sign_in.state != "device", |d| {
                    d.child(div().mr(zpx(4.)).child(spinner))
                })
                .children(reopen)
                .child(
                    small_button(format!("signin-cancel-{}", account.id), "Cancel", false)
                        .on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| this.cancel_sign_in(cx)),
                        ),
                )
                .into_any_element()
        } else {
            if let Some((_, failed)) = self
                .sign_in
                .as_ref()
                .filter(|(id, s)| *id == account.id && s.state == "failed")
            {
                let why = failed.message.trim().trim_end_matches('.');
                subline = Some((
                    if why.is_empty() {
                        "Sign-in failed".to_string()
                    } else {
                        format!("Sign-in failed: {why}")
                    },
                    t.danger,
                ));
            }
            let id = account.id.clone();
            if account.supports_oauth {
                let id_key = account.id.clone();
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(4.))
                    .child(
                        small_button(format!("apikey-add-{}", account.id), "API key", false)
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.open_api_key_edit(id_key.clone(), false, window, cx)
                            })),
                    )
                    .child(
                        small_button(format!("signin-{}", account.id), "Sign in", true).on_click(
                            cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.start_sign_in(id.clone(), cx)
                            }),
                        ),
                    )
                    .into_any_element()
            } else {
                small_button(format!("apikey-add-{}", account.id), "Add API key", false)
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.open_api_key_edit(id.clone(), false, window, cx)
                    }))
                    .into_any_element()
            }
        };

        // The provider's own hint fills the second line when nothing more
        // urgent (sign-in progress, an error) needs it.
        if subline.is_none() && !account.signed_in && !account.hint.is_empty() {
            subline = Some((account.hint.clone(), t.text_muted));
        }
        let logo = Icon::provider(&account.id);
        let mark: AnyElement = if matches!(logo, Icon::Agent) {
            // No logo for this provider: its initial, not a generic robot.
            div()
                .t_small()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(
                    account
                        .name
                        .chars()
                        .next()
                        .map(|ch| ch.to_uppercase().to_string())
                        .unwrap_or_default(),
                )
                .into_any_element()
        } else {
            logo.el(zpx(15.)).into_any_element()
        };

        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(zpx(12.))
            .child(
                div()
                    .size(zpx(28.))
                    .flex_none()
                    .rounded(r_md())
                    .bg(c(t.input))
                    .border_1()
                    .border_color(c(t.border))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(c(if account.signed_in {
                        t.text
                    } else {
                        t.text_muted
                    }))
                    .child(mark),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .t_body()
                            .text_color(c(t.text))
                            .child(account.name.clone()),
                    )
                    .when_some(subline, |d, (text, color)| {
                        d.child(
                            div()
                                .t_small()
                                .text_color(c(color))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .child(text),
                        )
                    }),
            )
            .child(state);

        let editor = editing.map(|edit| {
            let has_text = !self.api_key_input.read(cx).value().trim().is_empty();
            let has_error = edit.error.is_some();
            let eye = icon_button(
                format!("apikey-eye-{}", account.id),
                if edit.revealed {
                    Icon::EyeOff
                } else {
                    Icon::Eye
                },
                t,
            )
            .size(zpx(22.))
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.toggle_api_key_revealed(window, cx)
            }));
            let input_box = crate::view::controls::input_shell(t, gpui::Focusable::focus_handle(self.api_key_input.read(cx), cx), has_error)
                .pr(zpx(4.))
                .gap(zpx(4.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .font_family(MONO)
                        .t_small()
                        .child(self.api_key_input.clone()),
                )
                .child(eye);
            let can_save = !edit.saving && has_text;
            let save_btn = button(
                format!("apikey-save-{}", account.id),
                if edit.saving { "Saving…" } else { "Save" },
                ButtonKind::Primary,
                can_save,
                t,
            )
            .when(can_save, |b| {
                b.on_click(
                    cx.listener(|this, _: &ClickEvent, window, cx| this.save_api_key(window, cx)),
                )
            });
            let cancel_btn =
                outline_button(format!("apikey-cancel-{}", account.id), "Cancel", false).on_click(
                    cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.cancel_api_key_edit(Some(window), cx)
                    }),
                );
            let panel = div()
                .pl(zpx(40.))
                .pt(zpx(10.))
                .flex()
                .flex_col()
                .gap(zpx(6.))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(zpx(8.))
                        .child(input_box)
                        .child(cancel_btn)
                        .child(save_btn),
                )
                .when_some(edit.error, |d, err| {
                    d.child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(zpx(6.))
                            .t_small()
                            .text_color(c(t.danger))
                            .child(Icon::Alert.el(zpx(12.)))
                            .child(err),
                    )
                });
            if reduced {
                return panel.into_any_element();
            }
            let open_dur = std::time::Duration::from_millis(200);
            let animated_panel = panel.with_animation(
                ElementId::Name(format!("apikey-panel-in-{}-{}", account.id, edit.seq).into()),
                gpui::Animation::new(open_dur).with_easing(crate::motion::ease_out_strong),
                move |el, delta| {
                    let vis = crate::motion::ease_out((delta / 0.7).min(1.));
                    el.opacity(vis).relative().top(zpx(4. * (1. - delta)))
                },
            );
            div()
                .child(animated_panel)
                .with_animation(
                    ElementId::Name(format!("apikey-panel-{}-{}", account.id, edit.seq).into()),
                    gpui::Animation::new(open_dur).with_easing(crate::motion::ease_out_strong),
                    move |el, delta| {
                        el.when(delta < 1.0, |d| d.h(zpx(42. * delta)).overflow_hidden())
                    },
                )
                .into_any_element()
        });

        let closing_editor = closing_seq.filter(|_| !reduced).map(|seq| {
            div()
                .with_animation(
                    ElementId::Name(format!("apikey-close-{}-{seq}", account.id).into()),
                    gpui::Animation::new(std::time::Duration::from_millis(150))
                        .with_easing(crate::motion::ease_out),
                    move |el, delta| {
                        let inv = 1. - delta;
                        let vis = crate::motion::ease_out((inv / 0.75).min(1.));
                        el.h(zpx(44. * inv)).overflow_hidden().opacity(vis)
                    },
                )
                .into_any_element()
        });

        let limits = if account.signed_in && account.detail == "oauth" {
            self.usage_panel(&account.id, false, t, cx)
        } else {
            None
        };
        div()
            .flex()
            .flex_col()
            .py(zpx(10.))
            .child(header)
            .children(limits)
            .children(editor)
            .children(closing_editor)
    }
}

/// The first line of an engine error, without a trailing period.
pub(in crate::view) fn one_line(err: &str) -> String {
    err.lines()
        .next()
        .unwrap_or_default()
        .trim()
        .trim_end_matches('.')
        .to_string()
}

#[cfg(test)]
mod custom_endpoint_tests {
    use super::super::{CustomFormTarget, CustomProtocolUi, SavedEndpoint};
    use super::{chip_split, custom_name_issue, is_http_url, one_line};

    fn listed() -> Vec<SavedEndpoint> {
        SavedEndpoint::parse_list(&serde_json::json!({ "endpoints": [
            { "id": "custom-lm-studio", "name": "LM Studio", "protocol": "openai",
              "base_url": "http://localhost:1234/v1", "models": ["qwen", "llama"],
              "has_key": false },
            { "id": "custom-team", "name": "Team", "protocol": "anthropic",
              "base_url": "https://gw.example.com:8443/v1", "models": ["claude-sonnet-4-5"],
              "has_key": true },
            { "id": "custom-broken", "name": "No URL" },
            { "base_url": "http://no-id" },
            { "id": "custom-unnamed", "base_url": "http://box.local:11434/v1", "models": [] }
        ]}))
    }

    #[test]
    fn saved_endpoints_list_by_id_with_a_host_standard_and_count_subline() {
        let saved = listed();
        let ids: Vec<&str> = saved.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["custom-lm-studio", "custom-team", "custom-unnamed"]
        );
        assert_eq!(saved[0].subline(), "localhost:1234 · OpenAI · 2 models");
        assert_eq!(
            saved[1].subline(),
            "gw.example.com:8443 · Anthropic · 1 model"
        );
        assert_eq!(saved[1].protocol, CustomProtocolUi::Anthropic);
        assert!(saved[1].has_key && !saved[0].has_key);
        // No name: the host stands in; no models: no count.
        assert_eq!(saved[2].name, "box.local:11434");
        assert_eq!(saved[2].subline(), "box.local:11434 · OpenAI");
        assert!(SavedEndpoint::parse_list(&serde_json::json!({})).is_empty());
    }

    #[test]
    fn names_must_be_filled_in_and_unique_among_saved_endpoints() {
        let saved = listed();
        assert_eq!(custom_name_issue("  ", &saved, None), Some(""));
        assert!(custom_name_issue("lm studio", &saved, None).is_some_and(|why| !why.is_empty()));
        assert_eq!(custom_name_issue("Ollama", &saved, None), None);
        // Editing an endpoint, its own name is not a clash; another's is.
        let editing = CustomFormTarget::Edit("custom-lm-studio".into());
        assert_eq!(custom_name_issue("LM Studio", &saved, editing.id()), None);
        assert!(custom_name_issue("team", &saved, editing.id()).is_some());
        assert_eq!(CustomFormTarget::New.id(), None);
    }

    #[test]
    fn check_needs_an_http_url_with_a_host() {
        for ok in [
            "http://localhost:11434/v1",
            "https://api.example.com",
            "  HTTPS://openrouter.ai/api/v1 ",
        ] {
            assert!(is_http_url(ok), "{ok:?}");
        }
        for bad in [
            "",
            "localhost:11434",
            "ftp://host",
            "https://",
            "https://:8080",
            "https://u:p@host",
            "https://host/a b",
        ] {
            assert!(!is_http_url(bad), "{bad:?}");
        }
    }

    #[test]
    fn chips_cap_at_six_then_count_the_rest() {
        let models: Vec<String> = (0..9).map(|i| format!("m{i}")).collect();
        let (shown, more) = chip_split(&models, 6);
        assert_eq!(shown.len(), 6);
        assert_eq!(more, 3);
        let few: Vec<String> = vec!["a".into(), "b".into()];
        let (shown, more) = chip_split(&few, 6);
        assert_eq!(shown.len(), 2);
        assert_eq!(more, 0);
    }

    #[test]
    fn errors_show_as_one_line() {
        assert_eq!(
            one_line("The endpoint rejected the key (401).\ndetails"),
            "The endpoint rejected the key (401)"
        );
    }

    #[test]
    fn manual_models_split_trim_and_deduplicate_in_order() {
        assert_eq!(
            super::parse_manual_models(
                " qwen3-coder, llama-3.3-70b ; qwen3-coder\n deepseek-r1 , "
            ),
            vec!["qwen3-coder", "llama-3.3-70b", "deepseek-r1"]
        );
        assert!(super::parse_manual_models(" , ; \n ").is_empty());
    }

    #[test]
    fn saved_endpoint_preserves_probed_context_windows() {
        let ep = SavedEndpoint::parse(&serde_json::json!({
            "id": "custom-local",
            "name": "Local",
            "protocol": "openai",
            "base_url": "http://localhost:1234/v1",
            "models": ["qwen", "llama"],
            "model_context_windows": { "qwen": 32768, "zero": 0 },
            "has_key": false
        }))
        .expect("parses");
        assert_eq!(ep.model_context_windows.get("qwen"), Some(&32768));
        assert!(!ep.model_context_windows.contains_key("zero"));
    }
}
