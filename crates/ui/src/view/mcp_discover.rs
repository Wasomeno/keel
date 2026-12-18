//! The MCP page (sidebar → MCP): its top bar (title, Installed / Discover,
//! then Add or Refresh), Discover's curated catalog from `browse_mcp` with
//! search, a two-column Featured strip and category sections, and a catalog
//! server's detail with a one-step add: type the secrets it asks for, Keel
//! tests the server, then saves it. Installed's rows live in `mcp.rs`.

use crate::view::tooltip::TooltipExt;
use std::collections::HashMap;
use std::path::PathBuf;

use gpui::{
    AnimationExt, AnyElement, ClickEvent, Context, ElementId, IntoElement, div, prelude::*,
};
use keel_theme::Tokens;

use super::KeelWindow;
use super::controls::{ButtonKind, button, icon_button, open_browser_url};
use super::mcp::{McpMode, McpTransportUi, SavedMcp, join_args};
use super::settings::CustomFormTarget;
use super::settings::accounts::{chip_split, one_line};
use super::skills::{
    TRENDING_CARD_H, back_button, centered_note, cmd_badge, compact_grid_3col, detail_nav_bar,
    empty_state, error_block, icon_tile, installed_badge, render_detail_header,
    page_header, search_clear_button, search_pill, section_label, skill_list_row, tip_icon_button,
    view_tab, view_tabs,
};
use crate::hover_fade::HoverFadeExt;
use crate::icons::{Icon, mcp_logo_path};
use crate::style::{INPUT_H, KeelStyled, MONO, c, r_lg, r_md, zpx};

/// Secrets one catalog server may ask for (the engine drops entries with more).
pub(in crate::view) const MCP_MAX_SECRETS: usize = 3;
const TOOL_CHIPS: usize = 8;
/// Discover's sections, in this order; any other category follows by name.
const CATEGORY_ORDER: [&str; 9] = [
    "Developer tools",
    "Cloud",
    "Data",
    "Observability",
    "Browser",
    "Docs & knowledge",
    "Productivity",
    "Search & web",
    "Reference servers",
];

/// One value a catalog server needs: an env var (command) or a header (URL).
#[derive(Clone, Debug, PartialEq)]
pub(in crate::view) struct McpSecretSpec {
    pub name: String,
    pub label: String,
    pub description: String,
    /// Prepended to what's typed, e.g. `Bearer `, unless already there.
    pub prefix: String,
    pub help_url: String,
}

impl McpSecretSpec {
    fn label(&self) -> &str {
        if self.label.trim().is_empty() {
            &self.name
        } else {
            self.label.trim()
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(in crate::view) enum CatalogTransport {
    Command { command: String, args: Vec<String> },
    Url { url: String },
}

/// One server from `browse_mcp`.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::view) struct CatalogMcp {
    pub id: String,
    pub name: String,
    pub author: String,
    pub description: String,
    pub category: String,
    pub featured: bool,
    pub tags: Vec<String>,
    pub transport: CatalogTransport,
    pub secrets: Vec<McpSecretSpec>,
    pub source_url: String,
    /// Bundled logo slug, when the catalog ships the mark itself.
    pub icon: Option<String>,
    /// Lowercase GitHub owner whose avatar is the icon.
    pub avatar_owner: Option<String>,
    /// `owner/_`, for `prefetch_skill_avatars`.
    pub avatar_repo: Option<String>,
    pub avatar_path: Option<String>,
}

fn text(v: &serde_json::Value) -> String {
    v.as_str().unwrap_or_default().trim().to_string()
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

impl CatalogMcp {
    pub(super) fn parse(v: &serde_json::Value) -> Option<Self> {
        let id = text(&v["id"]);
        let name = text(&v["name"]);
        if id.is_empty() || name.is_empty() {
            return None;
        }
        let tr = &v["transport"];
        let (transport, key) = match tr["type"].as_str()? {
            "stdio" => (
                CatalogTransport::Command {
                    command: text(&tr["command"]),
                    args: strings(&tr["args"]),
                },
                "env_required",
            ),
            "http" => (
                CatalogTransport::Url {
                    url: text(&tr["url"]),
                },
                "headers_required",
            ),
            _ => return None,
        };
        let secrets: Vec<McpSecretSpec> = tr[key]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|s| {
                        let name = text(&s["name"]);
                        (!name.is_empty()).then(|| McpSecretSpec {
                            name,
                            label: text(&s["label"]),
                            description: text(&s["description"]),
                            prefix: s["prefix"].as_str().unwrap_or_default().to_string(),
                            help_url: text(&s["help_url"]),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        if secrets.len() > MCP_MAX_SECRETS {
            return None;
        }
        let avatar_repo = v["avatar_repo"].as_str().map(str::to_string);
        let icon = {
            let name = text(&v["icon"]);
            mcp_logo_path(&name).and(Some(name))
        };
        Some(Self {
            icon,
            avatar_owner: avatar_repo
                .as_deref()
                .and_then(|r| r.split_once('/'))
                .map(|(o, _)| o.to_ascii_lowercase()),
            avatar_repo,
            avatar_path: v["avatar_path"].as_str().map(str::to_string),
            id,
            name,
            author: text(&v["author"]),
            description: text(&v["description"]),
            category: text(&v["category"]),
            featured: v["featured"].as_bool().unwrap_or(false),
            tags: strings(&v["tags"]),
            transport,
            secrets,
            source_url: text(&v["source_url"]),
        })
    }

    /// `{ "servers": [...] }`, skipping entries that don't parse.
    pub(super) fn parse_list(v: &serde_json::Value) -> Vec<Self> {
        v["servers"]
            .as_array()
            .map(|items| items.iter().filter_map(Self::parse).collect())
            .unwrap_or_default()
    }

    /// `npx -y @playwright/mcp@latest`, or the URL.
    pub(super) fn target_line(&self) -> String {
        match &self.transport {
            CatalogTransport::Command { command, args } if args.is_empty() => command.clone(),
            CatalogTransport::Command { command, args } => {
                format!("{command} {}", join_args(args))
            }
            CatalogTransport::Url { url } => url.clone(),
        }
    }

    /// The card's small badge: what runs it (`npx`, `uvx`) or `Remote`.
    fn runner_badge(&self) -> String {
        match &self.transport {
            CatalogTransport::Command { command, .. } => command.clone(),
            CatalogTransport::Url { .. } => "Remote".to_string(),
        }
    }

    fn hit(&self, needle: &str) -> bool {
        needle.is_empty()
            || [&self.name, &self.author, &self.description, &self.category]
                .iter()
                .any(|f| f.to_lowercase().contains(needle))
            || self.tags.iter().any(|t| t.to_lowercase().contains(needle))
    }
}

/// A catalog add in flight: testing the server, then saving it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::view) enum McpAddPhase {
    Testing,
    Saving,
}

#[derive(Clone, Debug, PartialEq)]
pub(in crate::view) struct McpAdd {
    pub id: String,
    pub phase: McpAddPhase,
}

/// `@scope/name@1.2` → `@scope/name`, `name@latest` → `name`.
fn strip_version(pkg: &str) -> &str {
    let start = usize::from(pkg.starts_with('@'));
    match pkg[start..].find('@') {
        Some(ix) => &pkg[..start + ix],
        None => pkg,
    }
}

/// What a command server runs, ignoring how it's launched: the package for
/// `npx` / `uvx` / `bunx` / `pnpm dlx` (version dropped), else the command
/// line. Lowercase.
pub(super) fn package_key(command: &str, args: &[String]) -> String {
    let base = command.rsplit('/').next().unwrap_or(command).to_lowercase();
    let mut rest = args.iter().map(String::as_str).peekable();
    let mut runner = matches!(base.as_str(), "npx" | "uvx" | "bunx" | "pnpx");
    if !runner
        && matches!(base.as_str(), "pnpm" | "bun" | "npm" | "yarn")
        && rest
            .peek()
            .is_some_and(|a| matches!(*a, "dlx" | "x" | "exec"))
    {
        rest.next();
        runner = true;
    }
    if runner && let Some(pkg) = rest.find(|a| !a.starts_with('-')) {
        return strip_version(pkg).to_lowercase();
    }
    std::iter::once(base)
        .chain(args.iter().map(|a| a.to_lowercase()))
        .collect::<Vec<_>>()
        .join(" ")
}

/// A URL compared loosely: no query or fragment, no trailing `/`, and a
/// lowercase scheme and host.
pub(super) fn normalize_url(url: &str) -> String {
    let url = url.trim();
    let url = url.split(['?', '#']).next().unwrap_or(url);
    let url = url.trim_end_matches('/');
    match url.split_once("://") {
        Some((scheme, rest)) => {
            let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
            format!(
                "{}://{}{}",
                scheme.to_lowercase(),
                host.to_lowercase(),
                path
            )
        }
        None => url.to_lowercase(),
    }
}

/// The saved server this catalog entry already is: same id, else the same
/// package (commands) or URL (remote servers).
pub(super) fn catalog_match<'a>(entry: &CatalogMcp, saved: &'a [SavedMcp]) -> Option<&'a SavedMcp> {
    saved.iter().find(|s| s.id == entry.id).or_else(|| {
        saved
            .iter()
            .find(|s| match (&entry.transport, s.transport) {
                (CatalogTransport::Command { command, args }, McpTransportUi::Command) => {
                    package_key(command, args) == package_key(&s.command, &s.args)
                }
                (CatalogTransport::Url { url }, McpTransportUi::Url) => {
                    normalize_url(url) == normalize_url(&s.url)
                }
                _ => false,
            })
    })
}

/// `name`, or `name 2`, `name 3`… when a saved server has it (any case).
pub(super) fn unique_mcp_name(name: &str, saved: &[SavedMcp]) -> String {
    let name = name.trim();
    let taken = |n: &str| {
        let normalized = n.to_lowercase();
        saved
            .iter()
            .any(|s| s.name.trim().to_lowercase() == normalized)
    };
    if !taken(name) {
        return name.to_string();
    }
    (2..)
        .map(|i| {
            let suffix = format!(" {i}");
            let budget = keel_proto::mcp::MCP_SERVER_NAME_MAX - suffix.len();
            let base: String = name.chars().take(budget).collect();
            format!("{}{suffix}", base.trim_end())
        })
        .find(|n| !taken(n))
        .unwrap_or_else(|| name.to_string())
}

/// `~` and `~/…` against `home`; commands run without a shell to expand them.
pub(super) fn expand_home(arg: &str, home: Option<&str>) -> String {
    match home {
        Some(home) if arg == "~" => home.to_string(),
        Some(home) if arg.starts_with("~/") => {
            format!("{}{}", home.trim_end_matches('/'), &arg[1..])
        }
        _ => arg.to_string(),
    }
}

/// `value` with the secret's prefix, unless it was pasted with it.
fn with_prefix(spec: &McpSecretSpec, value: &str) -> String {
    let p = spec.prefix.trim();
    let has = !p.is_empty()
        && value
            .get(..p.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(p))
        && value[p.len()..].starts_with(' ');
    if p.is_empty() || has {
        value.to_string()
    } else {
        format!("{}{value}", spec.prefix)
    }
}

/// The `set_mcp_server` / `probe_mcp_server` params for adding `entry` with
/// the typed `values` (one per secret, in order). Errors name the missing
/// field, never a value.
pub(super) fn catalog_params(
    entry: &CatalogMcp,
    values: &[String],
    saved: &[SavedMcp],
    home: Option<&str>,
) -> Result<serde_json::Value, String> {
    let mut pairs = serde_json::Map::new();
    for (ix, spec) in entry.secrets.iter().enumerate() {
        let value = values.get(ix).map(|v| v.trim()).unwrap_or_default();
        if value.is_empty() {
            return Err(format!("Enter the {}", spec.label().to_lowercase()));
        }
        pairs.insert(spec.name.clone(), with_prefix(spec, value).into());
    }
    let transport = match &entry.transport {
        CatalogTransport::Command { command, args } => serde_json::json!({
            "type": "stdio",
            "command": command,
            "args": args.iter().map(|a| expand_home(a, home)).collect::<Vec<_>>(),
            "env": pairs,
        }),
        CatalogTransport::Url { url } => serde_json::json!({
            "type": "http",
            "url": url,
            "headers": pairs,
        }),
    };
    Ok(serde_json::json!({
        "name": unique_mcp_name(&entry.name, saved),
        "transport": transport,
    }))
}

/// The manual form's text for `entry` ("Edit details"): secrets as blank
/// `NAME=` / `Name: Bearer ` lines to fill in there.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct CatalogFormText {
    pub name: String,
    pub transport: McpTransportUi,
    pub command: String,
    pub args: String,
    pub env: String,
    pub url: String,
    pub headers: String,
}

pub(super) fn catalog_form_text(
    entry: &CatalogMcp,
    saved: &[SavedMcp],
    home: Option<&str>,
) -> CatalogFormText {
    let lines = |sep: &str| {
        entry
            .secrets
            .iter()
            .map(|s| format!("{}{sep}{}", s.name, s.prefix))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let mut out = CatalogFormText {
        name: unique_mcp_name(&entry.name, saved),
        transport: McpTransportUi::Command,
        command: String::new(),
        args: String::new(),
        env: String::new(),
        url: String::new(),
        headers: String::new(),
    };
    match &entry.transport {
        CatalogTransport::Command { command, args } => {
            out.command = command.clone();
            out.args = join_args(
                &args
                    .iter()
                    .map(|a| expand_home(a, home))
                    .collect::<Vec<_>>(),
            );
            out.env = lines("=");
        }
        CatalogTransport::Url { url } => {
            out.transport = McpTransportUi::Url;
            out.url = url.clone();
            out.headers = lines(": ");
        }
    }
    out
}

/// A product logo filling its tile, or the plug glyph.
fn mcp_tile_logo(source: impl Into<gpui::ImageSource>, tile: f32) -> AnyElement {
    let size = tile - 2.;
    div()
        .size(zpx(size))
        .flex_none()
        .rounded(if tile > 32. { r_lg() } else { r_md() })
        .overflow_hidden()
        .child(
            gpui::img(source)
                .size(zpx(size))
                .object_fit(gpui::ObjectFit::Cover),
        )
        .into_any_element()
}

fn mcp_tile_content(
    avatars: &HashMap<String, PathBuf>,
    owner: Option<&str>,
    icon: Option<&str>,
    tile: f32,
    t: Tokens,
) -> Option<AnyElement> {
    if let Some(path) = icon.and_then(mcp_logo_path) {
        return Some(mcp_tile_logo(path, tile));
    }
    if let Some(path) = owner.and_then(|o| avatars.get(o)).filter(|p| p.is_file()) {
        return Some(mcp_tile_logo(path.clone(), tile));
    }
    Some(
        Icon::Plug
            .el(zpx(tile * 0.5))
            .text_color(c(t.text_faint))
            .into_any_element(),
    )
}

fn home_dir() -> Option<String> {
    std::env::var("HOME").ok().filter(|h| !h.trim().is_empty())
}

impl KeelWindow {
    pub(in crate::view) fn open_mcp_page(&mut self, cx: &mut Context<Self>) {
        self.enter_main_page(crate::view::main_route::MainPage::Mcp);
        let mcp = &mut self.mcp;
        mcp.clear_detail();
        mcp.detail_nav_at = None;
        mcp.tab_nav_at = None;
        mcp.add_error = None;
        let zero = gpui::point(gpui::px(0.), gpui::px(0.));
        mcp.catalog_scroll.set_offset(zero);
        mcp.installed_scroll.set_offset(zero);
        self.load_mcp_servers(cx);
        self.load_mcp_catalog(false, cx);
        cx.notify();
    }

    pub(super) fn set_mcp_mode(&mut self, target: McpMode, cx: &mut Context<Self>) {
        self.set_mcp_mode_motion(target, false, cx);
    }

    fn set_mcp_mode_motion(&mut self, target: McpMode, animate: bool, cx: &mut Context<Self>) {
        if self.mcp.mode == target && !self.mcp.has_detail() {
            return;
        }
        if self.mcp.has_detail() {
            self.mcp.clear_detail();
            self.mcp.detail_nav_at = None;
        }
        self.clear_installed_mcp_overflow();
        self.mcp.mode = target;
        self.mcp.tab_nav_gen = self.mcp.tab_nav_gen.wrapping_add(1);
        self.mcp.tab_nav_forward = target == McpMode::Discover;
        self.mcp.tab_nav_at = animate.then(std::time::Instant::now);
        if target == McpMode::Discover {
            self.load_mcp_catalog(false, cx);
        } else {
            self.load_mcp_servers(cx);
        }
        cx.notify();
    }

    /// Stale-while-revalidate: paint the cache or bundled snapshot at once
    /// when nothing is shown yet, then refresh when stale (always on `force`).
    pub(in crate::view) fn load_mcp_catalog(&mut self, force: bool, cx: &mut Context<Self>) {
        if self.client.is_none() {
            return;
        }
        if !force && self.mcp.catalog.is_none() {
            self.load_mcp_catalog_request(false, true, cx);
        }
        self.mcp.catalog_refreshing = true;
        if force {
            self.mcp.catalog_warning = None;
        }
        cx.notify();
        self.load_mcp_catalog_request(force, false, cx);
    }

    fn load_mcp_catalog_request(&mut self, force: bool, cache_only: bool, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        self.mcp.catalog_gen += 1;
        let ticket = self.mcp.catalog_gen;
        cx.spawn(async move |this, cx| {
            let res = client
                .call(
                    "browse_mcp",
                    serde_json::json!({ "force": force, "cache_only": cache_only }),
                )
                .await;
            let _ = this.update(cx, |this, cx| {
                if !cache_only && this.mcp.catalog_gen != ticket {
                    return;
                }
                if !cache_only {
                    this.mcp.catalog_refreshing = false;
                }
                match res {
                    Ok(v) => {
                        let parsed = CatalogMcp::parse_list(&v);
                        this.mcp.catalog_warning = if force {
                            v["warning"].as_str().map(str::to_string)
                        } else {
                            None
                        };
                        let mut missing: Vec<String> = Vec::new();
                        for s in &parsed {
                            let (Some(owner), Some(repo)) = (&s.avatar_owner, &s.avatar_repo)
                            else {
                                continue;
                            };
                            if let Some(path) = &s.avatar_path {
                                this.mcp.avatars.insert(owner.clone(), PathBuf::from(path));
                            } else if !this.mcp.avatars.contains_key(owner)
                                && !missing.contains(repo)
                            {
                                missing.push(repo.clone());
                            }
                        }
                        if !missing.is_empty() && !this.mcp.avatars_fetching {
                            this.prefetch_mcp_avatars(missing, cx);
                        }
                        if let Some(open) = this.mcp.detail.as_mut()
                            && let Some(updated) = parsed.iter().find(|s| s.id == open.id)
                        {
                            *open = updated.clone();
                        }
                        this.mcp.catalog = Some(Ok(parsed));
                    }
                    Err(err) => {
                        if this.mcp.catalog.is_none() || force {
                            this.mcp.catalog = Some(Err(one_line(&err)));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn prefetch_mcp_avatars(&mut self, repos: Vec<String>, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        self.mcp.avatars_fetching = true;
        cx.spawn(async move |this, cx| {
            let res = client
                .call(
                    "prefetch_skill_avatars",
                    serde_json::json!({ "repos": repos }),
                )
                .await;
            let _ = this.update(cx, |this, cx| {
                this.mcp.avatars_fetching = false;
                if let Ok(v) = res
                    && let Some(map) = v["avatars"].as_object()
                {
                    for (owner, path) in map {
                        if let Some(p) = path.as_str() {
                            this.mcp.avatars.insert(owner.clone(), PathBuf::from(p));
                        }
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The search changed: replay the list settle from the top.
    pub(in crate::view) fn mcp_filter_changed(&mut self, cx: &mut Context<Self>) {
        self.mcp.filter_epoch = self.mcp.filter_epoch.wrapping_add(1);
        self.mcp.filter_at = Some(std::time::Instant::now());
        self.mcp
            .catalog_scroll
            .set_offset(gpui::point(gpui::px(0.), gpui::px(0.)));
        cx.notify();
    }

    fn clear_mcp_query(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        self.mcp_filter
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.mcp_filter_changed(cx);
    }

    /// Open a catalog server's detail with empty secret fields, the first
    /// focused when it still needs adding.
    fn open_mcp_detail(
        &mut self,
        entry: &CatalogMcp,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        let installed = catalog_match(entry, &self.mcp.saved).is_some();
        if self
            .mcp
            .add_error
            .as_ref()
            .is_some_and(|(id, _)| *id != entry.id)
        {
            self.mcp.add_error = None;
        }
        self.clear_installed_mcp_overflow();
        self.mcp.clear_detail();
        self.mcp.detail = Some(entry.clone());
        self.mcp.start_detail_nav(true, true);
        self.mcp
            .detail_scroll
            .set_offset(gpui::point(gpui::px(0.), gpui::px(0.)));
        for (ix, input) in self.mcp_secret_inputs.clone().into_iter().enumerate() {
            let placeholder = entry
                .secrets
                .get(ix)
                .map(|s| format!("Paste your {}", s.label().to_lowercase()))
                .unwrap_or_default();
            input.update(cx, |i, cx| {
                i.set_value("", window, cx);
                i.set_placeholder(placeholder, window, cx);
                if ix == 0 && !installed && !entry.secrets.is_empty() {
                    i.focus(window, cx);
                }
            });
        }
        cx.notify();
    }

    pub(in crate::view) fn dismiss_mcp_detail(&mut self, cx: &mut Context<Self>) {
        if self.mcp.detail.take().is_some() {
            self.mcp.start_detail_nav(false, true);
            cx.notify();
        }
    }

    /// Typing clears the last add error for the open server.
    pub(in crate::view) fn mcp_secret_changed(&mut self, cx: &mut Context<Self>) {
        let open = self.mcp.detail.as_ref().map(|d| d.id.clone());
        if self.mcp.add_error.as_ref().map(|(id, _)| id.clone()) == open && open.is_some() {
            self.mcp.add_error = None;
        }
        cx.notify();
    }

    pub(in crate::view) fn add_detail_mcp_server(
        &mut self,
        anyway: bool,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(entry) = self.mcp.detail.clone() {
            self.add_catalog_mcp(entry, anyway, window, cx);
        }
    }

    /// Test `entry` with the typed secrets, then save it with its tools.
    /// `anyway` skips the test (a first `npx` download can outlast it) and
    /// marks the server as having failed its last test.
    fn add_catalog_mcp(
        &mut self,
        entry: CatalogMcp,
        anyway: bool,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        if self.mcp.adding.is_some() || catalog_match(&entry, &self.mcp.saved).is_some() {
            return;
        }
        let in_detail = self.mcp.detail.as_ref().is_some_and(|d| d.id == entry.id);
        let values: Vec<String> = if in_detail {
            self.mcp_secret_inputs
                .iter()
                .map(|i| i.read(cx).value().to_string())
                .collect()
        } else {
            Vec::new()
        };
        let id = entry.id.clone();
        let params = match catalog_params(&entry, &values, &self.mcp.saved, home_dir().as_deref()) {
            Ok(params) => params,
            Err(why) => {
                self.mcp.add_error = Some((id, why));
                cx.notify();
                return;
            }
        };
        let Some(client) = self.client.clone() else {
            return;
        };
        self.mcp.adding = Some(McpAdd {
            id: id.clone(),
            phase: if anyway {
                McpAddPhase::Saving
            } else {
                McpAddPhase::Testing
            },
        });
        self.mcp.add_error = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let mut params = params;
            if !anyway {
                let probe = client.call("probe_mcp_server", params.clone()).await;
                let tools = match probe {
                    Ok(v) => v["tools"].clone(),
                    Err(err) => {
                        let _ = this.update_in(cx, |this, _, cx| {
                            this.mcp.adding = None;
                            this.mcp.add_error = Some((id.clone(), one_line(&err)));
                            cx.notify();
                        });
                        return;
                    }
                };
                params["tools"] = tools;
                let _ = this.update_in(cx, |this, _, cx| {
                    if let Some(add) = this.mcp.adding.as_mut() {
                        add.phase = McpAddPhase::Saving;
                    }
                    cx.notify();
                });
            }
            let res = client.call("set_mcp_server", params).await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.mcp.adding = None;
                match res {
                    Ok(v) => {
                        if let Some(saved) = SavedMcp::parse(&v["server"]) {
                            let saved_id = saved.id.clone();
                            this.mcp.failed.retain(|f| *f != saved_id);
                            if anyway {
                                this.mcp.failed.push(saved_id.clone());
                            }
                            match this.mcp.saved.iter_mut().find(|s| s.id == saved_id) {
                                Some(row) => *row = saved,
                                None => this.mcp.saved.push(saved),
                            }
                            this.switch_gen += 1;
                            this.mcp.landed = Some((saved_id, this.switch_gen));
                        }
                        for input in this.mcp_secret_inputs.clone() {
                            input.update(cx, |i, cx| i.set_value("", window, cx));
                        }
                        this.load_mcp_servers(cx);
                    }
                    Err(err) => this.mcp.add_error = Some((id.clone(), one_line(&err))),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// "Edit details": the manual form in Installed, filled in from `entry`.
    fn customize_catalog_mcp(
        &mut self,
        entry: &CatalogMcp,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        let form = catalog_form_text(entry, &self.mcp.saved, home_dir().as_deref());
        self.set_mcp_mode(McpMode::Installed, cx);
        self.open_mcp_form(CustomFormTarget::New, window, cx);
        self.mcp.transport = form.transport;
        self.mcp_name_input
            .update(cx, |i, cx| i.set_value(form.name, window, cx));
        self.mcp_command_input
            .update(cx, |i, cx| i.set_value(form.command, window, cx));
        self.mcp_args_input
            .update(cx, |i, cx| i.set_value(form.args, window, cx));
        self.mcp_env_input
            .update(cx, |i, cx| i.set_value(form.env, window, cx));
        self.mcp_url_input
            .update(cx, |i, cx| i.set_value(form.url, window, cx));
        self.mcp_headers_input
            .update(cx, |i, cx| i.set_value(form.headers, window, cx));
        self.mcp_inputs_changed(cx);
    }

    /// The manual "Add server" form, from either view.
    pub(super) fn open_manual_mcp_form(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        self.set_mcp_mode(McpMode::Installed, cx);
        self.open_mcp_form(CustomFormTarget::New, window, cx);
    }

    /// Only use catalog metadata that is already present; opening an
    /// installed detail never loads the catalog or contacts that server.
    pub(super) fn saved_mcp_catalog_entry(&self, server: &SavedMcp) -> Option<&CatalogMcp> {
        let Some(Ok(entries)) = &self.mcp.catalog else {
            return None;
        };
        entries
            .iter()
            .find(|entry| catalog_match(entry, std::slice::from_ref(server)).is_some())
    }

    /// A saved server's tile content: its catalog logo, else the plug.
    pub(super) fn saved_mcp_avatar(
        &self,
        server: &SavedMcp,
        tile: f32,
        t: Tokens,
    ) -> Option<AnyElement> {
        let entry = self.saved_mcp_catalog_entry(server);
        mcp_tile_content(
            &self.mcp.avatars,
            entry.and_then(|e| e.avatar_owner.as_deref()),
            entry.and_then(|e| e.icon.as_deref()),
            tile,
            t,
        )
    }

    fn recent_mcp(&self, at: Option<std::time::Instant>, window: std::time::Duration) -> bool {
        !self.reduced() && at.is_some_and(|at| at.elapsed() < window)
    }

    pub(in crate::view) fn render_mcp_page(
        &mut self,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_catalog_detail = self.mcp.detail.is_some();
        let page = if let Some(entry) = self.mcp.detail.clone() {
            self.render_mcp_detail(entry, t, cx)
        } else {
            self.render_mcp_body(t, cx)
        };
        let max_width = if is_catalog_detail {
            780.
        } else {
            crate::view::main_route::WORKSPACE_MAX_WIDTH
        };
        let animated = crate::motion::detail_navigation(
            page,
            ElementId::Name(format!("mcp-nav-{}", self.mcp.detail_nav_gen).into()),
            self.mcp.detail_nav_forward,
            self.mcp.detail_nav_at,
            self.reduced(),
        );
        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .bg(c(t.window))
            .flex()
            .flex_col()
            .items_center()
            .child(
                div()
                    .w_full()
                    .max_w(zpx(max_width))
                    .flex_1()
                    .min_h_0()
                    .px(crate::view::main_route::workspace_gutter())
                    .pt(crate::view::main_route::workspace_header_top())
                    .pb(zpx(24.))
                    .flex()
                    .flex_col()
                    .child(animated),
            )
            .into_any_element()
    }

    fn render_mcp_body(&mut self, t: Tokens, cx: &mut Context<Self>) -> gpui::Div {
        let top = self.render_mcp_top_bar(t, cx);
        let content = div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .gap(zpx(12.));
        let tab_content = match self.mcp.mode {
            McpMode::Discover => self.render_mcp_discover(content, t, cx),
            McpMode::Installed => self.render_mcp_installed(content, t, cx),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(zpx(16.))
            .child(top)
            .child(crate::motion::tab_transition(
                tab_content,
                ElementId::Name(format!("mcp-tab-body-{}", self.mcp.tab_nav_gen).into()),
                self.mcp.tab_nav_forward,
                self.mcp.tab_nav_at,
                self.reduced(),
            ))
    }

    fn render_mcp_top_bar(&mut self, t: Tokens, cx: &mut Context<Self>) -> gpui::Div {
        let mode = self.mcp.mode;
        let installed_count = Some(self.mcp.saved.len() + super::mcp::BUILTIN_MCP_COUNT);
        let catalog_count = match &self.mcp.catalog {
            Some(Ok(rows)) => Some(rows.len()),
            _ => None,
        };
        let right_action: AnyElement = match mode {
            McpMode::Installed => div().into_any_element(),
            McpMode::Discover => {
                let refreshing = self.mcp.catalog_refreshing;
                icon_button("mcp-catalog-refresh", Icon::Reload, t)
                    .when(refreshing, |d| d.opacity(0.45))
                    .keel_tooltip(move |_, cx| {
                        cx.new(|_| {
                            crate::view::tooltip::Tip::new(
                                if refreshing {
                                    "Refreshing…"
                                } else {
                                    "Refresh catalog"
                                },
                                t,
                            )
                        })
                        .into()
                    })
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        if !this.mcp.catalog_refreshing {
                            this.load_mcp_catalog(true, cx);
                        }
                    }))
                    .into_any_element()
            }
        };
        let make_tab = |id: &'static str, label: &'static str, count, target: McpMode| {
            view_tab(id, label, count, mode == target, t).on_click(cx.listener(
                move |this, event: &ClickEvent, _, cx| {
                    this.set_mcp_mode_motion(target, !event.is_keyboard(), cx);
                },
            ))
        };
        let active_tab_id = match mode {
            McpMode::Installed => "mcp-tab-installed",
            McpMode::Discover => "mcp-tab-discover",
        };
        let tabs = view_tabs(
            "mcp-tab-underline",
            active_tab_id,
            [
                make_tab(
                    "mcp-tab-installed",
                    "Installed",
                    installed_count,
                    McpMode::Installed,
                ),
                make_tab(
                    "mcp-tab-discover",
                    "Discover",
                    catalog_count,
                    McpMode::Discover,
                ),
            ],
            t,
        );
        page_header(
            "MCP",
            "Built-in tools and external Model Context Protocol servers.",
            tabs,
            right_action,
            t,
        )
    }

    /// A catalog row's or card's trailing control: Installed, the add's
    /// phase, or Add (one click without secrets; else the detail opens).
    fn mcp_catalog_action(
        &self,
        entry: &CatalogMcp,
        key: &str,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if catalog_match(entry, &self.mcp.saved).is_some() {
            return installed_badge(t).into_any_element();
        }
        if let Some(add) = self.mcp.adding.as_ref().filter(|a| a.id == entry.id) {
            let label = match add.phase {
                McpAddPhase::Testing => "Testing…",
                McpAddPhase::Saving => "Adding…",
            };
            return button(
                format!("mcp-{key}-adding-{}", entry.id),
                label,
                ButtonKind::Secondary,
                false,
                t,
            )
            .into_any_element();
        }
        let weak = cx.entity().downgrade();
        let entry = entry.clone();
        button(
            format!("mcp-{key}-add-{}", entry.id),
            "Add",
            ButtonKind::Secondary,
            self.mcp.adding.is_none(),
            t,
        )
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            let entry = entry.clone();
            let _ = weak.update(cx, |this, cx| {
                if entry.secrets.is_empty() {
                    this.add_catalog_mcp(entry, false, window, cx);
                } else {
                    this.open_mcp_detail(&entry, window, cx);
                }
            });
        })
        .into_any_element()
    }

    fn render_mcp_discover(
        &mut self,
        mut body: gpui::Div,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        if let Some(warning) = self.mcp.catalog_warning.clone() {
            body = body.child(
                div()
                    .t_small()
                    .text_color(c(t.text_muted))
                    .child(format!("Showing the saved catalog ({warning})")),
            );
        }
        let entries = match self.mcp.catalog.clone() {
            None => return body.child(centered_note("Loading catalog…", t)),
            Some(Err(err)) => {
                return body.child(error_block("Couldn't load the MCP catalog.", err, t).child(
                    button("mcp-catalog-retry", "Retry", ButtonKind::Secondary, true, t).on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| this.load_mcp_catalog(true, cx)),
                    ),
                ));
            }
            Some(Ok(entries)) => entries,
        };

        let query = self.mcp_filter.read(cx).value().to_string();
        let needle = query.trim().to_lowercase();
        let clear = (!needle.is_empty()).then(|| {
            search_clear_button("mcp-search-clear-btn", t).on_click(
                cx.listener(|this, _: &ClickEvent, window, cx| this.clear_mcp_query(window, cx)),
            )
        });
        body =
            body.child(search_pill(self.mcp_filter.clone().into_any_element(), clear, t).w_full());

        let matched: Vec<CatalogMcp> = entries.into_iter().filter(|e| e.hit(&needle)).collect();
        if matched.is_empty() {
            return body.child(empty_state(
                Icon::Search,
                "No matching servers",
                Some("Try another search, or add your own from Installed."),
                Some(
                    button(
                        "mcp-discover-clear",
                        "Clear search",
                        ButtonKind::Secondary,
                        true,
                        t,
                    )
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.clear_mcp_query(window, cx)
                    }))
                    .into_any_element(),
                ),
                t,
            ));
        }

        let mut sections = div().flex().flex_col().gap(zpx(24.)).pb(zpx(24.));
        let show_featured = needle.is_empty();
        if show_featured {
            let cards: Vec<AnyElement> = matched
                .iter()
                .filter(|e| e.featured)
                .map(|e| {
                    self.render_mcp_featured_card(e, "featured", t, cx)
                        .into_any_element()
                })
                .collect();
            if !cards.is_empty() {
                sections = sections.child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .child(section_label("Featured", t))
                        .child(compact_grid_3col(cards)),
                );
            }
        }

        let mut groups: Vec<(String, Vec<&CatalogMcp>)> = Vec::new();
        for entry in &matched {
            if show_featured && entry.featured {
                continue;
            }
            let name = if entry.category.is_empty() {
                "More".to_string()
            } else {
                entry.category.clone()
            };
            match groups.iter_mut().find(|(g, _)| *g == name) {
                Some((_, items)) => items.push(entry),
                None => groups.push((name, vec![entry])),
            }
        }
        let rank = |name: &str| {
            CATEGORY_ORDER
                .iter()
                .position(|c| *c == name)
                .unwrap_or(CATEGORY_ORDER.len())
        };
        groups.sort_by(|a, b| rank(&a.0).cmp(&rank(&b.0)).then(a.0.cmp(&b.0)));
        for (name, items) in groups {
            let cards: Vec<AnyElement> = items
                .into_iter()
                .map(|e| {
                    self.render_mcp_featured_card(e, "grid", t, cx)
                        .into_any_element()
                })
                .collect();
            sections = sections.child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .child(section_label(&name, t))
                    .child(compact_grid_3col(cards)),
            );
        }

        let filter_epoch = self.mcp.filter_epoch as usize;
        let settle = crate::motion::BASE + std::time::Duration::from_millis(20);
        let filter_anim = self.recent_mcp(self.mcp.filter_at, settle);
        body.child(
            div()
                .id("mcp-catalog-scroll")
                .track_scroll(&self.mcp.catalog_scroll)
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_y_scroll()
                .with_animation(
                    ("mcp-catalog-filter-list", filter_epoch),
                    gpui::Animation::new(crate::motion::BASE)
                        .with_easing(crate::motion::ease_out_strong),
                    move |el, delta| {
                        // Results settle with a fade only: typing is frequent.
                        if filter_anim {
                            el.opacity(0.6 + 0.4 * delta)
                        } else {
                            el
                        }
                    },
                )
                .child(sections),
        )
    }

    #[allow(dead_code)]
    fn render_mcp_catalog_row(
        &self,
        entry: &CatalogMcp,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let installed = catalog_match(entry, &self.mcp.saved).is_some();
        let failed = self
            .mcp
            .add_error
            .as_ref()
            .is_some_and(|(id, _)| *id == entry.id);
        let trailing = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(zpx(8.))
            .when(failed, |d| {
                d.child(div().t_caption().text_color(c(t.danger)).child("Failed"))
            })
            .child(self.mcp_catalog_action(entry, "row", t, cx));
        let weak = cx.entity().downgrade();
        let open = entry.clone();
        skill_list_row(
            format!("mcp-catalog-row-{}", entry.id),
            mcp_tile_content(
                &self.mcp.avatars,
                entry.avatar_owner.as_deref(),
                entry.icon.as_deref(),
                28.,
                t,
            ),
            entry.name.clone(),
            String::new(),
            entry.author.clone(),
            entry.description.clone(),
            false,
            installed,
            trailing.into_any_element(),
            t,
        )
        .on_click(move |_, window, cx| {
            let _ = weak.update(cx, |this, cx| this.open_mcp_detail(&open, window, cx));
        })
    }

    fn render_mcp_featured_card(
        &self,
        entry: &CatalogMcp,
        prefix: &'static str,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let weak = cx.entity().downgrade();
        let open = entry.clone();
        let top = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(zpx(10.))
            .child(icon_tile(
                mcp_tile_content(
                    &self.mcp.avatars,
                    entry.avatar_owner.as_deref(),
                    entry.icon.as_deref(),
                    26.,
                    t,
                ),
                26.,
                t,
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .t_body()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(c(t.text))
                            .child(entry.name.clone()),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .t_caption()
                            .text_color(c(t.text_faint))
                            .child(entry.author.clone()),
                    ),
            );
        let footer = div()
            .h(zpx(26.))
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(zpx(8.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .overflow_hidden()
                    .child(cmd_badge(entry.runner_badge(), t)),
            )
            .child(
                div()
                    .flex_none()
                    .child(self.mcp_catalog_action(entry, prefix, t, cx)),
            );
        div()
            .id(ElementId::Name(format!("mcp-{prefix}-{}", entry.id).into()))
            .w_full()
            .h(zpx(TRENDING_CARD_H))
            .p(zpx(14.))
            .flex()
            .flex_col()
            .gap(zpx(8.))
            .rounded(r_lg())
            .bg(c(t.surface))
            .border_1()
            .border_color(c(t.border))
            .overflow_hidden()
            .cursor_pointer()
            .hover_fade(c(t.hover), None)
            .child(top)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .t_small()
                    .line_clamp(2)
                    .text_color(c(t.text_muted))
                    .child(entry.description.clone()),
            )
            .child(footer)
            .on_click(move |_, window, cx| {
                let _ = weak.update(cx, |this, cx| this.open_mcp_detail(&open, window, cx));
            })
    }

    fn render_mcp_detail(
        &mut self,
        entry: CatalogMcp,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let reduced = self.reduced();
        let saved = catalog_match(&entry, &self.mcp.saved).cloned();
        let adding = self
            .mcp
            .adding
            .as_ref()
            .filter(|a| a.id == entry.id)
            .cloned();
        let error = self
            .mcp
            .add_error
            .as_ref()
            .filter(|(id, _)| *id == entry.id)
            .map(|(_, e)| e.clone());

        let mut actions = div().flex().flex_row().items_center().gap(zpx(8.));
        if !entry.source_url.is_empty() {
            let url = entry.source_url.clone();
            actions = actions.child(
                tip_icon_button("mcp-detail-source", Icon::External, "View source", t)
                    .on_click(move |_, _, _| open_browser_url(&url)),
            );
        }
        if saved.is_some() {
            actions = actions.child(installed_badge(t));
        }
        let nav_bar = detail_nav_bar(
            back_button("mcp-detail-back", "Discover", t)
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.dismiss_mcp_detail(cx))),
            actions,
        );

        let header = render_detail_header(
            &entry.name,
            mcp_tile_content(
                &self.mcp.avatars,
                entry.avatar_owner.as_deref(),
                entry.icon.as_deref(),
                40.,
                t,
            ),
            &entry.author,
            "",
            std::slice::from_ref(&entry.category),
            Some(match &saved {
                Some(s) if s.enabled => ("Installed", true),
                Some(_) => ("Installed, off", false),
                None => ("Not added", false),
            }),
            Some(entry.description.clone()),
            None,
            t,
        );

        let setup = match &saved {
            Some(server) => self.render_mcp_detail_installed(server, t, cx),
            None => self.render_mcp_detail_setup(&entry, adding, error, reduced, t, cx),
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(zpx(8.))
            .child(nav_bar)
            .child(
                div()
                    .id("mcp-detail-scroll")
                    .track_scroll(&self.mcp.detail_scroll)
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .pt(zpx(16.))
                    .pb(zpx(24.))
                    .pr(zpx(4.))
                    .flex()
                    .flex_col()
                    .gap(zpx(20.))
                    .child(header)
                    .child(setup),
            )
    }

    /// How it connects, one masked field per secret, then Add (test, then
    /// save), the error with "Add anyway", and "Edit details".
    fn render_mcp_detail_setup(
        &self,
        entry: &CatalogMcp,
        adding: Option<McpAdd>,
        error: Option<String>,
        reduced: bool,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let busy = adding.is_some();
        let other_busy = self.mcp.adding.is_some() && !busy;
        let mut card = detail_card(t).child(connection_line(entry, t));

        for (ix, spec) in entry.secrets.iter().enumerate() {
            let Some(input) = self.mcp_secret_inputs.get(ix) else {
                break;
            };
            let help = (!spec.help_url.is_empty()).then(|| {
                let url = spec.help_url.clone();
                div()
                    .id(ElementId::Name(format!("mcp-secret-help-{ix}").into()))
                    .flex_none()
                    .px(zpx(4.))
                    .rounded(r_md())
                    .cursor_pointer()
                    .t_caption()
                    .text_color(c(t.text_muted))
                    .hover(|s| s.text_color(c(t.text)))
                    .hover_fade(c(t.hover), None)
                    .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(4.))
                    .child("Get one")
                    .child(Icon::External.el(zpx(10.)))
                    .on_click(move |_, _, _| open_browser_url(&url))
            });
            card = card.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(zpx(4.))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(zpx(6.))
                            .child(
                                div()
                                    .t_small()
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(c(t.text))
                                    .child(spec.label().to_string()),
                            )
                            .child(
                                div()
                                    .font_family(MONO)
                                    .t_caption()
                                    .text_color(c(t.text_faint))
                                    .child(spec.name.clone()),
                            )
                            .child(div().flex_1())
                            .children(help),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(zpx(INPUT_H))
                            .px(zpx(8.))
                            .rounded(r_md())
                            .border_1()
                            .border_color(c(if error.is_some() { t.danger } else { t.border }))
                            .flex()
                            .items_center()
                            .font_family(MONO)
                            .t_small()
                            .child(div().flex_1().min_w_0().child(input.clone())),
                    )
                    .when(!spec.description.is_empty(), |d| {
                        d.child(
                            div()
                                .t_caption()
                                .text_color(c(t.text_muted))
                                .child(spec.description.clone()),
                        )
                    }),
            );
        }

        let add_label = match adding.as_ref().map(|a| a.phase) {
            Some(McpAddPhase::Testing) => "Testing…",
            Some(McpAddPhase::Saving) => "Adding…",
            None => "Add",
        };
        let can_add = !busy && !other_busy;
        let add_btn = button("mcp-detail-add", add_label, ButtonKind::Primary, can_add, t).when(
            can_add,
            |b| {
                b.on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.add_detail_mcp_server(false, window, cx)
                }))
            },
        );
        let custom_entry = entry.clone();
        let edit_btn = button(
            "mcp-detail-customize",
            "Edit details",
            ButtonKind::Ghost,
            !busy,
            t,
        )
        .when(!busy, |b| {
            b.on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.customize_catalog_mcp(&custom_entry, window, cx)
            }))
        });
        let anyway = error.as_ref().filter(|_| !busy).map(|_| {
            button(
                "mcp-detail-add-anyway",
                "Add anyway",
                ButtonKind::Secondary,
                true,
                t,
            )
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.add_detail_mcp_server(true, window, cx)
            }))
        });
        card = card.child(
            div()
                .pt(zpx(4.))
                .flex()
                .flex_row()
                .items_center()
                .gap(zpx(8.))
                .child(add_btn)
                .children(anyway)
                .child(div().flex_1())
                .child(edit_btn),
        );

        let status: Option<AnyElement> = if let Some(add) = &adding {
            Some(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(6.))
                    .t_small()
                    .text_color(c(t.text_muted))
                    .child(crate::motion::spin(
                        Icon::Spinner.el(zpx(12.)).text_color(c(t.text_faint)),
                        ElementId::Name("mcp-detail-spin".into()),
                        reduced,
                    ))
                    .child(match add.phase {
                        McpAddPhase::Testing => "Starting the server and listing its tools",
                        McpAddPhase::Saving => "Saving",
                    })
                    .into_any_element(),
            )
        } else {
            error.map(|why| {
                crate::motion::appear(
                    div()
                        .flex()
                        .flex_row()
                        .items_start()
                        .gap(zpx(6.))
                        .t_small()
                        .text_color(c(t.danger))
                        .child(div().pt(zpx(2.)).child(Icon::Alert.el(zpx(12.))))
                        .child(div().flex_1().min_w_0().child(why)),
                    ElementId::Name(format!("mcp-detail-error-{}", self.switch_gen).into()),
                    crate::motion::FAST,
                    2.,
                    reduced,
                )
                .into_any_element()
            })
        };
        card.children(status)
    }

    /// Already added: its tools (from the last test), and the way to manage it.
    fn render_mcp_detail_installed(
        &self,
        server: &SavedMcp,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let reduced = self.reduced();
        let landed = self
            .mcp
            .landed
            .as_ref()
            .filter(|(id, _)| *id == server.id)
            .map(|(_, n)| *n);
        let tools = server.tools.clone().unwrap_or_default();
        let (shown, more) = chip_split(&tools, TOOL_CHIPS);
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
        let summary = match server.tools.as_ref().map(Vec::len) {
            _ if self.mcp.failed.contains(&server.id) => {
                "Added without a passing test. Edit it in Installed to test again.".to_string()
            }
            Some(0) => "Connected; the server lists no tools.".to_string(),
            Some(1) => "Connected with 1 tool. It loads in new chats.".to_string(),
            Some(n) => format!("Connected with {n} tools. They load in new chats."),
            None => "Added. Its tools load in new chats.".to_string(),
        };
        let body = div()
            .flex()
            .flex_col()
            .gap(zpx(10.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(6.))
                    .t_small()
                    .text_color(c(t.text_muted))
                    .child(Icon::Check.el(zpx(12.)).text_color(c(t.success)))
                    .child(summary),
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
            })
            .child(
                div().flex().flex_row().child(
                    button(
                        "mcp-detail-manage",
                        "Manage in Installed",
                        ButtonKind::Secondary,
                        true,
                        t,
                    )
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.set_mcp_mode(McpMode::Installed, cx)
                    })),
                ),
            );
        let body: AnyElement = match landed {
            // The add just finished: the result settles in once.
            Some(n) => crate::motion::appear(
                body,
                ElementId::Name(format!("mcp-detail-landed-{n}").into()),
                crate::motion::BASE,
                4.,
                reduced,
            )
            .into_any_element(),
            None => body.into_any_element(),
        };
        detail_card(t).child(body)
    }
}

/// The detail's surface card, like the header above it.
fn detail_card(t: Tokens) -> gpui::Div {
    div()
        .w_full()
        .p(zpx(20.))
        .flex()
        .flex_col()
        .gap(zpx(14.))
        .rounded(r_lg())
        .bg(c(t.surface))
        .border_1()
        .border_color(c(t.border))
}

/// "Runs on this Mac" with the command, or "Connects to" with the URL.
fn connection_line(entry: &CatalogMcp, t: Tokens) -> gpui::Div {
    let (icon, lead) = match entry.transport {
        CatalogTransport::Command { .. } => (Icon::Terminal, "Runs on this Mac"),
        CatalogTransport::Url { .. } => (Icon::Globe, "Connects to"),
    };
    div()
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
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(c(t.text))
                .child(icon.el(zpx(13.)).text_color(c(t.text_muted)))
                .child(lead),
        )
        .child(
            div()
                .px(zpx(8.))
                .py(zpx(6.))
                .rounded(r_md())
                .bg(c(t.code))
                .border_1()
                .border_color(c(t.border))
                .when(matches!(entry.transport, CatalogTransport::Command { .. }), |d| {
                    d.font_family(MONO)
                })
                .t_caption()
                .text_color(c(t.text_muted))
                .child(entry.target_line()),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved(
        id: &str,
        name: &str,
        transport: McpTransportUi,
        target: &str,
        args: &[&str],
    ) -> SavedMcp {
        SavedMcp {
            id: id.into(),
            name: name.into(),
            transport,
            command: if transport == McpTransportUi::Command {
                target.into()
            } else {
                String::new()
            },
            args: args.iter().map(|a| a.to_string()).collect(),
            env: Vec::new(),
            url: if transport == McpTransportUi::Url {
                target.into()
            } else {
                String::new()
            },
            headers: Vec::new(),
            enabled: true,
            tools: None,
        }
    }

    #[test]
    fn duplicate_catalog_names_leave_room_for_a_suffix_at_the_install_limit() {
        let name = "Ö".repeat(keel_proto::mcp::MCP_SERVER_NAME_MAX);
        let installed = [saved(
            "existing",
            &name.to_lowercase(),
            McpTransportUi::Command,
            "test",
            &[],
        )];
        let new_name = unique_mcp_name(&name, &installed);
        assert!(new_name.ends_with(" 2"));
        assert_eq!(
            new_name.chars().count(),
            keel_proto::mcp::MCP_SERVER_NAME_MAX
        );
        assert_eq!(unique_mcp_name(" New name ", &installed), "New name");
    }

    fn catalog() -> Vec<CatalogMcp> {
        CatalogMcp::parse_list(&serde_json::json!({ "servers": [
            { "id": "playwright", "name": "Playwright", "author": "Microsoft",
              "description": "Browser", "category": "Browser", "featured": true,
              "avatar_repo": "microsoft/_", "avatar_path": null,
              "transport": { "type": "stdio", "command": "npx", "args": ["-y", "@playwright/mcp@latest"] } },
            { "id": "github", "name": "GitHub", "description": "Repos",
              "transport": { "type": "http", "url": "https://api.githubcopilot.com/mcp/",
                "headers_required": [{ "name": "Authorization", "prefix": "Bearer ",
                  "label": "Personal access token", "description": "A PAT" }] } },
            { "id": "notion", "name": "Notion", "description": "Notes",
              "transport": { "type": "stdio", "command": "npx", "args": ["-y", "@notionhq/notion-mcp-server"],
                "env_required": [{ "name": "NOTION_TOKEN", "label": "Integration token" }] } },
            { "id": "filesystem", "name": "Filesystem", "description": "Files",
              "transport": { "type": "stdio", "command": "npx", "args": ["-y", "@modelcontextprotocol/server-filesystem", "~"] } },
            { "id": "", "name": "No id", "transport": { "type": "http", "url": "https://x" } },
            { "id": "pigeon", "name": "Pigeon", "transport": { "type": "carrier" } },
            { "id": "many", "name": "Many", "transport": { "type": "stdio", "command": "x",
              "env_required": [{"name":"A"},{"name":"B"},{"name":"C"},{"name":"D"}] } }
        ]}))
    }

    fn entry(id: &str) -> CatalogMcp {
        catalog().into_iter().find(|e| e.id == id).unwrap()
    }

    #[test]
    fn catalog_rows_parse_and_skip_what_the_form_cant_add() {
        let ids: Vec<_> = catalog().into_iter().map(|e| e.id).collect();
        assert_eq!(ids, ["playwright", "github", "notion", "filesystem"]);
        let pw = entry("playwright");
        assert_eq!(pw.avatar_owner.as_deref(), Some("microsoft"));
        assert_eq!(pw.icon, None);
        // A known bundled slug is kept; anything else is dropped.
        let with_icon = CatalogMcp::parse(&serde_json::json!({
            "id": "tavily", "name": "Tavily", "description": "Search",
            "icon": "tavily",
            "transport": { "type": "stdio", "command": "npx", "args": ["-y", "tavily-mcp"] }
        }))
        .unwrap();
        assert_eq!(with_icon.icon.as_deref(), Some("tavily"));
        let unknown = CatalogMcp::parse(&serde_json::json!({
            "id": "x", "name": "X", "description": "X",
            "icon": "not-a-logo",
            "transport": { "type": "stdio", "command": "npx" }
        }))
        .unwrap();
        assert_eq!(unknown.icon, None);
        assert_eq!(pw.target_line(), "npx -y @playwright/mcp@latest");
        assert_eq!(pw.runner_badge(), "npx");
        assert_eq!(entry("github").runner_badge(), "Remote");
        assert_eq!(entry("github").secrets[0].prefix, "Bearer ");
        assert!(pw.hit("browser") && pw.hit("micro") && !pw.hit("notion"));
    }

    #[test]
    fn packages_match_however_they_are_launched() {
        let a = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(
            package_key("npx", &a(&["-y", "@playwright/mcp@latest"])),
            "@playwright/mcp"
        );
        assert_eq!(
            package_key("/opt/homebrew/bin/npx", &a(&["@Playwright/MCP"])),
            "@playwright/mcp"
        );
        assert_eq!(
            package_key("pnpm", &a(&["dlx", "@playwright/mcp@0.0.40"])),
            "@playwright/mcp"
        );
        assert_eq!(
            package_key("uvx", &a(&["mcp-server-git"])),
            "mcp-server-git"
        );
        assert_eq!(
            package_key("chrome-devtools-mcp@latest", &[]),
            "chrome-devtools-mcp@latest"
        );
        assert_eq!(package_key("node", &a(&["server.js"])), "node server.js");
        assert_eq!(
            normalize_url("HTTPS://Mcp.DeepWiki.com/mcp/?x=1"),
            "https://mcp.deepwiki.com/mcp"
        );
        assert_eq!(
            normalize_url("https://api.githubcopilot.com/mcp/"),
            "https://api.githubcopilot.com/mcp"
        );
    }

    #[test]
    fn a_catalog_server_is_installed_by_id_package_or_url() {
        let none: Vec<SavedMcp> = Vec::new();
        assert!(catalog_match(&entry("playwright"), &none).is_none());

        let by_package = [saved(
            "browser",
            "My browser",
            McpTransportUi::Command,
            "pnpm",
            &["dlx", "@playwright/mcp"],
        )];
        assert_eq!(
            catalog_match(&entry("playwright"), &by_package).map(|s| s.id.as_str()),
            Some("browser")
        );

        let by_url = [saved(
            "gh",
            "Work GitHub",
            McpTransportUi::Url,
            "https://API.githubcopilot.com/mcp",
            &[],
        )];
        assert_eq!(
            catalog_match(&entry("github"), &by_url).map(|s| s.id.as_str()),
            Some("gh")
        );

        let by_id = [saved(
            "notion",
            "Notion",
            McpTransportUi::Command,
            "docker",
            &["run", "notion"],
        )];
        assert!(catalog_match(&entry("notion"), &by_id).is_some());

        // Same command, other package; a URL server never matches a command one.
        let other = [
            saved(
                "mem",
                "Memory",
                McpTransportUi::Command,
                "npx",
                &["-y", "@modelcontextprotocol/server-memory"],
            ),
            saved(
                "pw-url",
                "PW",
                McpTransportUi::Url,
                "https://example.com/mcp",
                &[],
            ),
        ];
        assert!(catalog_match(&entry("playwright"), &other).is_none());
    }

    #[test]
    fn catalog_params_fill_secrets_prefixes_and_paths_without_echoing_values() {
        let gh = entry("github");
        let err = catalog_params(&gh, &[" ".into()], &[], None).unwrap_err();
        assert_eq!(err, "Enter the personal access token");

        let p = catalog_params(&gh, &["ghp_secret".into()], &[], None).unwrap();
        assert_eq!(p["name"], "GitHub");
        assert_eq!(p["transport"]["type"], "http");
        assert_eq!(p["transport"]["url"], "https://api.githubcopilot.com/mcp/");
        assert_eq!(
            p["transport"]["headers"]["Authorization"],
            "Bearer ghp_secret"
        );
        let pasted = catalog_params(&gh, &["bearer ghp_secret".into()], &[], None).unwrap();
        assert_eq!(
            pasted["transport"]["headers"]["Authorization"],
            "bearer ghp_secret"
        );

        let taken = [saved("x", "github", McpTransportUi::Command, "gh-mcp", &[])];
        let p = catalog_params(&entry("notion"), &["ntn_1".into()], &taken, None).unwrap();
        assert_eq!(p["transport"]["env"]["NOTION_TOKEN"], "ntn_1");
        assert_eq!(
            p["transport"]["args"],
            serde_json::json!(["-y", "@notionhq/notion-mcp-server"])
        );
        let p = catalog_params(&gh, &["t".into()], &taken, None).unwrap();
        assert_eq!(p["name"], "GitHub 2");

        let p = catalog_params(&entry("filesystem"), &[], &[], Some("/Users/me")).unwrap();
        assert_eq!(p["transport"]["args"][2], "/Users/me");
        assert_eq!(p["transport"]["env"], serde_json::json!({}));
        assert_eq!(expand_home("~/code", Some("/Users/me/")), "/Users/me/code");
        assert_eq!(expand_home("~other", Some("/Users/me")), "~other");
    }

    #[test]
    fn edit_details_prefills_the_manual_form_with_blank_secrets() {
        let f = catalog_form_text(&entry("notion"), &[], None);
        assert_eq!(f.transport, McpTransportUi::Command);
        assert_eq!(
            (f.command.as_str(), f.args.as_str()),
            ("npx", "-y @notionhq/notion-mcp-server")
        );
        assert_eq!(f.env, "NOTION_TOKEN=");
        let f = catalog_form_text(&entry("github"), &[], None);
        assert_eq!(f.transport, McpTransportUi::Url);
        assert_eq!(f.headers, "Authorization: Bearer ");
        assert_eq!(f.url, "https://api.githubcopilot.com/mcp/");
        let f = catalog_form_text(&entry("filesystem"), &[], Some("/Users/me dir"));
        assert_eq!(
            f.args,
            "-y @modelcontextprotocol/server-filesystem '/Users/me dir'"
        );
    }
}

/// Debug builds only: `dev_control` hooks for the MCP page.
impl KeelWindow {
    pub(in crate::view) fn dev_mcp_page(
        &mut self,
        arg: &str,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> String {
        let (sub, rest) = arg.split_once(' ').unwrap_or((arg, ""));
        match sub {
            "" => self.open_mcp_page(cx),
            "discover" => self.set_mcp_mode(McpMode::Discover, cx),
            "installed" => self.set_mcp_mode(McpMode::Installed, cx),
            "list" => {
                let ids: Vec<String> = match &self.mcp.catalog {
                    Some(Ok(list)) => list
                        .iter()
                        .map(|e| format!("{}|{}", e.id, e.name))
                        .collect(),
                    _ => vec![],
                };
                return serde_json::json!(ids).to_string();
            }
            "scroll" => {
                let y: f32 = rest.parse().unwrap_or(0.);
                self.mcp
                    .catalog_scroll
                    .set_offset(gpui::point(gpui::px(0.), gpui::px(y)));
                cx.notify();
            }
            "search" => {
                let q = rest.to_string();
                self.mcp_filter
                    .update(cx, |s, cx| s.set_value(&q, window, cx));
                self.mcp_filter_changed(cx);
            }
            "detail" => {
                let entry = match &self.mcp.catalog {
                    Some(Ok(list)) => list.iter().find(|e| e.id == rest).cloned(),
                    _ => None,
                };
                let Some(entry) = entry else {
                    return "error: no catalog entry".into();
                };
                self.open_mcp_detail(&entry, window, cx);
            }
            "back" => {
                if !self.dismiss_installed_mcp_detail(true, window, cx) {
                    self.mcp.clear_detail();
                    cx.notify();
                }
            }
            _ => return format!("error: unknown mcp_page {sub:?}"),
        }
        "ok".into()
    }
}
