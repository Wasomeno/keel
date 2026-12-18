//! Read-only detail for Installed MCPs. Never probes, starts, or edits a server.
use gpui::{
    AccessibleAction, AnyElement, ClickEvent, Context, Div, ElementId, FocusHandle, IntoElement,
    Role, Window, div, prelude::*,
};
use keel_theme::Tokens;

use super::{
    BUILTIN_MCPS, InstalledMcpOverflow, KeelWindow, MCP_FOOTNOTE, McpMode, McpTransportUi,
    confirm_key,
};
use crate::icons::Icon;
use crate::style::{KeelStyled, SANS, c, r_md, zpx};
use crate::view::{controls::toggle, skills::icon_tile};

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(super) enum InstalledMcpTarget {
    Builtin(&'static str),
    Saved(String),
}

impl InstalledMcpTarget {
    fn row_id(&self) -> ElementId {
        match self {
            Self::Builtin(id) => format!("mcp-open-builtin-{id}").into(),
            Self::Saved(id) => format!("mcp-open-installed-{id}").into(),
        }
    }
}

impl KeelWindow {
    pub(super) fn installed_mcp_row_focus(
        &mut self,
        target: &InstalledMcpTarget,
        cx: &mut Context<Self>,
    ) -> FocusHandle {
        self.mcp
            .installed_row_focus
            .entry(target.clone())
            .or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone()
    }

    /// Select a server in the Installed split master-detail pane, recording the
    /// travel direction and previous target for the concurrent exit/entry glide.
    pub(super) fn select_installed_mcp(
        &mut self,
        target: InstalledMcpTarget,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.main_page() != crate::view::main_route::MainPage::Mcp
            || self.mcp.mode != McpMode::Installed
        {
            return;
        }
        let exists = match &target {
            InstalledMcpTarget::Builtin(id) => BUILTIN_MCPS.iter().any(|server| &server.id == id),
            InstalledMcpTarget::Saved(id) => {
                self.mcp.leaving.as_ref() != Some(id)
                    && self.mcp.saved.iter().any(|server| &server.id == id)
            }
        };
        if !exists {
            return;
        }
        let had_form = self.mcp.form.is_some();
        let prev = self
            .mcp
            .installed_detail
            .clone()
            .unwrap_or_else(|| InstalledMcpTarget::Builtin(BUILTIN_MCPS[0].id));
        if !had_form && prev == target {
            return;
        }
        if had_form {
            self.close_mcp_form(cx);
        }
        self.clear_installed_mcp_overflow();
        self.mcp.installed_detail = Some(target);
        self.mcp
            .detail_scroll
            .set_offset(gpui::point(gpui::px(0.), gpui::px(0.)));
        cx.notify();
    }

    #[allow(dead_code)]
    fn open_installed_mcp_detail(
        &mut self,
        target: InstalledMcpTarget,
        from_key: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.main_page() != crate::view::main_route::MainPage::Mcp
            || self.mcp.mode != McpMode::Installed
            || self.mcp.has_detail()
        {
            return;
        }
        let exists = match &target {
            InstalledMcpTarget::Builtin(id) => BUILTIN_MCPS.iter().any(|server| &server.id == id),
            InstalledMcpTarget::Saved(id) => {
                self.mcp.leaving.as_ref() != Some(id)
                    && self.mcp.saved.iter().any(|server| &server.id == id)
            }
        };
        if !exists {
            return;
        }
        self.clear_installed_mcp_overflow();
        let back = cx.focus_handle().tab_stop(true);
        if from_key {
            back.focus(window, cx);
        }
        self.mcp.installed_detail = Some(target);
        self.mcp.installed_back_focus = Some(back);
        self.mcp.start_detail_nav(true, !from_key);
        self.mcp
            .detail_scroll
            .set_offset(gpui::point(gpui::px(0.), gpui::px(0.)));
        cx.notify();
    }

    pub(in crate::view) fn dismiss_installed_mcp_detail(
        &mut self,
        from_key: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(target) = self.mcp.installed_detail.take() else {
            return false;
        };
        self.mcp.installed_back_focus = None;
        if let Some(focus) = self.mcp.installed_row_focus.get(&target) {
            focus.focus(window, cx);
        }
        self.mcp.start_detail_nav(false, !from_key);
        cx.notify();
        true
    }

    #[allow(dead_code)]
    fn can_edit_installed_mcp(&self, id: &str) -> bool {
        self.mcp.form.is_none()
            && !self.mcp.saving
            && self.mcp.leaving.as_deref() != Some(id)
            && self.account_busy.as_deref() != Some(confirm_key(id).as_str())
    }

    /// Right-hand detail pane for the selected Installed MCP server (Claude-style split view).
    pub(super) fn render_installed_mcp_pane(
        &self,
        target: &InstalledMcpTarget,
        exiting: bool,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> Div {
        let reduced = self.reduced();
        let body = match target {
            InstalledMcpTarget::Builtin(id) => BUILTIN_MCPS
                .iter()
                .find(|server| server.id == *id)
                .map(|server| {
                    let tools = server.tools;
                    let header_row = div()
                        .w_full()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(zpx(12.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(zpx(12.))
                                .child(icon_tile(
                                    Some(
                                        server
                                            .icon
                                            .el(zpx(18.))
                                            .text_color(c(t.text))
                                            .into_any_element(),
                                    ),
                                    36.,
                                    t,
                                ))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .t_title()
                                        .text_color(c(t.text))
                                        .child(server.title),
                                ),
                        )
                        .child(
                            div()
                                .px(zpx(8.))
                                .py(zpx(3.))
                                .rounded(r_md())
                                .bg(c(t.surface))
                                .border_1()
                                .border_color(c(t.border))
                                .t_caption()
                                .text_color(c(t.text_muted))
                                .child("Built-in"),
                        );
                    let meta_strip = mcp_meta_strip(
                        "Keel",
                        "Availability",
                        server.availability,
                        format!("{} tools", tools.len()),
                        None,
                        t,
                    );
                    div()
                        .flex()
                        .flex_col()
                        .gap(zpx(16.))
                        .child(header_row)
                        .child(meta_strip)
                        .child(detail_text(server.summary, t))
                        .child(detail_note(server.availability_note, t))
                        .child(tools_section(Some(tools), true, t))
                }),
            InstalledMcpTarget::Saved(id) => self
                .mcp
                .saved
                .iter()
                .find(|server| &server.id == id)
                .map(|server| {
                    let key = confirm_key(id);
                    let busy = self.account_busy.as_deref() == Some(key.as_str());
                    let confirming = self
                        .account_confirm
                        .as_ref()
                        .is_some_and(|(confirm, _)| *confirm == key);
                    let toggle_id = id.clone();
                    let failed = self.mcp.failed.contains(id);

                    let actions = div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(zpx(8.))
                        .child(
                            toggle(format!("mcp-detail-toggle-{id}"), server.enabled, t)
                                .when(!busy, |d| {
                                    d.role(Role::Switch)
                                        .aria_toggled(if server.enabled {
                                            gpui::Toggled::True
                                        } else {
                                            gpui::Toggled::False
                                        })
                                        .aria_label(format!("Enable {}", server.name))
                                        .focusable()
                                        .tab_stop(true)
                                        .focus_visible(|d| d.opacity(0.8))
                                        .on_click(cx.listener(
                                            move |this, _: &ClickEvent, _, cx| {
                                                this.toggle_mcp_server(toggle_id.clone(), cx)
                                            },
                                        ))
                                })
                                .when(busy, |d| d.opacity(0.55)),
                        )
                        .child(if busy {
                            div()
                                .id(format!("mcp-busy-{id}"))
                                .size(zpx(26.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .role(Role::Status)
                                .aria_label("Removing server")
                                .child(crate::motion::spin(
                                    Icon::Spinner.el(zpx(12.)).text_color(c(t.text_faint)),
                                    ElementId::Name(format!("mcp-busy-spin-{id}").into()),
                                    reduced,
                                ))
                                .into_any_element()
                        } else {
                            InstalledMcpOverflow {
                                server_id: id.clone(),
                                server_name: server.name.clone(),
                                open: self
                                    .mcp
                                    .overflow
                                    .as_ref()
                                    .is_some_and(|(owner, _)| owner == id),
                                closing: self
                                    .mcp
                                    .overflow_closing
                                    .as_ref()
                                    .is_some_and(|(owner, _)| owner == id),
                                anim_gen: self.mcp.overflow_gen,
                                reduced,
                                confirming,
                                t,
                                view: cx.weak_entity(),
                            }
                            .into_any_element()
                        });

                    let header_row = div()
                        .w_full()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(zpx(12.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(zpx(12.))
                                .child(icon_tile(self.saved_mcp_avatar(server, 28., t), 36., t))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .t_title()
                                        .text_color(c(t.text))
                                        .child(server.name.clone()),
                                ),
                        )
                        .child(actions);

                    let (status_label, status_ok) = if !server.enabled {
                        ("Off", false)
                    } else if failed {
                        ("Last test failed", false)
                    } else {
                        ("Enabled", true)
                    };
                    let tools: Option<Vec<&str>> = server
                        .tools
                        .as_ref()
                        .map(|names| names.iter().map(String::as_str).collect());
                    let tool_count_label = match &server.tools {
                        Some(list) if list.len() == 1 => "1 tool".to_string(),
                        Some(list) => format!("{} tools", list.len()),
                        None => "Not tested".to_string(),
                    };
                    let meta_strip = mcp_meta_strip(
                        "Added by you",
                        "Status",
                        status_label,
                        tool_count_label,
                        Some(status_ok),
                        t,
                    );

                    let catalog = self.saved_mcp_catalog_entry(server);
                    let descr = catalog
                        .map(|entry| entry.description.as_str())
                        .filter(|description| !description.is_empty())
                        .map(str::to_owned);
                    let connection =
                        connection_label(server.transport, &server.command, &server.url);

                    div()
                        .flex()
                        .flex_col()
                        .gap(zpx(16.))
                        .child(header_row)
                        .child(meta_strip)
                        .when_some(descr, |d, text| d.child(detail_text(&text, t)))
                        .child(detail_section(
                            "Connection",
                            div()
                                .flex()
                                .flex_col()
                                .gap(zpx(5.))
                                .child(detail_text(&connection, t))
                                .child(detail_note(
                                    "Only a summary is shown here. Keel keeps credentials hidden.",
                                    t,
                                )),
                            t,
                        ))
                        .child(tools_section(tools.as_deref(), false, t))
                        .child(detail_note(MCP_FOOTNOTE, t))
                }),
        }
        .unwrap_or_else(|| {
            detail_section(
                "Server unavailable",
                detail_text("This server is no longer installed.", t),
                t,
            )
        });

        let scroll = self.mcp.detail_scroll.clone();
        let scroll_id: ElementId = if exiting {
            "mcp-installed-details-scroll-exit".into()
        } else {
            "mcp-installed-details-scroll".into()
        };
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .id(scroll_id)
                    .when(!exiting, |d| d.track_scroll(&scroll))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .pb(zpx(24.))
                    .pr(zpx(10.))
                    .child(body),
            )
            .when(!exiting, |d| {
                d.child(
                    gpui_base::Scrollbar::vertical(&scroll)
                        .id("mcp-installed-details-scrollbar")
                        .mode(gpui_base::ScrollbarMode::Scrolling),
                )
            })
    }

    #[allow(dead_code)]
    pub(in crate::view) fn render_open_installed_mcp_detail(
        &self,
        _t: Tokens,
        _cx: &mut Context<Self>,
    ) -> Option<Div> {
        None
    }
}

fn mcp_meta_strip(
    source: &'static str,
    status_label: &'static str,
    status: &'static str,
    tools: String,
    status_ok: Option<bool>,
    t: Tokens,
) -> Div {
    let cell = |label: &'static str, value: String, highlight: Option<bool>| {
        div()
            .flex()
            .flex_col()
            .gap(zpx(2.))
            .child(div().t_caption().text_color(c(t.text_faint)).child(label))
            .child(
                div()
                    .t_small()
                    .text_color(c(match highlight {
                        Some(true) => t.accent,
                        Some(false) => t.text_muted,
                        None => t.text,
                    }))
                    .child(value),
            )
    };
    div()
        .w_full()
        .flex()
        .flex_row()
        .flex_wrap()
        .gap(zpx(24.))
        .child(cell("Source", source.to_string(), None))
        .child(cell(status_label, status.to_string(), status_ok))
        .child(cell("Tools", tools, None))
}

#[allow(dead_code)]
pub(super) fn installed_mcp_row_trigger(
    identity: Div,
    name: &str,
    target: &InstalledMcpTarget,
    focus: &FocusHandle,
    t: Tokens,
    cx: &Context<KeelWindow>,
) -> AnyElement {
    let mouse_target = target.clone();
    let a11y_target = target.clone();
    let weak = cx.weak_entity();
    identity
        .id(target.row_id())
        .track_focus(focus)
        .role(Role::Button)
        .aria_label(format!("View details for {name}"))
        .rounded(r_md())
        .cursor_pointer()
        .focus_visible(|d| d.bg(c(t.selected)))
        .child(
            div()
                .flex_none()
                .px(zpx(6.))
                .text_color(c(t.text_muted))
                .child(Icon::ChevronDown.el(zpx(12.)).with_transformation(
                    gpui::Transformation::rotate(gpui::radians(-std::f32::consts::FRAC_PI_2)),
                )),
        )
        .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
            this.open_installed_mcp_detail(mouse_target.clone(), event.is_keyboard(), window, cx);
        }))
        .on_a11y_action(AccessibleAction::Click, move |_, window, cx| {
            let _ = weak.update(cx, |this, cx| {
                this.open_installed_mcp_detail(a11y_target.clone(), true, window, cx);
            });
        })
        .into_any_element()
}

fn detail_section(title: &'static str, body: Div, t: Tokens) -> Div {
    div()
        .w_full()
        .min_w_0()
        .pt(zpx(18.))
        .border_t_1()
        .border_color(c(t.border))
        .flex()
        .flex_col()
        .gap(zpx(8.))
        .child(
            div()
                .t_body()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(c(t.text))
                .child(title),
        )
        .child(body)
}

fn detail_text(text: &str, t: Tokens) -> Div {
    div()
        .min_w_0()
        .t_small()
        .font_family(SANS)
        .text_color(c(t.text))
        .child(text.to_owned())
}

fn detail_note(text: &str, t: Tokens) -> Div {
    div()
        .min_w_0()
        .t_caption()
        .font_family(SANS)
        .text_color(c(t.text_muted))
        .child(text.to_owned())
}

/// Human-readable descriptions for Keel's built-in MCP tools.
fn builtin_tool_description(name: &str) -> Option<&'static str> {
    match name {
        // Keel Browser
        "browser_open_pane" => Some("Show Keel's built-in browser pane alongside the chat."),
        "browser_navigate" => Some("Open a URL or localhost preview in Keel's browser."),
        "browser_snapshot" => Some(
            "Read interactive elements with refs, visible text, or computed design styles from the current browser tab.",
        ),
        "browser_click" => Some("Click an element by ref, CSS selector, or viewport coordinates."),
        "browser_type" => Some("Replace text in an input field, with optional Enter submit."),
        "browser_select_option" => Some("Choose one or more options in a <select> dropdown."),
        "browser_press_key" => Some("Send a keyboard key or shortcut to an element or the page."),
        "browser_scroll" => {
            Some("Scroll the page or a container by pixels, to an edge, or to a ref.")
        }
        "browser_wait_for" => Some("Wait for text, an element, URL match, page load, or a delay."),
        "browser_handle_dialog" => {
            Some("Accept or dismiss an open browser confirm or prompt dialog.")
        }
        "browser_upload" => Some("Attach files from the project folder into a file input."),
        "browser_console" => Some("Inspect recent browser console logs and page errors."),
        "browser_screenshot" => {
            Some("Capture the viewport or full page as a PNG and show it in chat.")
        }
        // Design Bank
        "design_search" => Some(
            "Search indexed screenshots and saved project references by keyword or platform. Indexed references work offline.",
        ),
        "design_view" => Some(
            "Open an indexed screenshot or saved project image by ID, with measured styles or palette when available. Works offline.",
        ),
        "design_inspect" => Some(
            "Read typography, colors, spacing, and layout from visible elements in the current Keel browser tab.",
        ),
        "design_save" => Some(
            "Save a browser viewport or an attached image to this project’s design library when requested.",
        ),
        // Design Frames
        "frame_list" => Some("List visible top-level frames on the current chat’s board."),
        "frame_inspect" => {
            Some("Inspect a frame's node tree, constraints, and styling properties.")
        }
        "frame_create" => Some("Create a new native design frame on the board."),
        "frame_edit" => Some("Modify layout, text, or appearance of an existing design frame."),
        "frame_reference" => Some(
            "Queue a clickable link to an existing frame. It appears with the final reply after a successful run.",
        ),
        "frame_preview" => Some("Render a read-only PNG preview of a frame or a selected crop."),
        "model_eval" => Some("Create or modify the current chat’s 3D scene."),
        "model_inspect" => Some("Inspect scene parts, geometry, or modeling operations."),
        "model_tx" => Some("Checkpoint, undo, roll back, or reset the 3D scene."),
        "model_export" => Some("Export the model as GLB, STL, STEP, PNG, or another supported format."),
        "model_environment" => Some("Set the background, lights, shadows, ground, fog and grid."),
        "model_animate" => Some("Animate named parts in the current 3D scene."),
        "model_preview" => Some("Render a read-only image of the current 3D scene."),
        _ => None,
    }
}

fn tools_section(tools: Option<&[&str]>, builtin: bool, t: Tokens) -> Div {
    const MAX_VISIBLE_TOOLS: usize = 256;
    let count = tools.map(<[&str]>::len);
    let badge = match (count, builtin) {
        (None, _) => None,
        (Some(0), _) => Some("0 tools".to_string()),
        (Some(1), _) => Some("1 tool".to_string()),
        (Some(n), _) => Some(format!("{n} tools")),
    };
    let empty_note = match (count, builtin) {
        (None, true) => Some("Keel doesn’t list the tools for this built-in here."),
        (None, false) => Some("No tool list saved. Run Test in Edit to check what it exposes."),
        (Some(0), _) => Some("The server reported no tools."),
        _ => None,
    };

    let mut section = div()
        .w_full()
        .min_w_0()
        .flex_none()
        .pt(zpx(18.))
        .border_t_1()
        .border_color(c(t.border))
        .flex()
        .flex_col()
        .gap(zpx(4.))
        .child(
            div()
                .w_full()
                .pb(zpx(8.))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(zpx(8.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(zpx(2.))
                        .child(
                            div()
                                .t_body()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(c(t.text))
                                .child("Tools"),
                        )
                        .when(!builtin && count.is_some_and(|n| n > 0), |d| {
                            d.child(detail_note(
                                "Discovered from the last saved test. Full schemas load in chat.",
                                t,
                            ))
                        }),
                )
                .when_some(badge, |d, label| {
                    d.child(
                        div()
                            .flex_none()
                            .px(zpx(7.))
                            .py(zpx(2.))
                            .rounded(r_md())
                            .bg(c(t.hover))
                            .t_caption()
                            .text_color(c(t.text_muted))
                            .child(label),
                    )
                }),
        );

    if let Some(note) = empty_note {
        return section.child(div().pt(zpx(2.)).child(detail_note(note, t)));
    }

    if let Some(list) = tools.filter(|l| !l.is_empty()) {
        for (ix, name) in list.iter().take(MAX_VISIBLE_TOOLS).enumerate() {
            let desc = builtin.then(|| builtin_tool_description(name)).flatten();
            section = section.child(
                div()
                    .w_full()
                    .min_w_0()
                    .py(zpx(10.))
                    .when(ix > 0, |d| {
                        d.border_t_1().border_color(c(t.border).opacity(0.6))
                    })
                    .flex()
                    .flex_col()
                    .gap(zpx(3.))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_family(SANS)
                            .t_small()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(c(t.text))
                            .child((*name).to_string()),
                    )
                    .when_some(desc, |d, text| {
                        d.child(
                            div()
                                .min_w_0()
                                .font_family(SANS)
                                .t_small()
                                .text_color(c(t.text_muted))
                                .child(text),
                        )
                    }),
            );
        }
        if list.len() > MAX_VISIBLE_TOOLS {
            section = section.child(
                div()
                    .pt(zpx(10.))
                    .border_t_1()
                    .border_color(c(t.border).opacity(0.6))
                    .child(detail_note(
                        &format!("{} more tools not shown", list.len() - MAX_VISIBLE_TOOLS),
                        t,
                    )),
            );
        }
    }

    section
}

/// Only display a known runner or the network origin. Never copy arguments,
/// private filesystem paths, URL user info/path/query, or credentials into a
/// read-only surface.
fn connection_label(transport: McpTransportUi, command: &str, url: &str) -> String {
    const RUNNERS: &[&str] = &[
        "bun", "bunx", "deno", "docker", "go", "java", "node", "npm", "npx", "pipx", "pnpm",
        "podman", "python", "python3", "uv", "uvx", "yarn",
    ];
    match transport {
        McpTransportUi::Command => {
            let runner = command
                .trim()
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or_default();
            let exe = runner.strip_suffix(".exe").unwrap_or(runner);
            if RUNNERS.contains(&exe) {
                format!("Local command · {runner}")
            } else {
                "Local command".to_string()
            }
        }
        McpTransportUi::Url => url::Url::parse(url)
            .ok()
            .filter(|url| matches!(url.scheme(), "http" | "https") && url.host_str().is_some())
            .map_or_else(
                || "Remote HTTP server".to_owned(),
                |url| {
                    format!(
                        "Remote HTTP server · {}",
                        url.origin().ascii_serialization()
                    )
                },
            ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_catalog_tools_have_descriptions_and_context_sensitive_copy() {
        for name in keel_proto::BROWSER_TOOLS
            .into_iter()
            .chain(keel_proto::DESIGN_BANK_TOOLS)
            .chain(keel_proto::design_frames::TOOLS)
        {
            assert!(builtin_tool_description(name).is_some(), "{name}");
        }
        assert!(
            builtin_tool_description("design_inspect")
                .unwrap()
                .contains("current Keel browser tab")
        );
        assert!(
            builtin_tool_description("design_view")
                .unwrap()
                .contains("Works offline")
        );
        let frame_link = builtin_tool_description("frame_reference").unwrap();
        assert!(frame_link.contains("clickable link"));
        assert!(frame_link.contains("final reply"));
        assert!(builtin_tool_description("made_up").is_none());
    }

    #[test]
    fn detail_connection_never_shows_url_credentials_path_query_or_fragment() {
        let text = connection_label(
            McpTransportUi::Url,
            "",
            "https://user:secret@example.test:8443/private-token/mcp?api_key=query-token#hidden",
        );
        assert_eq!(text, "Remote HTTP server · https://example.test:8443");
        assert_eq!(
            connection_label(McpTransportUi::Url, "", "file:///home/user/secret"),
            "Remote HTTP server"
        );
        assert_eq!(
            connection_label(McpTransportUi::Url, "", "not a url?sensitive"),
            "Remote HTTP server"
        );
    }

    #[test]
    fn detail_connection_only_displays_the_known_runner_not_a_local_path_or_arguments() {
        assert_eq!(
            connection_label(
                McpTransportUi::Command,
                "/private/user/folder/npx",
                "private query"
            ),
            "Local command · npx"
        );
        assert_eq!(
            connection_label(McpTransportUi::Command, "npx --token=secret", ""),
            "Local command"
        );
        assert_eq!(
            connection_label(McpTransportUi::Command, "/private/user/custom-secret", ""),
            "Local command"
        );
    }

    #[test]
    fn builtin_and_saved_targets_have_distinct_row_ids() {
        let builtin = InstalledMcpTarget::Builtin("same");
        let saved = InstalledMcpTarget::Saved("same".to_string());
        assert_ne!(builtin, saved);
        assert_ne!(builtin.row_id(), saved.row_id());
    }
}
