//! Settings (⌘,): split-pane master-detail layout with an animated category
//! rail on the left and focused, card-grouped controls on the right.

pub(super) mod accounts;
use super::controls;
use crate::view::tooltip::TooltipExt;
mod general;
mod integrations;
mod memory;
mod notifications;
mod permissions;
mod shortcuts;

use gpui::{
    AnimationExt, AnyElement, ClickEvent, Context, ElementId, IntoElement, SpringAnimation, div,
    prelude::*,
};
use keel_theme::Tokens;

use super::KeelWindow;
use crate::hover_fade::{HoverFadeExt, hover_nav_icon, hover_nudge};
use crate::icons::Icon;
use crate::style::{HEADER_H, KeelStyled, NAV_ITEM_H, c, r_md, zpx};

pub(super) use controls::{
    ButtonKind, button, icon_button, reveal_in_finder, section_header, setting_row_info,
    settings_list, toggle,
};

const RAIL_WIDTH: f32 = 196.0;
const ITEM_GAP: f32 = 2.0;
const GROUP_GAP: f32 = 12.0;
/// First nav item's center lines up with the header title's center.
const RAIL_PAD_TOP: f32 = (HEADER_H - NAV_ITEM_H) / 2.0;

/// Top-level category in the split-pane Settings rail.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum SettingsTab {
    #[default]
    General,
    Notifications,
    Shortcuts,
    Accounts,
    Permissions,
    // Retained for the debug socket, not shown in the Settings rail.
    Memory,
    Integrations,
}

const SETTINGS_NAV_GROUPS: [&[SettingsTab]; 2] = [
    &[
        SettingsTab::General,
        SettingsTab::Notifications,
        SettingsTab::Shortcuts,
    ],
    &[SettingsTab::Accounts, SettingsTab::Permissions],
];

impl SettingsTab {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Notifications => "Notifications",
            Self::Shortcuts => "Shortcuts",
            Self::Accounts => "Accounts",
            Self::Permissions => "Permissions",
            Self::Memory => "Memory",
            Self::Integrations => "Integrations",
        }
    }

    pub(super) fn icon(self) -> Icon {
        match self {
            Self::General => Icon::NavSettings,
            Self::Notifications => Icon::SettingsNotificationsOutline,
            Self::Shortcuts => Icon::SettingsShortcutsOutline,
            Self::Accounts => Icon::SettingsAccountsOutline,
            Self::Permissions => Icon::LayerLock,
            Self::Memory => Icon::Brain,
            Self::Integrations => Icon::Globe,
        }
    }

    pub(super) fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "general" | "appearance" | "updates" | "background" => Some(Self::General),
            "notifications" | "notify" => Some(Self::Notifications),
            "shortcuts" | "keys" | "keybindings" | "keyboard" => Some(Self::Shortcuts),
            "accounts" | "providers" => Some(Self::Accounts),
            "permissions" => Some(Self::Permissions),
            "memory" => Some(Self::Memory),
            "integrations" | "browser" | "connections" => Some(Self::Integrations),
            _ => None,
        }
    }

    /// Vertical offset of this item inside the nav list. Two groups, no labels:
    /// General, Notifications, and Shortcuts, then a 12px gap, then the agent items.
    /// Items are [`NAV_ITEM_H`] tall and 2px apart.
    fn rail_y(self) -> Option<f32> {
        let step = NAV_ITEM_H + ITEM_GAP;
        let mut top = 0.;
        for group in SETTINGS_NAV_GROUPS {
            if let Some(index) = group.iter().position(|&tab| tab == self) {
                return Some(top + index as f32 * step);
            }
            top += group.len() as f32 * step - ITEM_GAP + GROUP_GAP;
        }
        None
    }
}

/// Active inline keystroke capture state in Settings → Shortcuts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct ShortcutRecordingState {
    pub id: &'static str,
    pub error: Option<String>,
    pub error_seq: u64,
    pub held_modifiers: gpui::Modifiers,
}

/// One agent CLI as `harness_status` reports it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct HarnessStatus {
    pub id: String,
    pub display_name: String,
    pub description: String,
    pub installed: bool,
    pub external: bool,
    pub version: String,
    pub path: Option<String>,
    /// `None` until a sign-in check is asked for.
    pub accounts: Option<Vec<Account>>,
}

/// A sign-in in progress, as `sign_in_status` last reported it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct SignInUi {
    /// `starting`, `browser`, `device`, `working`, `done`, `failed`, `idle`.
    pub state: String,
    pub url: String,
    pub code: String,
    pub message: String,
}

impl SignInUi {
    pub(crate) fn parse(v: &serde_json::Value) -> Self {
        let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
        Self {
            state: s("state"),
            url: s("url"),
            code: s("code"),
            message: s("message"),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Account {
    pub id: String,
    pub name: String,
    pub hint: String,
    pub signed_in: bool,
    pub detail: String,
    pub supports_oauth: bool,
    pub from_env: bool,
}

/// Inline API key editor state for one provider row in Settings → Accounts.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct ApiKeyEditState {
    pub provider: String,
    pub is_update: bool,
    pub saving: bool,
    pub revealed: bool,
    pub error: Option<String>,
    pub seq: u64,
}

/// Settings → Accounts: the "Custom endpoints" section.
#[derive(Clone, Debug, Default)]
pub(in crate::view) struct CustomEndpointUi {
    /// What the engine has saved (`custom_endpoints`), never a key.
    pub saved: Vec<SavedEndpoint>,
    /// The one open form; `seq` names its entrance, `closing` its exit.
    pub form: Option<CustomFormTarget>,
    pub seq: u64,
    pub closing: Option<(CustomFormTarget, u64)>,
    /// A removed endpoint's row, kept for its FAST exit.
    pub leaving: Option<String>,
    /// The endpoint that just saved and the generation of its entrance.
    pub landed: Option<(String, u64)>,
    /// Endpoint id currently re-probing its models via one-click Refresh.
    pub refreshing: Option<String>,
    /// Last refresh error `(endpoint_id, message)` shown quietly under the row.
    pub refresh_error: Option<(String, String)>,
    pub check: CustomCheck,
    /// Names the model list's fade-in; bumped by each finished check.
    pub check_seq: u64,
    /// The URL and key text the current `check` answered for.
    pub checked_input: Option<(String, String)>,
    /// When true, the user is specifying or curating model ids manually.
    pub manual_models: bool,
    pub saving: bool,
    pub save_error: Option<String>,
    pub revealed: bool,
    /// Which standard the form is set to.
    pub protocol: CustomProtocolUi,
}

/// What the custom endpoint form is for: a new endpoint (under the Add
/// button) or a saved one (inline under its row).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::view) enum CustomFormTarget {
    New,
    Edit(String),
}

impl CustomFormTarget {
    pub(crate) fn id(&self) -> Option<&str> {
        match self {
            Self::New => None,
            Self::Edit(id) => Some(id.as_str()),
        }
    }
}

/// The wire standard a custom endpoint speaks, as the engine names it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::view) enum CustomProtocolUi {
    #[default]
    OpenAi,
    Anthropic,
}

impl CustomProtocolUi {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::OpenAi => "openai",
            Self::Anthropic => "anthropic",
        }
    }

    /// Anything but `anthropic` (including a missing field) is OpenAI.
    pub(crate) fn parse(text: Option<&str>) -> Self {
        match text {
            Some("anthropic") => Self::Anthropic,
            _ => Self::OpenAi,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::OpenAi => "OpenAI",
            Self::Anthropic => "Anthropic",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(in crate::view) enum CustomCheck {
    #[default]
    Idle,
    Checking,
    Ok {
        base_url: String,
        models: Vec<String>,
        model_context_windows: std::collections::BTreeMap<String, u32>,
    },
    Error(String),
}

/// Parse `{ "model-id": 131072, ... }` context window maps from engine RPCs.
pub(crate) fn parse_context_windows(
    v: &serde_json::Value,
) -> std::collections::BTreeMap<String, u32> {
    v.as_object()
        .map(|map| {
            map.iter()
                .filter_map(|(k, val)| {
                    let cw = val.as_u64().filter(|&n| n > 0)?;
                    Some((k.clone(), cw.min(u64::from(u32::MAX)) as u32))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// One saved custom endpoint as `custom_endpoints` lists it.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::view) struct SavedEndpoint {
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub protocol: CustomProtocolUi,
    pub models: Vec<String>,
    pub model_context_windows: std::collections::BTreeMap<String, u32>,
    pub has_key: bool,
}

impl SavedEndpoint {
    /// Needs an id and a base URL; a missing name reads as the host.
    pub(crate) fn parse(v: &serde_json::Value) -> Option<Self> {
        let id = v["id"].as_str()?.trim().to_string();
        let base_url = v["base_url"].as_str()?.trim().to_string();
        if id.is_empty() || base_url.is_empty() {
            return None;
        }
        let name = v["name"]
            .as_str()
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .map_or_else(|| authority(&base_url).to_string(), str::to_string);
        Some(Self {
            id,
            name,
            protocol: CustomProtocolUi::parse(v["protocol"].as_str()),
            models: v["models"]
                .as_array()
                .map(|m| {
                    m.iter()
                        .filter_map(|id| id.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default(),
            model_context_windows: parse_context_windows(&v["model_context_windows"]),
            has_key: v["has_key"].as_bool().unwrap_or(false),
            base_url,
        })
    }

    /// `{ "endpoints": [...] }`, skipping entries that don't parse.
    pub(crate) fn parse_list(v: &serde_json::Value) -> Vec<Self> {
        v["endpoints"]
            .as_array()
            .map(|items| items.iter().filter_map(Self::parse).collect())
            .unwrap_or_default()
    }

    /// `localhost:1234 · OpenAI · 3 models`.
    pub(crate) fn subline(&self) -> String {
        let mut parts = vec![
            authority(&self.base_url).to_string(),
            self.protocol.label().to_string(),
        ];
        match self.models.len() {
            0 => {}
            1 => parts.push("1 model".to_string()),
            n => parts.push(format!("{n} models")),
        }
        parts.join(" · ")
    }
}

/// `https://api.example.com:8443/v1` → `api.example.com:8443`.
fn authority(base_url: &str) -> &str {
    let rest = base_url
        .split_once("://")
        .map_or(base_url, |(_, rest)| rest);
    rest.split(['/', '?', '#']).next().unwrap_or(rest)
}

impl Account {
    pub(crate) fn credential(&self) -> String {
        match self.detail.as_str() {
            "oauth" => "Subscription".into(),
            "api_key" => "API key".into(),
            other => other.to_string(),
        }
    }
}

impl HarnessStatus {
    pub(crate) fn parse(v: &serde_json::Value) -> Self {
        let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
        Self {
            id: s("id"),
            display_name: s("display_name"),
            description: s("description"),
            installed: v["installed"].as_bool().unwrap_or(false),
            external: v["external"].as_bool().unwrap_or_default(),
            version: s("version"),
            path: v["path"].as_str().map(str::to_string),
            accounts: v["accounts"].as_array().map(|rows| {
                rows.iter()
                    .map(|a| Account {
                        id: a["id"].as_str().unwrap_or_default().to_string(),
                        name: a["name"].as_str().unwrap_or_default().to_string(),
                        hint: a["hint"].as_str().unwrap_or_default().to_string(),
                        signed_in: a["signed_in"].as_bool().unwrap_or(false),
                        detail: a["detail"].as_str().unwrap_or_default().to_string(),
                        supports_oauth: a["supports_oauth"].as_bool().unwrap_or(false),
                        from_env: a["from_env"].as_bool().unwrap_or(false),
                    })
                    .collect()
            }),
        }
    }
}

/// One note as `memory_list` reports it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct MemoryNote {
    pub slug: String,
    pub kind: String,
    pub description: String,
    pub unindexed: bool,
}

impl MemoryNote {
    fn parse(v: &serde_json::Value) -> Self {
        let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
        Self {
            slug: s("slug"),
            kind: s("type"),
            description: s("description"),
            unindexed: v["unindexed"].as_bool().unwrap_or(false),
        }
    }
}

/// One scope of `memory_list`.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct MemoryScopeView {
    pub notes: Vec<MemoryNote>,
    pub truncated: bool,
}

impl MemoryScopeView {
    pub(crate) fn parse(v: &serde_json::Value) -> Option<Self> {
        if !v.is_object() {
            return None;
        }
        let mut notes: Vec<MemoryNote> = v["notes"]
            .as_array()
            .map(|n| n.iter().map(MemoryNote::parse).collect())
            .unwrap_or_default();
        notes.sort_by_key(|n| n.unindexed);
        Some(Self {
            notes,
            truncated: v["truncated"].as_bool().unwrap_or(false),
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum MemoryTab {
    #[default]
    You,
    Project,
}

impl MemoryTab {
    pub(crate) fn scope(self) -> &'static str {
        match self {
            Self::You => "user",
            Self::Project => "project",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MemoryConfirm {
    Archive,
    Delete,
}

/// The note in the edit modal.
#[derive(Clone, Debug)]
pub(super) struct MemoryOpen {
    pub tab: MemoryTab,
    pub cwd: Option<String>,
    pub note: MemoryNote,
    pub loaded: Option<Result<(), String>>,
}

/// Settings → Memory state.
#[derive(Default)]
pub(super) struct MemoryPage {
    pub open: bool,
    pub transition: Option<(u64, bool)>,
    pub load_gen: u64,
    pub user: Option<Result<MemoryScopeView, String>>,
    pub project: Option<Result<Option<MemoryScopeView>, String>>,
    pub cwd: Option<String>,
    pub tab: MemoryTab,
    pub list_epoch: u64,
    pub modal: Option<MemoryOpen>,
    pub modal_gen: u64,
    pub modal_leaving: Option<(u64, MemoryOpen)>,
    pub confirm: Option<MemoryConfirm>,
    pub confirm_gen: u64,
    pub busy: bool,
    pub error: Option<String>,
    pub scroll: gpui::ScrollHandle,
    pub modal_scroll: gpui::ScrollHandle,
}

impl KeelWindow {
    pub(super) fn open_settings(&mut self, cx: &mut Context<Self>) {
        self.state.show_overflow_menu = false;
        self.settings_gen += 1;
        self.settings_surface = super::overlay_routing::SettingsSurface::Open;
        self.settings_tab_at = None;
        self.browser_sites_synced = false;
        self.load_agent_status(cx);
        if self.settings_tab == SettingsTab::Memory {
            self.load_memory(cx);
        }
        cx.notify();
    }

    pub(super) fn close_settings(&mut self, cx: &mut Context<Self>) {
        self.begin_settings_exit(true);
        self.finish_settings_exit(cx);
        self.mark_current_read(cx);
        cx.notify();
    }

    pub(super) fn close_settings_from_key(&mut self, cx: &mut Context<Self>) {
        self.begin_settings_exit(false);
        self.mark_current_read(cx);
        cx.notify();
    }

    pub(super) fn toggle_settings(&mut self, cx: &mut Context<Self>) {
        let now = std::time::Instant::now();
        if let Some(last) = self.last_settings_toggle {
            if now.duration_since(last) < std::time::Duration::from_millis(300) {
                return;
            }
        }
        self.last_settings_toggle = Some(now);

        if self.settings_surface.mounted() {
            self.close_settings(cx);
        } else {
            self.open_settings(cx);
        }
    }

    pub(super) fn select_settings_tab(&mut self, tab: SettingsTab, cx: &mut Context<Self>) {
        self.select_settings_tab_motion(tab, false, cx);
    }

    fn select_settings_tab_motion(
        &mut self,
        tab: SettingsTab,
        animate: bool,
        cx: &mut Context<Self>,
    ) {
        if self.settings_tab == tab {
            return;
        }
        self.settings_tab_forward = (tab as usize) > (self.settings_tab as usize);
        self.settings_tab = tab;
        self.settings_tab_gen = self.settings_tab_gen.wrapping_add(1);
        self.settings_tab_at = animate.then(std::time::Instant::now);
        self.show_sound_menu = false;
        self.shortcut_recording = None;
        self.shortcut_reset_confirm = None;
        self.settings_detail_scroll
            .set_offset(gpui::point(gpui::px(0.), gpui::px(0.)));
        if tab == SettingsTab::Memory {
            self.memory.open = true;
            self.load_memory(cx);
        }
        cx.notify();
    }

    pub(super) fn render_settings(
        &mut self,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        // Close sound dropdown if user scrolls the detail pane
        let current_scroll_y = self.settings_detail_scroll.offset().y;
        if self.show_sound_menu {
            if let Some(prev) = self.sound_menu_scroll_y {
                if (current_scroll_y - prev).abs() > gpui::px(1.0) {
                    self.show_sound_menu = false;
                    self.sound_menu_scroll_y = None;
                }
            } else {
                self.sound_menu_scroll_y = Some(current_scroll_y);
            }
        } else {
            self.sound_menu_scroll_y = None;
        }

        let rail = self.render_nav_rail(t, cx);
        let detail = self.render_detail_pane(t, cx);
        let memory_modal = self
            .render_memory_modal(t, cx)
            .map(|modal| self.mount_settings_memory_scope(modal.into_any_element()));

        div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_row()
            .bg(c(t.window))
            .child(rail)
            .child(detail)
            .children(memory_modal)
    }

    fn render_nav_rail(&self, t: Tokens, cx: &mut Context<Self>) -> gpui::Div {
        let active = self.settings_tab;
        let update_ready = matches!(self.updates.status, keel_update::Status::Ready { .. })
            && self.updates.ready.is_some();

        let sliding_pill = active.rail_y().map(|y| {
            div()
                .absolute()
                .left_0()
                .right_0()
                .h(zpx(NAV_ITEM_H))
                .rounded(r_md())
                .bg(c(t.selected))
                .with_spring(
                    "settings-rail-pill",
                    SpringAnimation::new(crate::motion::PILL_SPRING).to(zpx(y)),
                    |el, y| el.top(y),
                )
        });

        let render_item = |tab: SettingsTab| {
            let is_active = tab == active;
            let show_dot = tab == SettingsTab::General && update_ready;
            let tab_id = format!("settings-tab-{}", tab.label());
            div()
                .id(ElementId::Name(tab_id.clone().into()))
                .hover_probe(tab_id.clone())
                .role(gpui::Role::Button)
                .aria_label(tab.label())
                .when(is_active, |d| {
                    d.aria_description("Current Settings section")
                })
                .focusable()
                .tab_stop(true)
                .focus_visible(move |style| style.shadow(controls::settings_focus_outline(t)))
                .h(zpx(NAV_ITEM_H))
                .px(zpx(10.))
                .rounded(r_md())
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(zpx(9.))
                .cursor_pointer()
                .hover_fade_when(!is_active, c(t.hover), Some(c(t.selected)))
                .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                    this.select_settings_tab_motion(tab, !event.is_keyboard(), cx);
                }))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(zpx(9.))
                        .min_w_0()
                        .child(
                            div()
                                .size(zpx(16.))
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(hover_nav_icon(
                                    ElementId::Name(format!("{tab_id}-icon").into()),
                                    tab_id.clone(),
                                    tab.icon(),
                                    zpx(15.5),
                                    c(t.text_muted),
                                    c(t.text),
                                    is_active,
                                )),
                        )
                        .child(hover_nudge(
                            ElementId::Name(format!("{tab_id}-label").into()),
                            tab_id,
                            c(t.text_muted),
                            c(t.text),
                            0.,
                            is_active,
                            div()
                                .text_size(zpx(13.5))
                                .line_height(zpx(18.))
                                .font_weight(if is_active {
                                    gpui::FontWeight::MEDIUM
                                } else {
                                    gpui::FontWeight::NORMAL
                                })
                                .child(tab.label()),
                        )),
                )
                .when(show_dot, |d| {
                    d.child(
                        div()
                            .size(zpx(6.))
                            .flex_none()
                            .rounded_full()
                            .bg(c(t.accent)),
                    )
                })
        };

        let nav_list = div()
            .id("settings-nav-list")
            .relative()
            .w_full()
            .flex()
            .flex_col()
            .children(sliding_pill)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(zpx(ITEM_GAP))
                    .children(SETTINGS_NAV_GROUPS[0].iter().copied().map(render_item)),
            )
            .child(div().h(zpx(GROUP_GAP)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(zpx(ITEM_GAP))
                    .children(SETTINGS_NAV_GROUPS[1].iter().copied().map(render_item)),
            );

        div()
            .w(zpx(RAIL_WIDTH))
            .flex_none()
            .h_full()
            .bg(c(t.sidebar))
            .border_r_1()
            .border_color(c(t.border))
            .px(zpx(8.))
            .pb(zpx(16.))
            .flex()
            .flex_col()
            .justify_between()
            .child(div().pt(zpx(RAIL_PAD_TOP)).child(nav_list))
            .child(
                div()
                    .px(zpx(10.))
                    .t_caption()
                    .text_color(c(t.text_faint))
                    .child(format!("Keel {}", keel_update::CURRENT_VERSION)),
            )
    }

    fn render_detail_pane(&mut self, t: Tokens, cx: &mut Context<Self>) -> gpui::Div {
        let tab = self.settings_tab;
        let tab_gen = self.settings_tab_gen;

        let dismiss_tip = crate::keys::display_for_id(
            &self.state.ui_settings.shortcuts,
            "dismiss",
            crate::keys::current_os(),
        )
        .map(|k| format!("Close ({k})"))
        .unwrap_or_else(|| "Close".to_string());

        let header = div()
            .w_full()
            .h(zpx(HEADER_H))
            .px(zpx(24.))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .border_b_1()
            .border_color(c(t.border))
            .child(div().t_title().text_color(c(t.text)).child(tab.label()))
            .child(
                controls::close_icon_button("settings-done-btn", t)
                    .role(gpui::Role::Button)
                    .aria_label("Close Settings")
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(move |style| style.shadow(controls::settings_focus_outline(t)))
                    .keel_tooltip(move |_, cx| {
                        cx.new(|_| crate::view::tooltip::Tip::new(dismiss_tip.clone(), t))
                            .into()
                    })
                    .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                        if event.is_keyboard() {
                            this.close_settings_from_key(cx);
                        } else {
                            this.close_settings(cx);
                        }
                    })),
            );

        let tab_body: gpui::Div = match tab {
            SettingsTab::General => self.render_general_tab(t, cx),
            SettingsTab::Notifications => self.render_notifications_tab(t, cx),
            SettingsTab::Shortcuts => self.render_shortcuts_tab(t, cx),
            SettingsTab::Accounts => self.render_accounts_tab(t, cx),
            SettingsTab::Permissions => self.render_permissions_tab(t, cx),
            SettingsTab::Memory => self.render_memory_tab(t, cx),
            SettingsTab::Integrations => self.render_integrations_tab(t, cx),
        };

        let animated_body = crate::motion::tab_transition(
            tab_body,
            ElementId::Name(format!("settings-pane-in-{tab_gen}").into()),
            self.settings_tab_forward,
            self.settings_tab_at,
            self.reduced(),
        );

        let padded = div()
            .w_full()
            .px(zpx(24.))
            .pt(zpx(16.))
            .pb(zpx(24.))
            .flex()
            .flex_col()
            .child(animated_body);

        let body_shell: AnyElement = div()
            .id("settings-scroll")
            .track_scroll(&self.settings_detail_scroll)
            .when(self.show_sound_menu, |d| {
                d.on_scroll(cx.listener(|this, _, _, cx| {
                    if this.show_sound_menu {
                        this.show_sound_menu = false;
                        this.sound_menu_scroll_y = None;
                        cx.notify();
                    }
                }))
            })
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .child(padded)
            .into_any_element();

        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(header)
            .child(body_shell)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_rail_omits_memory_and_integrations() {
        // 30px items, 2px apart, 12px between the two groups, no group labels.
        assert_eq!(SettingsTab::General.rail_y(), Some(0.));
        assert_eq!(SettingsTab::Notifications.rail_y(), Some(32.));
        assert_eq!(SettingsTab::Shortcuts.rail_y(), Some(64.));
        assert_eq!(SettingsTab::Accounts.rail_y(), Some(106.));
        assert_eq!(SettingsTab::Permissions.rail_y(), Some(138.));
        assert_eq!(SettingsTab::from_name("permissions"), Some(SettingsTab::Permissions));
        assert_eq!(SettingsTab::Integrations.rail_y(), None);
        assert_eq!(SettingsTab::Memory.rail_y(), None);
        assert_eq!(
            SettingsTab::from_name("notifications"),
            Some(SettingsTab::Notifications)
        );
        assert_eq!(
            SettingsTab::from_name("shortcuts"),
            Some(SettingsTab::Shortcuts)
        );
        assert_eq!(
            SettingsTab::from_name("browser"),
            Some(SettingsTab::Integrations)
        );
    }

    #[test]
    fn harness_status_rows_parse() {
        let row = HarnessStatus::parse(&serde_json::json!({
            "id": "keel",
            "display_name": "Keel",
            "description": "Keel's agent",
            "installed": true,
            "version": "0.3.0-beta.12",
            "path": "/Applications/Keel.app/Contents/MacOS/keel",
            "accounts": [
                {
                    "id": "anthropic",
                    "name": "Claude",
                    "hint": "Claude Pro or Max, or ANTHROPIC_API_KEY",
                    "signed_in": true,
                    "detail": "oauth",
                    "supports_oauth": true
                },
                {
                    "id": "openai-codex",
                    "name": "ChatGPT",
                    "hint": "ChatGPT Plus or Pro (Codex)",
                    "signed_in": false,
                    "detail": "",
                    "supports_oauth": true
                },
                {
                    "id": "commandcode",
                    "name": "Command Code",
                    "hint": "Command Code API key (COMMANDCODE_API_KEY)",
                    "signed_in": true,
                    "detail": "api_key",
                    "supports_oauth": false,
                    "from_env": false
                },
            ]
        }));
        assert_eq!(row.id, "keel");
        assert!(row.installed);
        let accounts = row.accounts.unwrap();
        assert_eq!(accounts.len(), 3);
        assert!(accounts[0].signed_in);
        assert_eq!(accounts[0].credential(), "Subscription");
        assert!(accounts[0].supports_oauth);
        assert!(!accounts[1].signed_in);
        assert!(accounts[2].signed_in);
        assert_eq!(accounts[2].credential(), "API key");
        assert!(!accounts[2].supports_oauth);
        assert!(!accounts[2].from_env);
    }
}
