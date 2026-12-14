//! MCP page → Installed: Keel’s built-in tools and the user's own MCP servers (a command Keel runs,
//! or a URL), each with an on/off toggle, an inline edit form with a Test
//! that lists the server's tools, and a two-click remove. Env and header
//! values never come back from the engine: a saved one shows as an empty
//! `NAME=` line and stays as it was unless retyped. Discover and the
//! catalog detail live in `mcp_discover.rs`.

use gpui::{AnyElement, ClickEvent, Context, ElementId, IntoElement, div, prelude::*};
use keel_theme::Tokens;

use super::super::KeelWindow;
use super::CustomFormTarget;
use super::accounts::{chip_split, one_line};
use super::controls::{ButtonKind, button, toggle};
use super::mcp_discover::{CatalogMcp, McpAdd};
use super::skills::{cmd_badge, icon_tile, section_label, skill_list_card, status_dot};
use crate::icons::Icon;
use crate::style::{INPUT_H, KeelStyled, MONO, c, r_md, zpx};

const MCP_FOOTNOTE: &str = "Tools load in new chats. Env and header values stay on this Mac.";
const TOOL_CHIPS: usize = 8;
struct BuiltinMcp {
    id: &'static str,
    icon: Icon,
    title: &'static str,
    summary: &'static str,
    tools: &'static [&'static str],
    availability: Option<&'static str>,
}

const BUILTIN_MCPS: &[BuiltinMcp] = &[
    BuiltinMcp {
        id: keel_proto::BROWSER_MCP_NAME,
        icon: Icon::Globe,
        title: "Keel Browser",
        summary: "Navigate, inspect, and interact with live pages.",
        tools: &[],
        availability: None,
    },
    BuiltinMcp {
        id: keel_proto::DESIGN_BANK_MCP_NAME,
        icon: Icon::LayoutTemplate,
        title: "Design Bank",
        summary: "Search and reuse design references.",
        tools: &keel_proto::DESIGN_BANK_TOOLS,
        availability: None,
    },
    BuiltinMcp {
        id: keel_proto::design_frames::MCP_NAME,
        icon: Icon::PanelTopPen,
        title: "Design Frames",
        summary: "Create, edit, and preview native frames.",
        tools: &keel_proto::design_frames::TOOLS,
        availability: Some("For the active desktop chat. Plan mode is read-only."),
    },
];

pub(super) const BUILTIN_MCP_COUNT: usize = BUILTIN_MCPS.len();

/// How Keel reaches a server, as the engine names it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::view) enum McpTransportUi {
    #[default]
    Command,
    Url,
}

impl McpTransportUi {
    fn wire(self) -> &'static str {
        match self {
            Self::Command => "stdio",
            Self::Url => "http",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(in crate::view) enum McpTest {
    #[default]
    Idle,
    Testing,
    Ok(Vec<String>),
    Error(String),
}

/// One saved server as `mcp_servers` lists it. Only the names of its env
/// variables and headers; their values stay in the engine.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::view) struct SavedMcp {
    pub id: String,
    pub name: String,
    pub transport: McpTransportUi,
    pub command: String,
    pub args: Vec<String>,
    pub env: Vec<String>,
    pub url: String,
    pub headers: Vec<String>,
    pub enabled: bool,
    pub tools: Option<Vec<String>>,
}

fn strings(v: &serde_json::Value) -> Vec<String> {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|s| s.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn keys(v: &serde_json::Value) -> Vec<String> {
    v.as_object()
        .map(|o| o.keys().cloned().collect())
        .unwrap_or_default()
}

impl SavedMcp {
    pub(crate) fn parse(v: &serde_json::Value) -> Option<Self> {
        let id = v["id"].as_str()?.trim().to_string();
        let name = v["name"].as_str()?.trim().to_string();
        if id.is_empty() || name.is_empty() {
            return None;
        }
        let tr = &v["transport"];
        let transport = match tr["type"].as_str()? {
            "stdio" => McpTransportUi::Command,
            "http" => McpTransportUi::Url,
            _ => return None,
        };
        Some(Self {
            id,
            name,
            transport,
            command: tr["command"].as_str().unwrap_or_default().to_string(),
            args: strings(&tr["args"]),
            env: keys(&tr["env"]),
            url: tr["url"].as_str().unwrap_or_default().to_string(),
            headers: keys(&tr["headers"]),
            enabled: v["enabled"].as_bool().unwrap_or(true),
            tools: v["tools"].as_array().map(|_| strings(&v["tools"])),
        })
    }

    /// `{ "servers": [...] }`, skipping entries that don't parse.
    pub(crate) fn parse_list(v: &serde_json::Value) -> Vec<Self> {
        v["servers"]
            .as_array()
            .map(|items| items.iter().filter_map(Self::parse).collect())
            .unwrap_or_default()
    }

    /// `npx -y server · 12 tools`, `https://host/mcp · Not tested`, or `… · Off`.
    pub(crate) fn subline(&self, failed: bool) -> String {
        let target = match self.transport {
            McpTransportUi::Command => {
                let mut line = self.command.clone();
                if !self.args.is_empty() {
                    line.push(' ');
                    line.push_str(&join_args(&self.args));
                }
                line
            }
            McpTransportUi::Url => self.url.clone(),
        };
        let status = if !self.enabled {
            "Off".to_string()
        } else if failed {
            "Last test failed".to_string()
        } else {
            match &self.tools {
                Some(tools) if tools.len() == 1 => "1 tool".to_string(),
                Some(tools) => format!("{} tools", tools.len()),
                None => "Not tested".to_string(),
            }
        };
        format!("{target} · {status}")
    }
}

/// The MCP page's two views.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::view) enum McpMode {
    Installed,
    #[default]
    Discover,
}

/// The MCP page: Discover's catalog and detail, and Installed's servers.
#[derive(Clone, Debug, Default)]
pub(in crate::view) struct McpUi {
    pub open: bool,
    pub mode: McpMode,
    /// Installed ↔ Discover crossfade: generation, direction, start.
    pub tab_nav_gen: u64,
    pub tab_nav_forward: bool,
    pub tab_nav_at: Option<std::time::Instant>,
    /// The curated catalog (`browse_mcp`); `None` until the first answer.
    pub catalog: Option<Result<Vec<CatalogMcp>, String>>,
    pub catalog_gen: u64,
    pub catalog_refreshing: bool,
    pub catalog_warning: Option<String>,
    /// GitHub owner (lowercase) → cached avatar file.
    pub avatars: std::collections::HashMap<String, std::path::PathBuf>,
    pub avatars_fetching: bool,
    /// The catalog server whose detail is open, and its slide.
    pub detail: Option<CatalogMcp>,
    pub detail_nav_gen: u64,
    pub detail_nav_forward: bool,
    pub detail_nav_at: Option<std::time::Instant>,
    /// A catalog add in flight, and the last one that failed.
    pub adding: Option<McpAdd>,
    pub add_error: Option<(String, String)>,
    /// Search settle: generation and start.
    pub filter_epoch: u64,
    pub filter_at: Option<std::time::Instant>,
    pub catalog_scroll: gpui::ScrollHandle,
    pub installed_scroll: gpui::ScrollHandle,
    pub detail_scroll: gpui::ScrollHandle,
    pub saved: Vec<SavedMcp>,
    /// The one open form; `seq` names its entrance, `closing` its exit.
    pub form: Option<CustomFormTarget>,
    pub seq: u64,
    pub closing: Option<(CustomFormTarget, u64)>,
    /// A removed server's row, kept for its FAST exit.
    pub leaving: Option<String>,
    /// The server that just saved and the generation of its entrance.
    pub landed: Option<(String, u64)>,
    pub transport: McpTransportUi,
    pub test: McpTest,
    pub test_seq: u64,
    /// The form input the current `test` answered for.
    pub tested_input: Option<String>,
    pub saving: bool,
    pub save_error: Option<String>,
    /// Saved after a failing test this session.
    pub failed: Vec<String>,
}

/// Shell-style words: spaces split, quotes group, `\` escapes.
pub(super) fn split_args(text: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut quote: Option<char> = None;
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        match (quote, ch) {
            (Some(q), ch) if ch == q => quote = None,
            (Some('"'), '\\') | (None, '\\') => match chars.next() {
                Some(next) => {
                    word.push(next);
                    in_word = true;
                }
                None => return Err("Arguments end with a lone \\".to_string()),
            },
            (Some(_), ch) => word.push(ch),
            (None, '"' | '\'') => {
                quote = Some(ch);
                in_word = true;
            }
            (None, ch) if ch.is_whitespace() => {
                if in_word {
                    out.push(std::mem::take(&mut word));
                    in_word = false;
                }
            }
            (None, ch) => {
                word.push(ch);
                in_word = true;
            }
        }
    }
    if quote.is_some() {
        return Err("Arguments have an unclosed quote".to_string());
    }
    if in_word {
        out.push(word);
    }
    Ok(out)
}

/// The inverse of [`split_args`]: words with spaces or quotes are quoted.
pub(super) fn join_args(args: &[String]) -> String {
    args.iter()
        .map(|a| {
            if !a.is_empty() && !a.contains(|c: char| c.is_whitespace() || "'\"\\".contains(c)) {
                a.clone()
            } else if !a.contains('\'') {
                format!("'{a}'")
            } else {
                format!("\"{}\"", a.replace('\\', "\\\\").replace('"', "\\\""))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// `NAME=value` (env, `sep` `=`) or `Name: value` (headers, `sep` `:`)
/// lines; blank lines and `#` comments skip. An empty value keeps the saved
/// one. Errors name the line, never its value.
pub(super) fn parse_pairs(
    text: &str,
    sep: char,
) -> Result<serde_json::Map<String, serde_json::Value>, String> {
    let mut out = serde_json::Map::new();
    for (ix, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once(sep) else {
            return Err(match sep {
                '=' => format!("Line {} needs NAME=value", ix + 1),
                _ => format!("Line {} needs Name: value", ix + 1),
            });
        };
        let key = key.trim();
        if key.is_empty() {
            return Err(format!("Line {} has no name", ix + 1));
        }
        out.insert(key.to_string(), value.trim().into());
    }
    Ok(out)
}

/// Saved names as blank lines to edit: `NAME=` or `Name: `.
pub(super) fn blank_pairs(names: &[String], sep: char) -> String {
    names
        .iter()
        .map(|n| match sep {
            '=' => format!("{n}="),
            _ => format!("{n}: "),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Why Save is off for `name`: empty (no message) or taken, ignoring case.
pub(super) fn mcp_name_issue(
    name: &str,
    saved: &[SavedMcp],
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
        .then_some("Another server has this name")
}

/// What the form says, as the text a Test answers for.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct McpFormInput {
    pub transport: McpTransportUi,
    pub command: String,
    pub args: String,
    pub env: String,
    pub url: String,
    pub headers: String,
}

impl McpFormInput {
    /// Name aside, what a Test depends on.
    pub(super) fn fingerprint(&self) -> String {
        match self.transport {
            McpTransportUi::Command => {
                format!(
                    "stdio\n{}\n{}\n{}",
                    self.command.trim(),
                    self.args.trim(),
                    self.env.trim()
                )
            }
            McpTransportUi::Url => format!("http\n{}\n{}", self.url.trim(), self.headers.trim()),
        }
    }

    /// The `transport` param, or why the form can't send yet.
    pub(super) fn transport_json(&self) -> Result<serde_json::Value, String> {
        match self.transport {
            McpTransportUi::Command => {
                let command = self.command.trim();
                if command.is_empty() {
                    return Err(String::new());
                }
                Ok(serde_json::json!({
                    "type": McpTransportUi::Command.wire(),
                    "command": command,
                    "args": split_args(&self.args)?,
                    "env": parse_pairs(&self.env, '=')?,
                }))
            }
            McpTransportUi::Url => {
                let url = self.url.trim();
                if !super::accounts::is_http_url(url) {
                    return Err(if url.is_empty() {
                        String::new()
                    } else {
                        "Enter an http:// or https:// URL".to_string()
                    });
                }
                Ok(serde_json::json!({
                    "type": McpTransportUi::Url.wire(),
                    "url": url,
                    "headers": parse_pairs(&self.headers, ':')?,
                }))
            }
        }
    }
}

impl KeelWindow {
    pub(in crate::view) fn load_mcp_servers(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let res = client.call("mcp_servers", serde_json::json!({})).await;
            let _ = this.update(cx, |this, cx| {
                if let Ok(v) = res {
                    let mut saved = SavedMcp::parse_list(&v);
                    if let Some(leaving) = this.mcp.leaving.clone()
                        && let Some(row) = this.mcp.saved.iter().find(|s| s.id == leaving)
                        && !saved.iter().any(|s| s.id == leaving)
                    {
                        saved.push(row.clone());
                    }
                    this.mcp.saved = saved;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn mcp_form_input(&self, cx: &Context<Self>) -> McpFormInput {
        McpFormInput {
            transport: self.mcp.transport,
            command: self.mcp_command_input.read(cx).value().to_string(),
            args: self.mcp_args_input.read(cx).value().to_string(),
            env: self.mcp_env_input.read(cx).value().to_string(),
            url: self.mcp_url_input.read(cx).value().to_string(),
            headers: self.mcp_headers_input.read(cx).value().to_string(),
        }
    }

    /// Open the one form: blank, or pre-filled for a saved server (its last
    /// tool list standing as already tested). Another open form is replaced.
    pub(super) fn open_mcp_form(
        &mut self,
        target: CustomFormTarget,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        if self.mcp.form.as_ref() == Some(&target) {
            return;
        }
        let saved = match target.id() {
            Some(id) => match self.mcp.saved.iter().find(|s| s.id == id) {
                Some(s) => Some(s.clone()),
                None => return,
            },
            None => None,
        };
        if let Some((prev, _)) = self.account_confirm.take() {
            self.bump_account_state(&prev);
        }
        self.switch_gen += 1;
        let mcp = &mut self.mcp;
        mcp.form = Some(target);
        mcp.seq = self.switch_gen;
        mcp.closing = None;
        mcp.saving = false;
        mcp.save_error = None;
        mcp.transport = saved.as_ref().map(|s| s.transport).unwrap_or_default();
        mcp.test = McpTest::Idle;
        mcp.tested_input = None;
        let s = saved.clone();
        let text = |f: fn(&SavedMcp) -> String| s.as_ref().map(f).unwrap_or_default();
        let name = text(|s| s.name.clone());
        let command = text(|s| s.command.clone());
        let args = text(|s| join_args(&s.args));
        let env = text(|s| blank_pairs(&s.env, '='));
        let url = text(|s| s.url.clone());
        let headers = text(|s| blank_pairs(&s.headers, ':'));
        self.mcp_name_input.update(cx, |i, cx| {
            i.set_value(name, window, cx);
            i.focus(window, cx);
        });
        self.mcp_command_input
            .update(cx, |i, cx| i.set_value(command, window, cx));
        self.mcp_args_input
            .update(cx, |i, cx| i.set_value(args, window, cx));
        self.mcp_env_input
            .update(cx, |i, cx| i.set_value(env, window, cx));
        self.mcp_url_input
            .update(cx, |i, cx| i.set_value(url, window, cx));
        self.mcp_headers_input
            .update(cx, |i, cx| i.set_value(headers, window, cx));
        if let Some(tools) = saved.and_then(|s| s.tools) {
            self.mcp.test = McpTest::Ok(tools);
            self.mcp.tested_input = Some(self.mcp_form_input(cx).fingerprint());
        }
        cx.notify();
    }

    pub(super) fn close_mcp_form(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.mcp.form.take() else {
            return;
        };
        self.mcp.test = McpTest::Idle;
        self.mcp.tested_input = None;
        self.mcp.saving = false;
        self.mcp.save_error = None;
        if self.reduced() {
            self.mcp.closing = None;
        } else {
            let seq = self.mcp.seq;
            self.mcp.closing = Some((target, seq));
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(crate::motion::FAST).await;
                let _ = this.update(cx, |this, cx| {
                    if this.mcp.closing.as_ref().is_some_and(|(_, s)| *s == seq) {
                        this.mcp.closing = None;
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        cx.notify();
    }

    /// Any edit clears a save error; one that changes what a Test depends
    /// on makes the last test stale.
    pub(in crate::view) fn mcp_inputs_changed(&mut self, cx: &mut Context<Self>) {
        if self.mcp.form.is_none() {
            return;
        }
        let current = self.mcp_form_input(cx).fingerprint();
        let mcp = &mut self.mcp;
        mcp.save_error = None;
        if mcp.test != McpTest::Idle && mcp.tested_input.as_ref() != Some(&current) {
            mcp.test = McpTest::Idle;
            mcp.tested_input = None;
        }
        cx.notify();
    }

    fn set_mcp_transport(&mut self, next: McpTransportUi, cx: &mut Context<Self>) {
        if self.mcp.transport == next {
            return;
        }
        self.mcp.transport = next;
        self.mcp_inputs_changed(cx);
    }

    fn mcp_params(
        &self,
        target: &CustomFormTarget,
        cx: &Context<Self>,
    ) -> Result<serde_json::Value, String> {
        let mut params = serde_json::json!({
            "name": self.mcp_name_input.read(cx).value().trim(),
            "transport": self.mcp_form_input(cx).transport_json()?,
        });
        if let Some(id) = target.id() {
            params["id"] = id.into();
            if let Some(saved) = self.mcp.saved.iter().find(|s| s.id == id) {
                params["enabled"] = saved.enabled.into();
            }
        }
        Ok(params)
    }

    pub(in crate::view) fn test_mcp_server(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.mcp.form.clone() else {
            return;
        };
        if self.mcp.test == McpTest::Testing || self.mcp.saving {
            return;
        }
        let mut params = match self.mcp_params(&target, cx) {
            Ok(params) => params,
            Err(why) => {
                if !why.is_empty() {
                    self.mcp.test = McpTest::Error(why);
                    cx.notify();
                }
                return;
            }
        };
        if params["name"].as_str().is_none_or(str::is_empty) {
            params["name"] = "server".into();
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        let asked = Some(self.mcp_form_input(cx).fingerprint());
        self.mcp.test = McpTest::Testing;
        self.mcp.save_error = None;
        self.mcp.tested_input = asked.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = client.call("probe_mcp_server", params).await;
            let _ = this.update(cx, |this, cx| {
                if this.mcp.form.as_ref() != Some(&target)
                    || this.mcp.tested_input != asked
                    || this.mcp.test != McpTest::Testing
                {
                    return;
                }
                this.mcp.test = match res {
                    Ok(v) => McpTest::Ok(strings(&v["tools"])),
                    Err(err) => McpTest::Error(one_line(&err)),
                };
                this.mcp.test_seq += 1;
                cx.notify();
            });
        })
        .detach();
    }

    fn save_mcp_server(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.mcp.form.clone() else {
            return;
        };
        if self.mcp.saving || self.mcp.test == McpTest::Testing {
            return;
        }
        let name = self.mcp_name_input.read(cx).value().trim().to_string();
        if mcp_name_issue(&name, &self.mcp.saved, target.id()).is_some() {
            return;
        }
        let mut params = match self.mcp_params(&target, cx) {
            Ok(params) => params,
            Err(why) => {
                self.mcp.save_error = (!why.is_empty()).then_some(why);
                cx.notify();
                return;
            }
        };
        let failed = matches!(self.mcp.test, McpTest::Error(_));
        if let McpTest::Ok(tools) = &self.mcp.test {
            params["tools"] = tools.clone().into();
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        self.mcp.saving = true;
        self.mcp.save_error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = client.call("set_mcp_server", params).await;
            let _ = this.update(cx, |this, cx| {
                if this.mcp.form.as_ref() != Some(&target) {
                    return;
                }
                this.mcp.saving = false;
                match res {
                    Ok(v) => {
                        if let Some(saved) = SavedMcp::parse(&v["server"]) {
                            let id = saved.id.clone();
                            this.mcp.failed.retain(|f| *f != id);
                            if failed {
                                this.mcp.failed.push(id.clone());
                            }
                            match this.mcp.saved.iter_mut().find(|s| s.id == id) {
                                Some(row) => *row = saved,
                                None => this.mcp.saved.push(saved),
                            }
                            if target == CustomFormTarget::New {
                                this.switch_gen += 1;
                                this.mcp.landed = Some((id, this.switch_gen));
                            }
                        }
                        this.close_mcp_form(cx);
                        this.load_mcp_servers(cx);
                    }
                    Err(err) => this.mcp.save_error = Some(one_line(&err)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Flips at once; a failed save flips back and says so.
    fn toggle_mcp_server(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(row) = self.mcp.saved.iter_mut().find(|s| s.id == id) else {
            return;
        };
        row.enabled = !row.enabled;
        let enabled = row.enabled;
        let Some(client) = self.client.clone() else {
            return;
        };
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = client
                .call(
                    "set_mcp_server_enabled",
                    serde_json::json!({ "id": id, "enabled": enabled }),
                )
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Err(err) = res {
                    if let Some(row) = this.mcp.saved.iter_mut().find(|s| s.id == id) {
                        row.enabled = !enabled;
                    }
                    this.report("couldn't update the MCP server", err);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn confirm_mcp_remove(&mut self, id: String, cx: &mut Context<Self>) {
        let key = confirm_key(&id);
        self.account_confirm = None;
        self.bump_account_state(&key);
        let Some(client) = self.client.clone() else {
            return;
        };
        self.account_busy = Some(key.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = client
                .call("remove_mcp_server", serde_json::json!({ "id": id }))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.account_busy.as_deref() == Some(key.as_str()) {
                    this.account_busy = None;
                    this.bump_account_state(&key);
                }
                match res {
                    Ok(_) => this.drop_mcp_row(id, cx),
                    Err(err) => this.report("couldn't remove the MCP server", err),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The removed row leaves on FAST (fade, drop 4px); reduced cuts.
    fn drop_mcp_row(&mut self, id: String, cx: &mut Context<Self>) {
        if self.mcp.landed.as_ref().is_some_and(|(l, _)| *l == id) {
            self.mcp.landed = None;
        }
        if self.mcp.form.as_ref().and_then(CustomFormTarget::id) == Some(id.as_str()) {
            self.close_mcp_form(cx);
        }
        if self.reduced() {
            self.mcp.saved.retain(|s| s.id != id);
            return;
        }
        self.mcp.leaving = Some(id.clone());
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(crate::motion::FAST).await;
            let _ = this.update(cx, |this, cx| {
                if this.mcp.leaving.as_deref() == Some(id.as_str()) {
                    this.mcp.leaving = None;
                    this.mcp.saved.retain(|s| s.id != id);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Installed: built-ins are informational, separate from the user's
    /// editable servers and the add-server form.
    pub(super) fn render_mcp_installed(
        &mut self,
        body: gpui::Div,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let mcp = &self.mcp;
        let adding = mcp.form == Some(CustomFormTarget::New);
        let add_closing =
            mcp.form.is_none() && matches!(&mcp.closing, Some((CustomFormTarget::New, _)));
        let mut rows: Vec<gpui::Stateful<gpui::Div>> = Vec::new();
        if adding || add_closing {
            let (seq, closing) = match &mcp.closing {
                Some((CustomFormTarget::New, seq)) if !adding => (*seq, true),
                _ => (mcp.seq, false),
            };
            let block = div()
                .id("mcp-new-row")
                .w_full()
                .px(zpx(16.))
                .py(zpx(12.))
                .flex()
                .flex_col()
                .child(mcp_row_header(
                    icon_tile(None, 28., t),
                    "New server".to_string(),
                    false,
                    "A command Keel runs, or a URL".to_string(),
                    div().into_any_element(),
                    t,
                ))
                .child(self.render_mcp_form(&CustomFormTarget::New, seq, false, t, cx));
            rows.push(if closing && !self.reduced() {
                use gpui::AnimationExt as _;
                div().id("mcp-new-row-out").child(block.with_animation(
                    ElementId::Name(format!("mcp-new-out-{seq}").into()),
                    gpui::Animation::new(crate::motion::FAST).with_easing(crate::motion::ease_out),
                    |el, delta| el.opacity(1. - delta),
                ))
            } else {
                block
            });
        }
        let saved = self.mcp.saved.clone();
        for server in &saved {
            let row = self.render_mcp_row(server, t, cx);
            rows.push(
                div()
                    .id(ElementId::Name(format!("mcp-row-{}", server.id).into()))
                    .w_full()
                    .child(row),
            );
        }

        let custom = if rows.is_empty() {
            div()
                .t_small()
                .text_color(c(t.text_muted))
                .child("No servers added. Browse Discover or connect your own.")
        } else {
            skill_list_card(rows, t)
        };

        body.child(
            div()
                .id("mcp-installed-scroll")
                .track_scroll(&self.mcp.installed_scroll)
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .flex_col()
                .overflow_y_scroll()
                .pr(zpx(4.))
                .child(
                    div()
                        .w_full()
                        .flex_none()
                        .flex()
                        .flex_col()
                        .gap(zpx(20.))
                        .pb(zpx(24.))
                        .child(builtin_mcp_section(t))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .child(section_label("Added by you", t))
                                .child(custom)
                                .when(!saved.is_empty(), |d| {
                                    d.child(
                                        div()
                                            .pt(zpx(8.))
                                            .t_caption()
                                            .text_color(c(t.text_faint))
                                            .child(MCP_FOOTNOTE),
                                    )
                                }),
                        ),
                ),
        )
    }

    /// Icon tile, name, `target · status`, then the toggle, Edit and
    /// Remove (two-click). Edit opens the form under the row.
    fn render_mcp_row(&self, server: &SavedMcp, t: Tokens, cx: &mut Context<Self>) -> AnyElement {
        use gpui::AnimationExt as _;

        let reduced = self.reduced();
        let mcp = &self.mcp;
        let id = server.id.clone();
        let key = confirm_key(&id);
        let target = CustomFormTarget::Edit(id.clone());
        let editing = mcp.form.as_ref() == Some(&target);
        let closing_seq = match &mcp.closing {
            Some((closing, seq)) if mcp.form.is_none() && *closing == target => Some(*seq),
            _ => None,
        };
        let busy = self.account_busy.as_deref() == Some(key.as_str());
        let confirming = self
            .account_confirm
            .as_ref()
            .is_some_and(|(confirm, _)| *confirm == key);

        let rhs: AnyElement = if editing {
            div().into_any_element()
        } else if busy {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(zpx(6.))
                .t_small()
                .text_color(c(t.text_muted))
                .child(crate::motion::spin(
                    Icon::Spinner.el(zpx(12.)).text_color(c(t.text_faint)),
                    ElementId::Name(format!("mcp-busy-{id}").into()),
                    reduced,
                ))
                .child("Removing…")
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
                        .child("Remove server?"),
                )
                .child(
                    button(
                        format!("mcp-cancel-rm-{id}"),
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
                        format!("mcp-confirm-rm-{id}"),
                        "Remove",
                        ButtonKind::Danger,
                        true,
                        t,
                    )
                    .on_click(cx.listener(
                        move |this, _: &ClickEvent, _, cx| {
                            this.confirm_mcp_remove(confirm_id.clone(), cx)
                        },
                    )),
                )
                .into_any_element()
        } else {
            let toggle_id = id.clone();
            let edit_id = id.clone();
            let remove_key = key.clone();
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(zpx(8.))
                .child(
                    toggle(format!("mcp-toggle-{id}"), server.enabled, t).on_click(cx.listener(
                        move |this, _: &ClickEvent, _, cx| {
                            this.toggle_mcp_server(toggle_id.clone(), cx)
                        },
                    )),
                )
                .child(
                    button(
                        format!("mcp-edit-{id}"),
                        "Edit",
                        ButtonKind::Secondary,
                        true,
                        t,
                    )
                    .on_click(cx.listener(
                        move |this, _: &ClickEvent, window, cx| {
                            this.open_mcp_form(CustomFormTarget::Edit(edit_id.clone()), window, cx)
                        },
                    )),
                )
                .child(
                    button(
                        format!("mcp-remove-{id}"),
                        "Remove",
                        ButtonKind::Ghost,
                        true,
                        t,
                    )
                    .on_click(cx.listener(
                        move |this, _: &ClickEvent, _, cx| {
                            this.arm_account_confirm(remove_key.clone(), cx)
                        },
                    )),
                )
                .into_any_element()
        };

        let open = editing || closing_seq.is_some();
        let failed = mcp.failed.contains(&id);
        let avatar = self.saved_mcp_avatar(server, 28., t);
        let row = div()
            .flex()
            .flex_col()
            .px(zpx(16.))
            .py(zpx(10.))
            .pb(zpx(if open { 14. } else { 10. }))
            .child(mcp_row_header(
                icon_tile(avatar, 28., t),
                server.name.clone(),
                server.enabled && !failed,
                server.subline(failed),
                rhs,
                t,
            ))
            .when(open, |d| {
                let (seq, closing) = match closing_seq {
                    Some(seq) => (seq, true),
                    None => (mcp.seq, false),
                };
                d.child(self.render_mcp_form(&target, seq, closing, t, cx))
            });

        if reduced {
            return row.into_any_element();
        }
        if mcp.leaving.as_deref() == Some(id.as_str()) {
            return row
                .with_animation(
                    ElementId::Name(format!("mcp-row-out-{id}").into()),
                    gpui::Animation::new(crate::motion::FAST).with_easing(crate::motion::ease_out),
                    |el, delta| el.opacity(1. - delta),
                )
                .into_any_element();
        }
        match &mcp.landed {
            Some((landed, n)) if *landed == id => row
                .with_animation(
                    ElementId::Name(format!("mcp-row-in-{id}-{n}").into()),
                    gpui::Animation::new(crate::motion::BASE)
                        .with_easing(crate::motion::ease_out_strong),
                    |el, delta| el.opacity(delta).relative().top(zpx(4. * (1. - delta))),
                )
                .into_any_element(),
            _ => row.into_any_element(),
        }
    }

    /// Name, Command / URL, its fields, Test, the tool list or error, Save.
    /// In on BASE (rise 4px), out on FAST (drop 4px); reduced cuts.
    fn render_mcp_form(
        &self,
        target: &CustomFormTarget,
        seq: u64,
        closing: bool,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use gpui::AnimationExt as _;

        let reduced = self.reduced();
        let mcp = &self.mcp;
        let field = |label: &'static str, input: AnyElement| {
            div()
                .flex()
                .flex_col()
                .gap(zpx(4.))
                .child(div().t_caption().text_color(c(t.text_faint)).child(label))
                .child(input)
        };
        let input_box = |error: bool| {
            div()
                .w_full()
                .min_w_0()
                .h(zpx(INPUT_H))
                .pl(zpx(8.))
                .pr(zpx(4.))
                .rounded(r_md())
                .border_1()
                .border_color(c(if error { t.danger } else { t.border }))
                .flex()
                .flex_row()
                .items_center()
        };
        let text_box = |error: bool| {
            div()
                .w_full()
                .min_w_0()
                .px(zpx(8.))
                .py(zpx(6.))
                .rounded(r_md())
                .border_1()
                .border_color(c(if error { t.danger } else { t.border }))
                .font_family(MONO)
                .t_small()
        };
        let one = |entity: AnyElement, mono: bool| {
            div()
                .flex_1()
                .min_w_0()
                .when(mono, |d| d.font_family(MONO))
                .t_small()
                .child(entity)
        };

        let name_text = self.mcp_name_input.read(cx).value().trim().to_string();
        let name_issue = mcp_name_issue(&name_text, &mcp.saved, target.id());
        let input = self.mcp_form_input(cx);
        let ready = input.transport_json();
        let input_issue = ready.as_ref().err().filter(|why| !why.is_empty()).cloned();
        let testing = mcp.test == McpTest::Testing;
        let tested = matches!(mcp.test, McpTest::Ok(_));
        let editing_saved = target
            .id()
            .and_then(|id| mcp.saved.iter().find(|s| s.id == id));
        let hidden_values =
            editing_saved.is_some_and(|s| !s.env.is_empty() || !s.headers.is_empty());

        let transport = div().flex().flex_row().child(self.render_segmented_control(
            "mcp-transport",
            &[
                ("Command", McpTransportUi::Command),
                ("URL", McpTransportUi::Url),
            ],
            mcp.transport,
            84.,
            t,
            cx,
            |this, next, cx| this.set_mcp_transport(next, cx),
        ));
        let mut fields = div()
            .flex()
            .flex_col()
            .gap(zpx(10.))
            .child(field(
                "Name",
                input_box(name_issue.is_some_and(|why| !why.is_empty()))
                    .child(one(self.mcp_name_input.clone().into_any_element(), false))
                    .into_any_element(),
            ))
            .when_some(name_issue.filter(|why| !why.is_empty()), |d, why| {
                d.child(div().t_small().text_color(c(t.danger)).child(why))
            })
            .child(field("Connect with", transport.into_any_element()));
        fields = match mcp.transport {
            McpTransportUi::Command => fields
                .child(field(
                    "Command",
                    input_box(false)
                        .child(one(self.mcp_command_input.clone().into_any_element(), true))
                        .into_any_element(),
                ))
                .child(field(
                    "Arguments",
                    input_box(false)
                        .child(one(self.mcp_args_input.clone().into_any_element(), true))
                        .into_any_element(),
                ))
                .child(field(
                    "Environment",
                    text_box(false)
                        .child(self.mcp_env_input.clone())
                        .into_any_element(),
                )),
            McpTransportUi::Url => fields
                .child(field(
                    "URL",
                    input_box(false)
                        .child(one(self.mcp_url_input.clone().into_any_element(), true))
                        .into_any_element(),
                ))
                .child(field(
                    "Headers",
                    text_box(false)
                        .child(self.mcp_headers_input.clone())
                        .into_any_element(),
                )),
        };
        let fields = fields.when(hidden_values, |d| {
            d.child(
                div()
                    .t_small()
                    .text_color(c(t.text_muted))
                    .child("Saved values stay hidden. Leave one empty to keep it."),
            )
        });

        let can_test = ready.is_ok() && !testing && !mcp.saving;
        let test_btn = button(
            "mcp-test",
            if testing { "Testing…" } else { "Test" },
            if tested {
                ButtonKind::Secondary
            } else {
                ButtonKind::Primary
            },
            can_test,
            t,
        )
        .when(can_test, |b| {
            b.on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.test_mcp_server(cx)))
        });
        let cancel_btn = button("mcp-cancel", "Cancel", ButtonKind::Secondary, true, t)
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.close_mcp_form(cx)));
        let can_save = ready.is_ok() && name_issue.is_none() && !testing && !mcp.saving;
        let save_btn = button(
            "mcp-save",
            if mcp.saving { "Saving…" } else { "Save" },
            if tested {
                ButtonKind::Primary
            } else {
                ButtonKind::Secondary
            },
            can_save,
            t,
        )
        .when(can_save, |b| {
            b.on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save_mcp_server(cx)))
        });

        let error_line = |why: String| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(zpx(6.))
                .t_small()
                .text_color(c(t.danger))
                .child(Icon::Alert.el(zpx(12.)))
                .child(why)
                .into_any_element()
        };
        let result: Option<AnyElement> = match &mcp.test {
            McpTest::Idle => input_issue.map(error_line),
            McpTest::Testing => Some(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(6.))
                    .t_small()
                    .text_color(c(t.text_muted))
                    .child(crate::motion::spin(
                        Icon::Spinner.el(zpx(12.)).text_color(c(t.text_faint)),
                        ElementId::Name("mcp-test-spin".into()),
                        reduced,
                    ))
                    .child("Starting the server and listing its tools")
                    .into_any_element(),
            ),
            McpTest::Ok(tools) => {
                let (shown, more) = chip_split(tools, TOOL_CHIPS);
                let chip = |text: String| {
                    div()
                        .px(zpx(6.))
                        .py(zpx(2.))
                        .rounded(r_md())
                        .bg(c(t.hover))
                        .font_family(MONO)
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
                            .child(match tools.len() {
                                0 => "Connected; the server lists no tools".to_string(),
                                1 => "1 tool".to_string(),
                                n => format!("{n} tools"),
                            }),
                    )
                    .when(!tools.is_empty(), |d| {
                        d.child(
                            div()
                                .flex()
                                .flex_row()
                                .flex_wrap()
                                .gap(zpx(4.))
                                .children(shown.iter().cloned().map(chip))
                                .when(more > 0, |d| d.child(chip(format!("+{more} more")))),
                        )
                    });
                Some(
                    crate::motion::appear(
                        list,
                        ElementId::Name(format!("mcp-tools-{}", mcp.test_seq).into()),
                        crate::motion::SLOW,
                        4.,
                        reduced,
                    )
                    .into_any_element(),
                )
            }
            McpTest::Error(why) => Some(error_line(why.clone())),
        };

        let panel = div()
            .pl(zpx(40.))
            .pt(zpx(10.))
            .flex()
            .flex_col()
            .gap(zpx(10.))
            .child(fields)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(8.))
                    .child(test_btn)
                    .child(div().flex_1())
                    .child(cancel_btn)
                    .child(save_btn),
            )
            .children(result)
            .when_some(mcp.save_error.clone(), |d, err| d.child(error_line(err)));
        if reduced {
            panel.into_any_element()
        } else if closing {
            panel
                .with_animation(
                    ElementId::Name(format!("mcp-form-out-{seq}").into()),
                    gpui::Animation::new(crate::motion::FAST).with_easing(crate::motion::ease_out),
                    |el, delta| el.opacity(1. - delta).relative().top(zpx(4. * delta)),
                )
                .into_any_element()
        } else {
            panel
                .with_animation(
                    ElementId::Name(format!("mcp-form-in-{seq}").into()),
                    gpui::Animation::new(crate::motion::BASE)
                        .with_easing(crate::motion::ease_out_strong),
                    |el, delta| el.opacity(delta).relative().top(zpx(4. * (1. - delta))),
                )
                .into_any_element()
        }
    }
}

/// Keel-owned servers are listed separately from editable user connections.
fn builtin_mcp_section(t: Tokens) -> gpui::Div {
    let rows = BUILTIN_MCPS
        .iter()
        .map(|server| {
            div()
                .id(server.id)
                .w_full()
                .flex()
                .flex_col()
                .gap(zpx(10.))
                .px(zpx(16.))
                .py(zpx(12.))
                .child(mcp_row_header(
                    icon_tile(
                        Some(server.icon.el(zpx(16.)).text_color(c(t.text)).into_any_element()),
                        28.,
                        t,
                    ),
                    server.title.to_string(),
                    false,
                    server.summary.to_string(),
                    div().into_any_element(),
                    t,
                ))
                .when_some(server.availability, |d, description| {
                    d.child(
                        div()
                            .t_caption()
                            .text_color(c(t.text_muted))
                            .child(description),
                    )
                })
                .when(!server.tools.is_empty(), |d| {
                    d.child(
                        div().flex().flex_wrap().gap(zpx(6.)).children(
                            server
                                .tools
                                .iter()
                                .map(|tool| cmd_badge((*tool).to_string(), t)),
                        ),
                    )
                })
        })
        .collect();
    div()
        .w_full()
        .flex()
        .flex_col()
        .child(section_label("Built-in", t))
        .child(skill_list_card(rows, t))
}

/// An Installed row's icon, name, optional status dot, and summary.
fn mcp_row_header(
    tile: gpui::Div,
    name: String,
    on: bool,
    subline: String,
    rhs: AnyElement,
    t: Tokens,
) -> gpui::Div {
    div()
        .w_full()
        .flex()
        .flex_row()
        .items_center()
        .gap(zpx(12.))
        .child(tile)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(zpx(2.))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(zpx(6.))
                        .min_w_0()
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .t_body()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(c(t.text))
                                .child(name),
                        )
                        .when(on, |d| d.child(status_dot(t))),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_family(MONO)
                        .t_caption()
                        .text_color(c(t.text_muted))
                        .child(subline),
                ),
        )
        .child(div().flex_none().child(rhs))
}

/// Remove confirmations share the Accounts slot; this keeps a server id
/// from ever matching a provider or endpoint id.
fn confirm_key(id: &str) -> String {
    format!("mcp:{id}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_catalog_lists_design_frames_once_with_the_native_tools() {
        use keel_proto::design_frames::{MCP_NAME, TOOLS};

        assert_eq!(BUILTIN_MCP_COUNT, 3);
        let mut matches = BUILTIN_MCPS.iter().filter(|server| server.id == MCP_NAME);
        let frames = matches.next().unwrap();
        assert!(matches.next().is_none());
        assert_eq!(frames.title, "Design Frames");
        assert_eq!(frames.tools, TOOLS);
        assert!(frames.availability.unwrap().contains("active desktop chat"));
    }

    fn listed() -> Vec<SavedMcp> {
        SavedMcp::parse_list(&serde_json::json!({ "servers": [
            {
                "id": "github", "name": "GitHub", "enabled": true,
                "transport": { "type": "stdio", "command": "npx", "args": ["-y", "gh server"], "env": { "GITHUB_TOKEN": "" } },
                "tools": ["a", "b"]
            },
            { "id": "remote", "name": "Remote", "enabled": false,
              "transport": { "type": "http", "url": "https://a.test/mcp", "headers": { "Authorization": "" } } },
            { "id": "odd", "name": "Odd", "transport": { "type": "pigeon" } },
            { "name": "No id", "transport": { "type": "stdio", "command": "x" } }
        ]}))
    }

    #[test]
    fn saved_servers_parse_with_names_only_and_a_status_subline() {
        let saved = listed();
        assert_eq!(saved.len(), 2);
        assert_eq!(saved[0].env, ["GITHUB_TOKEN"]);
        assert_eq!(saved[0].subline(false), "npx -y 'gh server' · 2 tools");
        assert_eq!(
            saved[0].subline(true),
            "npx -y 'gh server' · Last test failed"
        );
        assert_eq!(saved[1].subline(false), "https://a.test/mcp · Off");
        assert_eq!(saved[1].headers, ["Authorization"]);
        let mut untested = saved[0].clone();
        untested.tools = None;
        assert!(untested.subline(false).ends_with("Not tested"));
    }

    #[test]
    fn arguments_split_like_a_shell_and_join_back() {
        assert_eq!(
            split_args(r#"-y "a b" 'c "d"' e\ f"#).unwrap(),
            ["-y", "a b", "c \"d\"", "e f"]
        );
        assert_eq!(split_args("  ").unwrap(), Vec::<String>::new());
        assert_eq!(split_args("''").unwrap(), [""]);
        assert!(split_args("\"open").is_err());
        let args: Vec<String> = ["-y", "a b", "it's", ""].map(String::from).to_vec();
        assert_eq!(split_args(&join_args(&args)).unwrap(), args);
    }

    #[test]
    fn env_and_header_lines_parse_and_errors_hide_values() {
        let env = parse_pairs("A=1\n\n# note\nB = two=2\nKEEP=", '=').unwrap();
        assert_eq!(env["A"], "1");
        assert_eq!(env["B"], "two=2");
        assert_eq!(env["KEEP"], "");
        let headers = parse_pairs("Authorization: Bearer x:y", ':').unwrap();
        assert_eq!(headers["Authorization"], "Bearer x:y");
        let err = parse_pairs("sekrit-without-separator", '=').unwrap_err();
        assert_eq!(err, "Line 1 needs NAME=value");
        assert_eq!(blank_pairs(&["A".into(), "B".into()], '='), "A=\nB=");
        assert_eq!(blank_pairs(&["X-Key".into()], ':'), "X-Key: ");
    }

    #[test]
    fn form_input_needs_its_transports_fields_and_fingerprints_ignore_the_other() {
        let mut input = McpFormInput::default();
        assert_eq!(input.transport_json().unwrap_err(), "");
        input.command = "npx".into();
        input.args = "-y server".into();
        let json = input.transport_json().unwrap();
        assert_eq!(json["type"], "stdio");
        assert_eq!(json["args"][1], "server");
        let before = input.fingerprint();
        input.url = "https://ignored.test".into();
        assert_eq!(input.fingerprint(), before);
        input.transport = McpTransportUi::Url;
        assert!(input.transport_json().is_ok());
        input.url = "ftp://x".into();
        assert!(!input.transport_json().unwrap_err().is_empty());
    }

    #[test]
    fn names_must_be_filled_in_and_unique() {
        let saved = listed();
        assert_eq!(mcp_name_issue(" ", &saved, None), Some(""));
        assert!(mcp_name_issue("github", &saved, None).is_some());
        assert!(mcp_name_issue("github", &saved, Some("github")).is_none());
        assert!(mcp_name_issue("New", &saved, None).is_none());
    }
}
