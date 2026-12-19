//! Sidebar: chats grouped into foldable space sections, attention-ordered inside.

use crate::hover_fade::{HoverFadeExt, hover_nav_icon, hover_nudge, reveal_on_hover};
use crate::motion::FoldMotion;
use crate::style::zpx;
use std::collections::HashMap;
use std::time::Instant;

use gpui::{AnyElement, ClickEvent, Context, ElementId, IntoElement, div, prelude::*, px};
use keel_theme::Tokens;

use super::{
    KeelWindow, drag_region, menu_action, menu_hint, menu_separator, sidebar_menu, sidebar_menu_at,
    status_dot,
};
use crate::icons::Icon;
use crate::state::{AppState, SPACE_ROW_CAP, SpaceSection};
use crate::style::{HEADER_HEIGHT, KeelStyled, c};
use keel_proto::AttentionChat;

// 43 logical pixels for the row, plus the one-pixel list gap.
const CHAT_ROW_PITCH: f32 = 44.;
pub(super) const SECTION_HEADER_HEIGHT: f32 = 28.;
/// Air above a major section (Spaces, Chats) when the previous section is open.
const SECTION_GAP: f32 = 10.;
/// Breathing room when the previous major section is folded so collapsed
/// headers stack comfortably without feeling cramped.
const COLLAPSED_SECTION_GAP: f32 = 6.;
const MORE_ROW_HEIGHT: f32 = 26.;
const MORE_ROW_PITCH: f32 = MORE_ROW_HEIGHT + 1.;
const EMPTY_ROW_HEIGHT: f32 = 28.;

fn major_section_gap(has_prev: bool, prev_collapsed: bool) -> f32 {
    if !has_prev {
        0.
    } else if prev_collapsed {
        COLLAPSED_SECTION_GAP
    } else {
        SECTION_GAP
    }
}

fn section_header_pitch(gap: f32) -> f32 {
    SECTION_HEADER_HEIGHT + gap + 1.
}

pub(super) fn retarget_fold(
    previous: Option<FoldMotion>,
    open: bool,
    reduced: bool,
) -> Option<FoldMotion> {
    if reduced {
        return None;
    }
    let now = Instant::now();
    let mut fold = previous
        .filter(|m| !m.done(now))
        .unwrap_or_else(|| FoldMotion::new(open));
    if fold.opening() != open {
        fold.reverse(now);
    }
    fold.start(now);
    Some(fold)
}

/// Use only the parent components needed to tell same-named folders apart.
fn folder_hint(path: &str, peers: &[&str]) -> Option<String> {
    use std::path::Path;
    let parent = Path::new(path).parent()?;
    let mut suffix = std::path::PathBuf::new();
    for component in parent.components().rev() {
        suffix = if suffix.as_os_str().is_empty() {
            component.as_os_str().into()
        } else {
            Path::new(component.as_os_str()).join(suffix)
        };
        if peers
            .iter()
            .filter(|other| {
                Path::new(other)
                    .parent()
                    .is_some_and(|p| p.ends_with(&suffix))
            })
            .count()
            == 1
        {
            return Some(suffix.display().to_string());
        }
    }
    None
}

// Only duplicate folder names need the extra line. Use the same breakpoint
// for the row and its logical pitch, including while zoomed.
fn stack_folder_hint(width: f32, has_hint: bool) -> bool {
    has_hint && px(width) < zpx(280.)
}

/// One entry of the sidebar list, in draw order.
enum SidebarItem {
    ProjectsLabel,
    /// No projects created yet.
    NoProjects,
    ProjectHeader(keel_proto::projects::Project, bool, bool),
    SpacesHeader(f32),
    Header(SpaceSection, f32),
    Row(AttentionChat, keel_proto::DisplayStatus, bool),
    /// A space's "Show N more" (0: "Show less").
    More(String, usize, bool),
    /// An empty "Chats" section (top-level) or an open project with no chats (nested).
    Empty {
        id: String,
        nested: bool,
    },
    /// No folders under "Spaces" yet.
    NoSpaces,
}

/// Sidebar section heading ("Projects", "Spaces", "Chats") with a collapsible chevron.
fn section_title(
    label: &'static str,
    chevron: AnyElement,
    group: Option<&'static str>,
    t: Tokens,
) -> gpui::Div {
    let base = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(zpx(6.))
        .text_size(zpx(12.))
        .font_weight(gpui::FontWeight::SEMIBOLD);
    let chevron_box = div()
        .size(zpx(14.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .child(chevron);
    if let Some(g) = group {
        base.child(hover_nudge(
            ElementId::Name(format!("{g}-title").into()),
            g,
            c(t.text_muted),
            c(t.text),
            0.,
            false,
            div().child(label),
        ))
        .child(hover_nudge(
            ElementId::Name(format!("{g}-chev").into()),
            g,
            c(t.text_faint).opacity(0.85),
            c(t.text_muted),
            0.,
            false,
            chevron_box,
        ))
    } else {
        base.text_color(c(t.text_muted))
            .child(label)
            .child(chevron_box.text_color(c(t.text_faint).opacity(0.85)))
    }
}

/// An empty group or its creation action.
/// Top-level groups align with their section label (8 px); nested folders align with the folder title (32 px).
fn empty_row(
    id: String,
    label: &'static str,
    nested: bool,
    actionable: bool,
    t: Tokens,
) -> gpui::Stateful<gpui::Div> {
    let left_pad = if nested { 32. } else { 8. };
    div()
        .id(ElementId::Name(id.into()))
        .h(zpx(EMPTY_ROW_HEIGHT))
        .flex_none()
        .pl(zpx(left_pad))
        .pr(zpx(8.))
        .rounded(zpx(8.))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .text_size(zpx(12.5))
        .line_height(zpx(16.))
        .text_color(c(t.text_muted))
        .when(actionable, |d| {
            d.role(gpui::Role::Button)
                .aria_label(label)
                .focusable()
                .tab_stop(true)
                .focus_visible(|d| d.shadow(super::controls::settings_focus_outline(t)))
                .cursor_pointer()
                .hover(|s| s.text_color(c(t.text)))
                .hover_fade(c(t.hover), None)
                .active(|s| s.opacity(crate::style::PRESS_OPACITY))
        })
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(label),
        )
        .when(actionable, |d| d.child(Icon::Plus.el(zpx(13.))))
}

/// A small hover action in a space header.
pub(super) fn header_button(id: String, icon: Icon, t: Tokens) -> gpui::Stateful<gpui::Div> {
    div()
        .id(ElementId::Name(id.into()))
        .size(zpx(20.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(crate::style::r_sm())
        .text_color(c(t.text_faint))
        .cursor_pointer()
        .hover(|s| s.text_color(c(t.text)))
        .hover_fade(c(t.hover), Some(c(t.selected)))
        .child(icon.el(zpx(13.)))
}

impl KeelWindow {
    pub(super) fn render_sidebar(&mut self, t: Tokens, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .relative()
            .w(px(self.state.sidebar_width()))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .bg(c(t.window))
            .border_r_1()
            .border_color(c(t.border))
            .child(self.render_sidebar_titlebar(t, cx))
            .child(self.render_sidebar_body(t, cx))
            .child(self.render_resize_handle(t, cx))
    }

    /// The collapsed sidebar, peeking: a floating card under the header pill
    /// that slides in from the left. It overlays the content instead of
    /// pushing it, and closes when the pointer leaves.
    pub(super) fn render_sidebar_peek(
        &mut self,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let reduced = self.reduced();
        let leaving = self.peek_closing;
        if !self.state.ui_settings.sidebar_collapsed
            || !(self.sidebar_peek || (leaving && !reduced))
        {
            return None;
        }
        let panel = div()
            .id("sidebar-peek")
            .absolute()
            .top(HEADER_HEIGHT)
            .bottom(zpx(8.))
            .w(px(self.state.sidebar_width()))
            .occlude()
            .floating_surface(t)
            .bg(c(t.window))
            .overflow_hidden()
            .flex()
            .flex_col()
            .pt_1()
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| this.peek_hover(*hovered, cx)))
            .child(self.render_sidebar_body(t, cx));
        let shown = self
            .peek_motion
            .filter(|_| !reduced)
            .map_or(if leaving { 0. } else { 1. }, |m| m.chevron(Instant::now()));
        Some(
            panel
                .left(px(8. - 16. * (1. - shown)))
                .opacity(shown)
                .into_any_element(),
        )
    }

    /// Filter, prompts, the chat list and the selection bar: everything but
    /// the titlebar row and the resize grip, shared by docked and peeking.
    fn render_sidebar_body(&mut self, t: Tokens, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(self.render_sidebar_pages_nav(t, cx))
            .children(self.render_rename_prompt(t, cx))
            .child(self.render_chat_list(t, cx))
            .children(self.render_selection_bar(t, cx))
            .child(self.render_sidebar_footer(t, cx))
    }

    fn render_sidebar_pages_nav(&mut self, t: Tokens, cx: &mut Context<Self>) -> impl IntoElement {
        use super::main_route::MainRoute;
        let route = self.main_route();
        let bots_active = matches!(route, MainRoute::Bots | MainRoute::BotChat)
            && !self.settings_surface.is_open();
        let skills_active = route == MainRoute::Skills && !self.settings_surface.is_open();
        let mcp_active = route == MainRoute::Mcp && !self.settings_surface.is_open();
        let automations_active =
            route == MainRoute::Automations && !self.settings_surface.is_open();
        let auto_unread = self.state.automation_unread_count();
        let tools_closed = self.state.is_section_collapsed("tools");
        let tools_active = skills_active || mcp_active || automations_active;
        let reveal = self
            .sidebar_folds
            .get("sec:tools")
            .filter(|_| !self.reduced())
            .map_or(if tools_closed { 0. } else { 1. }, |m| {
                m.content(Instant::now())
            });
        let count = || {
            div()
                .flex_none()
                .px(zpx(6.))
                .py(zpx(1.))
                .rounded_full()
                .bg(c(t.accent).opacity(0.16))
                .text_size(zpx(11.))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(c(t.accent))
                .child(auto_unread.to_string())
        };
        let reduced = self.reduced();
        let (_coworkers, running, awaiting) = self.bots_fleet_counts();
        let bots_indicator = if awaiting > 0 {
            status_dot(
                keel_proto::DisplayStatus::AwaitingInput,
                "sidebar-bots-await",
                t,
                reduced,
            )
        } else if running > 0 {
            status_dot(
                keel_proto::DisplayStatus::Running,
                "sidebar-bots-run",
                t,
                reduced,
            )
        } else {
            None
        };

        let nav_row_base = |id: &'static str, icon: Icon, label: &'static str, active: bool| {
            div()
                .id(id)
                .role(gpui::Role::Button)
                .aria_label(label)
                .focusable()
                .tab_stop(true)
                .focus_visible(|d| d.shadow(super::controls::settings_focus_outline(t)))
                .hover_probe(id)
                .h(zpx(crate::style::NAV_ITEM_H))
                .px(zpx(8.))
                .rounded(zpx(8.))
                .border_1()
                .border_color(if active {
                    c(t.border).opacity(0.65)
                } else {
                    gpui::transparent_black()
                })
                .flex()
                .flex_row()
                .items_center()
                .gap(zpx(9.))
                .text_size(zpx(13.5))
                .line_height(zpx(18.))
                .font_weight(if active {
                    gpui::FontWeight::MEDIUM
                } else {
                    gpui::FontWeight::NORMAL
                })
                .when(active, |d| d.bg(c(t.selected)))
                .hover_fade_when(!active, c(t.hover), Some(c(t.selected)))
                .child(
                    div()
                        .size(zpx(16.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(hover_nav_icon(
                            ElementId::Name(format!("{id}-icon").into()),
                            id,
                            icon,
                            zpx(16.),
                            c(if id == "sidebar-new-chat-btn" {
                                t.accent
                            } else {
                                t.text_muted
                            }),
                            c(t.text),
                            active,
                        )),
                )
                .child(hover_nudge(
                    ElementId::Name(format!("{id}-label").into()),
                    id,
                    c(if id == "sidebar-new-chat-btn" {
                        t.text
                    } else {
                        t.text_muted
                    }),
                    c(t.text),
                    0.,
                    active,
                    div().flex_1().child(label),
                ))
        };
        let nav_row = |id, icon, label, active: bool| {
            nav_row_base(id, icon, label, active)
                .cursor_pointer()
                .active(|s| s.opacity(crate::style::PRESS_OPACITY))
        };

        div()
            .flex_none()
            .px(zpx(10.))
            .pt(zpx(2.))
            .flex()
            .flex_col()
            .gap(zpx(2.))
            .child(
                nav_row(
                    "sidebar-new-chat-btn",
                    Icon::NavNewChat,
                    "New Chat",
                    false,
                )
                .bg(c(t.hover))
                .font_weight(gpui::FontWeight::MEDIUM)
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.start_new_chat(cx);
                    this.composer.update(cx, |s, cx| s.focus(window, cx));
                })),
            )
            .child(
                nav_row("sidebar-bots-btn", Icon::NavBots, "Team", bots_active)
                    .children(bots_indicator)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        if this.main_page() == crate::view::main_route::MainPage::Bots
                            && !this.settings_surface.is_open()
                        {
                            if this.bots.selected_bot.is_some() {
                                this.bots.selected_bot = None;
                                this.bots.show_header_menu = false;
                                this.bots.right_pane_gen = this.bots.right_pane_gen.wrapping_add(1);
                                cx.notify();
                            } else if this.active_bot().is_none() {
                                this.close_pages();
                                cx.notify();
                            }
                        } else {
                            this.open_bots_page(cx);
                        }
                    })),
            )
            .child(
                nav_row(
                    "sidebar-tools",
                    Icon::NavTools,
                    "Tools",
                    tools_closed && tools_active,
                )
                .aria_expanded(!tools_closed)
                .when(tools_closed && auto_unread > 0, |d| {
                    d.aria_description(format!("{auto_unread} unread automations"))
                })
                .when(tools_closed && auto_unread > 0, |d| d.child(count()))
                .child(self.render_fold_chevron("sec:tools", tools_closed))
                .on_click(
                    cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.toggle_section_fold("tools", cx)
                    }),
                ),
            )
            .when(reveal > 0., |d| {
                d.child(
                    div()
                        .flex_none()
                        .overflow_hidden()
                        .h(zpx((crate::style::NAV_ITEM_H * 3. + 4.) * reveal))
                        .pl(zpx(12.))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(zpx(2.))
                                .opacity(reveal)
                                .child(
                                    nav_row(
                                        "sidebar-skills-btn",
                                        Icon::NavSkills,
                                        "Skills",
                                        skills_active,
                                    )
                                    .on_click(cx.listener(
                                        |this, _: &ClickEvent, _, cx| {
                                            if this.main_page()
                                                == crate::view::main_route::MainPage::Skills
                                                && !this.settings_surface.is_open()
                                            {
                                                this.close_pages();
                                                cx.notify();
                                            } else {
                                                this.open_skills(cx);
                                            }
                                        },
                                    )),
                                )
                                .child(
                                    nav_row(
                                        "sidebar-mcp-btn",
                                        Icon::NavMcp,
                                        "MCP",
                                        mcp_active,
                                    )
                                    .on_click(cx.listener(
                                        |this, _: &ClickEvent, _, cx| {
                                            if this.main_page()
                                                == crate::view::main_route::MainPage::Mcp
                                                && !this.settings_surface.is_open()
                                            {
                                                this.close_pages();
                                                cx.notify();
                                            } else {
                                                this.open_mcp_page(cx);
                                            }
                                        },
                                    )),
                                )
                                .child(
                                    nav_row(
                                        "sidebar-automations",
                                        Icon::NavAutomations,
                                        "Automations",
                                        automations_active,
                                    )
                                    .when(auto_unread > 0 && !tools_closed, |d| d.child(count()))
                                    .on_click(cx.listener(
                                        |this, _: &ClickEvent, _, cx| {
                                            if this.main_page()
                                                == crate::view::main_route::MainPage::Automations
                                                && !this.settings_surface.is_open()
                                            {
                                                this.close_pages();
                                                cx.notify();
                                            } else {
                                                this.open_automations_page(cx);
                                            }
                                        },
                                    )),
                                ),
                        ),
                )
            })
            .child(
                div()
                    .pt(zpx(6.))
                    .pb(zpx(8.))
                    .px(zpx(4.))
                    .child(div().h(zpx(1.)).w_full().bg(c(t.border).opacity(0.55))),
            )
    }

    fn render_sidebar_footer(&mut self, t: Tokens, cx: &mut Context<Self>) -> impl IntoElement {
        let settings_active = self.settings_surface.is_open();
        div()
            .flex_none()
            .px(zpx(10.))
            .pb(zpx(8.))
            .flex()
            .flex_col()
            .child(
                div()
                    .pb(zpx(6.))
                    .px(zpx(4.))
                    .child(div().h(zpx(1.)).w_full().bg(c(t.border).opacity(0.55))),
            )
            .children(self.render_sidebar_update(t, cx))
            .child(
                div()
                    .id("sidebar-settings-btn")
                    .role(gpui::Role::Button)
                    .aria_label("Settings")
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.shadow(super::controls::settings_focus_outline(t)))
                    .hover_probe("sidebar-settings-btn")
                    .h(zpx(crate::style::NAV_ITEM_H))
                    .px(zpx(8.))
                    .rounded(zpx(8.))
                    .border_1()
                    .border_color(if settings_active {
                        c(t.border).opacity(0.65)
                    } else {
                        gpui::transparent_black()
                    })
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(9.))
                    .cursor_pointer()
                    .text_size(zpx(13.5))
                    .line_height(zpx(18.))
                    .font_weight(if settings_active {
                        gpui::FontWeight::MEDIUM
                    } else {
                        gpui::FontWeight::NORMAL
                    })
                    .when(settings_active, |d| d.bg(c(t.selected)))
                    .hover_fade_when(!settings_active, c(t.hover), Some(c(t.selected)))
                    .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                    .child(
                        div()
                            .size(zpx(16.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(hover_nav_icon(
                                "sidebar-settings-btn-icon",
                                "sidebar-settings-btn",
                                Icon::NavSettings,
                                zpx(16.),
                                c(t.text_muted),
                                c(t.text),
                                settings_active,
                            )),
                    )
                    .child(hover_nudge(
                        "sidebar-settings-btn-label",
                        "sidebar-settings-btn",
                        c(t.text_muted),
                        c(t.text),
                        0.,
                        settings_active,
                        div().flex_1().child("Settings"),
                    ))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.toggle_settings(cx);
                    })),
            )
    }

    /// Top row: room for the traffic lights and window drag.
    fn render_sidebar_titlebar(&mut self, _t: Tokens, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .h(HEADER_HEIGHT)
            .flex_none()
            .pl(self.traffic_lights_inset())
            .pr_2()
            .flex()
            .flex_row()
            .items_center()
            .child(drag_region("sidebar-drag"))
    }

    /// A thin grab strip on the right edge; the drag itself is tracked on the root.
    fn render_resize_handle(&mut self, t: Tokens, cx: &mut Context<Self>) -> impl IntoElement {
        let active = self.resizing_sidebar;
        div()
            .id("sidebar-resize-handle")
            .absolute()
            .top_0()
            .bottom_0()
            .right(zpx(-3.))
            .w(zpx(6.))
            .cursor_col_resize()
            .flex()
            .justify_center()
            .child(
                div()
                    .w(zpx(2.))
                    .h_full()
                    .when(active, |d| d.bg(c(t.accent)))
                    .when(!active, |d| d.hover(|s| s.bg(c(t.border)))),
            )
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, event: &gpui::MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    if event.click_count >= 2 {
                        // Double-click resets the width.
                        this.state.ui_settings.sidebar_width = None;
                        this.state.save_settings();
                    } else {
                        this.resizing_sidebar = true;
                    }
                    cx.notify();
                }),
            )
    }

    pub(super) fn animate_sidebar_fold(&mut self, key: String, open: bool) {
        if let Some(motion) = retarget_fold(self.sidebar_folds.remove(&key), open, self.reduced()) {
            self.sidebar_folds.insert(key, motion);
        }
    }

    pub(super) fn render_fold_chevron(&self, key: &str, collapsed: bool) -> AnyElement {
        let fraction = self
            .sidebar_folds
            .get(key)
            .filter(|m| !self.reduced() && m.opening() != collapsed)
            .map_or(if collapsed { 0. } else { 1. }, |m| {
                m.chevron(Instant::now())
            });
        Icon::ChevronDown
            .el(zpx(12.))
            .with_transformation(gpui::Transformation::rotate(gpui::radians(
                crate::motion::chevron_radians(fraction),
            )))
            .into_any_element()
    }

    pub(super) fn toggle_section_fold(&mut self, section: &str, cx: &mut Context<Self>) {
        self.animate_sidebar_fold(
            format!("sec:{section}"),
            self.state.is_section_collapsed(section),
        );
        self.state.toggle_section_collapsed(section);
        cx.notify();
    }

    fn render_projects_header(
        &mut self,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let menu_open = self.show_projects_menu;
        let collapsed = self.state.is_section_collapsed("projects");
        let chevron = self.render_fold_chevron("sec:projects", collapsed);
        div()
            .id("projects-header-group")
            .role(gpui::Role::Button)
            .aria_label("Projects")
            .focusable()
            .tab_stop(true)
            .focus_visible(|s| s.shadow(super::controls::settings_focus_outline(t)))
            .aria_expanded(!collapsed)
            .flex_none()
            .hover_probe("projects-header")
            .group("projects-header")
            .h(zpx(SECTION_HEADER_HEIGHT))
            .px(zpx(8.))
            .rounded(zpx(8.))
            .cursor_pointer()
            .active(|s| s.opacity(crate::style::PRESS_OPACITY))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.toggle_section_fold("projects", cx);
            }))
            .child(section_title(
                "Projects",
                chevron,
                Some("projects-header"),
                t,
            ))
            .child(reveal_on_hover(
                "projects-overflow-reveal",
                "projects-header",
                if menu_open { 1. } else { 0. },
                1.,
                div()
                    .relative()
                    .child(
                        header_button("projects-overflow-btn".into(), Icon::Ellipsis, t).on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| {
                                cx.stop_propagation();
                                if this.menu_just_dismissed("projects-overflow-menu") {
                                    return;
                                }
                                this.show_projects_menu = !this.show_projects_menu;
                                cx.notify();
                            }),
                        ),
                    )
                    .children(
                        self.menu_phase("projects-overflow-menu", self.show_projects_menu, cx)
                            .map(|leaving| self.render_projects_menu(leaving, t, cx)),
                    ),
            ))
    }

    fn render_projects_menu(
        &mut self,
        leaving: Option<u64>,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let in_select = self.project_select_mode;
        let mut items: Vec<AnyElement> = vec![
            menu_action("projects-menu-new", Icon::Plus.el(zpx(14.)), false, t)
                .child("New project")
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.show_projects_menu = false;
                    this.open_project_modal(window, cx);
                }))
                .into_any_element(),
        ];
        if !self.projects.store.projects.is_empty() {
            items.push(menu_separator(t).into_any_element());
            items.push(
                menu_action("projects-menu-delete", Icon::Trash.el(zpx(14.)), true, t)
                    .child(if in_select {
                        "Exit selection"
                    } else {
                        "Delete projects"
                    })
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.show_projects_menu = false;
                        if this.project_select_mode {
                            this.exit_project_select_mode(cx);
                        } else {
                            this.enter_project_select_mode(cx);
                        }
                    }))
                    .into_any_element(),
            );
        }
        let dismiss = cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
            this.note_menu_dismissed("projects-overflow-menu");
            this.show_projects_menu = false;
            cx.notify();
        });
        sidebar_menu(
            "projects-overflow-menu",
            t,
            176.,
            leaving,
            self.reduced(),
            dismiss,
            items,
        )
    }

    /// "Spaces" over the sections, or a way back out of a focused space;
    /// the app's overflow menu on the right.
    fn render_sidebar_header(
        &mut self,
        gap: f32,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let focused = self.state.space_filter.is_some();
        let collapsed = !focused && self.state.is_section_collapsed("spaces");
        let chevron = self.render_fold_chevron("sec:spaces", collapsed);
        div()
            .id("spaces-header-wrap")
            .flex_none()
            .pt(zpx(gap))
            .child(
                div()
                    .id("spaces-header-group")
                    .when(!focused, |d| {
                        d.role(gpui::Role::Button)
                            .aria_label("Spaces")
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(|s| s.shadow(super::controls::settings_focus_outline(t)))
                            .aria_expanded(!collapsed)
                    })
                    .hover_probe("spaces-header")
                    .group("spaces-header")
                    .h(zpx(SECTION_HEADER_HEIGHT))
                    .px(zpx(8.))
                    .rounded(zpx(8.))
                    .when(!focused, |d| {
                        d.cursor_pointer()
                            .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.toggle_section_fold("spaces", cx);
                            }))
                    })
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .when(!focused, |d| {
                        d.child(section_title("Spaces", chevron, Some("spaces-header"), t))
                    })
                    .when(focused, |d| {
                        d.child(
                            div()
                                .id("unfocus-space-btn")
                                .px_1p5()
                                .py_0p5()
                                .rounded(crate::style::r_md())
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_1()
                                .cursor_pointer()
                                .t_small()
                                .text_color(c(t.text_muted))
                                .hover(|s| s.text_color(c(t.text)))
                                .hover_fade(c(t.hover), None)
                                .child(Icon::ChevronDown.el(zpx(12.)).with_transformation(
                                    gpui::Transformation::rotate(gpui::percentage(0.25)),
                                ))
                                .child("All spaces")
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.state.space_filter = None;
                                    cx.notify();
                                })),
                        )
                    })
                    .child(reveal_on_hover(
                        "spaces-overflow-reveal",
                        "spaces-header",
                        if self.state.show_overflow_menu {
                            1.
                        } else {
                            0.
                        },
                        1.,
                        div()
                            .relative()
                            .child(
                                header_button("overflow-btn".into(), Icon::Ellipsis, t).on_click(
                                    cx.listener(|this, _: &ClickEvent, _, cx| {
                                        cx.stop_propagation();
                                        if this.menu_just_dismissed("overflow-menu") {
                                            return;
                                        }
                                        this.state.show_overflow_menu =
                                            !this.state.show_overflow_menu;
                                        this.state.space_menu = None;
                                        cx.notify();
                                    }),
                                ),
                            )
                            .children(
                                self.menu_phase("overflow-menu", self.state.show_overflow_menu, cx)
                                    .map(|leaving| self.render_overflow_menu(leaving, t, cx)),
                            ),
                    )),
            )
    }

    /// A space header's ⋯: new chat here, focus, rename, delete.
    fn render_space_menu(
        &mut self,
        space_id: String,
        leaving: Option<u64>,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let focused = self.state.space_filter.is_some();
        let (new_id, focus_id, ren, del) = (
            space_id.clone(),
            space_id.clone(),
            space_id.clone(),
            space_id,
        );
        let items: Vec<AnyElement> = vec![
            menu_action("space-new-chat", Icon::Plus.el(zpx(14.)), false, t)
                .child("New chat")
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.state.space_menu = None;
                    this.new_chat_in_space(new_id.clone(), cx);
                }))
                .into_any_element(),
            menu_action(
                "space-focus",
                if focused {
                    Icon::EyeOff.el(zpx(14.))
                } else {
                    Icon::Eye.el(zpx(14.))
                },
                false,
                t,
            )
            .child(if focused {
                "Show all spaces"
            } else {
                "Show only this space"
            })
            .when(!focused, |d| d.child(menu_hint("⌥-click", t)))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.state.space_menu = None;
                this.state.new_chat_no_project = false;
                this.state.space_filter = if focused {
                    None
                } else {
                    Some(focus_id.clone())
                };
                cx.notify();
            }))
            .into_any_element(),
            menu_separator(t).into_any_element(),
            menu_action("rename-space-action", Icon::FilePen.el(zpx(14.)), false, t)
                .child("Rename")
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.start_rename(ren.clone(), window, cx);
                }))
                .into_any_element(),
            menu_action("delete-space-action", Icon::Trash.el(zpx(14.)), true, t)
                .child("Delete")
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.state.space_menu = None;
                    this.ask_delete_space(del.clone(), cx);
                }))
                .into_any_element(),
        ];
        let dismiss = cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
            this.note_menu_dismissed("space-menu");
            this.state.space_menu = None;
            cx.notify();
        });
        sidebar_menu_at(
            "space-menu",
            t,
            220.,
            46.,
            0.,
            leaving,
            self.reduced(),
            dismiss,
            items,
        )
    }

    /// The new-chat screen, set to start in `space_id`.
    fn new_chat_in_space(&mut self, space_id: String, cx: &mut Context<Self>) {
        self.projects.picked = None;
        if self
            .state
            .spaces
            .get(&space_id)
            .is_some_and(|s| self.state.is_scratch_space(s))
        {
            self.use_no_project_for_new_chat(cx);
        } else {
            self.state.new_chat_no_project = false;
            self.state.new_chat_space = Some(space_id);
        }
        self.create_new_session(None, None, cx);
    }

    fn render_overflow_menu(
        &mut self,
        leaving: Option<u64>,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let in_select = self.select_mode || !self.selected_chats.is_empty();
        let mut items: Vec<AnyElement> = vec![
            menu_action("select-sessions", Icon::ListChecks.el(zpx(14.)), false, t)
                .child(if in_select {
                    "Exit selection"
                } else {
                    "Select chats"
                })
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.state.show_overflow_menu = false;
                    if this.select_mode || !this.selected_chats.is_empty() {
                        this.exit_select_mode(cx);
                    } else {
                        this.enter_select_mode(cx);
                    }
                }))
                .into_any_element(),
        ];
        if let Some(chat_id) = self.state.active_tab.clone() {
            items.push(menu_separator(t).into_any_element());
            items.push(
                menu_action("archive-active-chat", Icon::Archive.el(zpx(14.)), false, t)
                    .child("Archive this chat")
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.state.show_overflow_menu = false;
                        this.archive_chat(chat_id.clone(), cx);
                    }))
                    .into_any_element(),
            );
        }

        let dismiss = cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
            this.note_menu_dismissed("overflow-menu");
            this.state.show_overflow_menu = false;
            cx.notify();
        });
        sidebar_menu(
            "overflow-menu",
            t,
            192.,
            leaving,
            self.reduced(),
            dismiss,
            items,
        )
    }

    fn render_rename_prompt(
        &mut self,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let (_, current) = self.state.renaming_space.clone()?;
        Some(
            inline_card(t, t.border)
                .child(
                    div()
                        .t_small()
                        .text_color(c(t.text_muted))
                        .child(format!("Rename “{current}”")),
                )
                .child(
                    div()
                        .px_2()
                        .py_1()
                        .rounded(crate::style::r_sm())
                        .bg(c(t.input))
                        .border_1()
                        .border_color(c(t.focus))
                        .t_body()
                        .child(self.rename_input.clone()),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .justify_end()
                        .gap_1()
                        .child(
                            text_button("cancel-rename-btn", "Cancel", t).on_click(cx.listener(
                                |this, _: &ClickEvent, _, cx| {
                                    this.state.renaming_space = None;
                                    cx.notify();
                                },
                            )),
                        )
                        .child(
                            filled_button("confirm-rename-btn", "Save", t.accent, t).on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| this.save_rename(cx)),
                            ),
                        ),
                ),
        )
    }

    pub(super) fn render_delete_prompt_card(
        &mut self,
        t: Tokens,
        space_id: String,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Stateful<gpui::Div>> {
        let name = self
            .state
            .spaces
            .get(&space_id)
            .map(|s| s.name.clone())
            .unwrap_or_default();
        Some(
            div()
                .id("delete-space-card")
                .w(zpx(360.))
                .max_w(gpui::relative(0.9))
                .p_4()
                .rounded(crate::style::r_lg())
                .bg(c(t.surface))
                .border_1()
                .border_color(c(t.border))
                .floating_surface(t)
                .shadow(crate::style::elevation_modal(t))
                .flex()
                .flex_col()
                .gap_3()
                .on_click(|_: &ClickEvent, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .t_title()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(format!("Delete “{name}”?")),
                )
                .child(
                    div()
                        .t_small()
                        .text_color(c(t.text_muted))
                        .child("Its chats are removed. Files on disk stay."),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .justify_end()
                        .gap_1()
                        .child(
                            text_button("cancel-delete-space-btn", "Cancel", t).on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.dismiss_delete_space(cx)
                                }),
                            ),
                        )
                        .child(
                            filled_button("confirm-delete-space-btn", "Delete", t.danger, t)
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.delete_space(space_id.clone(), cx)
                                })),
                        ),
                ),
        )
    }

    /// While chats or projects are selected: how many, Clear, Done, Delete.
    fn render_selection_bar(&mut self, t: Tokens, cx: &mut Context<Self>) -> Option<AnyElement> {
        let is_proj = self.project_select_mode || !self.selected_projects.is_empty();
        let is_chat = self.select_mode || !self.selected_chats.is_empty();
        if !is_proj && !is_chat {
            return None;
        }
        let leaving = if is_proj {
            self.project_select_leaving.is_some()
        } else {
            self.select_leaving.is_some()
        };
        let count = if is_proj {
            self.selected_projects.len()
        } else {
            self.selected_chats.len()
        };
        let bar_n = if is_proj {
            self.project_select_mode_gen as usize
        } else {
            self.select_mode_gen as usize
        };
        let reduced = self.reduced();
        let bar = div()
            .flex_none()
            .mx_2()
            .mb_2()
            .pl_2p5()
            .pr_1p5()
            .h(zpx(36.))
            .rounded(crate::style::r_lg())
            .bg(c(t.surface))
            .border_1()
            .border_color(c(t.border))
            .shadow(crate::style::elevation_raised(t))
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .t_caption()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(c(t.text_muted))
                    .child(if count > 0 {
                        format!("{count} selected")
                    } else if is_proj {
                        "Select projects".into()
                    } else {
                        "Select chats".into()
                    }),
            )
            .when(count > 0, |d| {
                d.child(
                    text_button("clear-selection-btn", "Clear", t).on_click(cx.listener(
                        move |this, _: &ClickEvent, _, cx| {
                            if is_proj {
                                this.selected_projects.clear();
                            } else {
                                this.selected_chats.clear();
                                this.select_anchor = None;
                            }
                            cx.notify();
                        },
                    )),
                )
            })
            .child(
                text_button("done-selection-btn", "Done", t).on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        if is_proj {
                            this.exit_project_select_mode(cx);
                        } else {
                            this.exit_select_mode(cx);
                        }
                    },
                )),
            )
            .when(count > 0, |d| {
                d.child(
                    filled_button("delete-selected-btn", "Delete", t.danger, t).on_click(
                        cx.listener(move |this, _: &ClickEvent, _, cx| {
                            if is_proj {
                                this.ask_delete_projects(this.selected_projects.clone(), cx);
                            } else {
                                this.ask_delete_chats(this.selected_chats.clone(), cx);
                            }
                        }),
                    ),
                )
            });
        Some(if leaving {
            let anim_id = if is_proj {
                "proj-selection-bar-out"
            } else {
                "selection-bar-out"
            };
            crate::motion::dismiss(bar, (anim_id, bar_n), reduced)
        } else {
            let anim_id = if is_proj {
                "proj-selection-bar"
            } else {
                "selection-bar"
            };
            crate::motion::appear(bar, (anim_id, bar_n), crate::motion::BASE, 10., reduced)
                .into_any_element()
        })
    }

    fn render_chat_list(&mut self, t: Tokens, cx: &mut Context<Self>) -> impl IntoElement {
        let now = AppState::now_ms();
        let skip = self.linked_chat_ids();
        let sections = self.state.sidebar_sections_skipping(now, &skip);
        let empty = sections.iter().all(|s| s.total == 0)
            && self
                .projects
                .store
                .projects
                .iter()
                .all(|p| self.project_chats(&p.id).is_empty());
        let focused = self.state.space_filter.is_some();
        let mut paths: HashMap<&str, Vec<&str>> = HashMap::new();
        for section in &sections {
            if !section.loose
                && let Some(space) = self.state.spaces.get(&section.space_id)
            {
                paths.entry(&section.name).or_default().push(&space.path);
            }
        }
        let hints: HashMap<_, _> = sections
            .iter()
            .filter_map(|section| {
                let peers = paths.get(section.name.as_str()).filter(|v| v.len() > 1)?;
                let space = self.state.spaces.get(&section.space_id)?;
                Some((section.space_id.clone(), folder_hint(&space.path, peers)?))
            })
            .collect();

        // Lay the list out as keyed items with known heights, so a fold or a
        // re-sort can glide everything below from where it was drawn.
        let mut items: Vec<(String, f32, SidebarItem)> = Vec::new();
        let show_projects = !focused;
        let projects_collapsed = self.state.is_section_collapsed("projects");
        if show_projects && self.projects.store.projects.is_empty() {
            items.push((
                "e:projects".into(),
                EMPTY_ROW_HEIGHT + 1.,
                SidebarItem::NoProjects,
            ));
        } else if show_projects {
            items.push((
                "l:projects".into(),
                SECTION_HEADER_HEIGHT + 1.,
                SidebarItem::ProjectsLabel,
            ));
            if !projects_collapsed {
                for (p_ix, project) in self.projects.store.projects.clone().into_iter().enumerate()
                {
                    let p_id = project.id.clone();
                    let open = self.projects.unfolded.contains(&p_id);
                    let first = p_ix == 0;
                    let pitch = SECTION_HEADER_HEIGHT + 1.;
                    items.push((
                        format!("p:{p_id}"),
                        pitch,
                        SidebarItem::ProjectHeader(project, open, first),
                    ));
                    if open {
                        let project_chats = self.visible_project_chats(&p_id);
                        if project_chats.is_empty() {
                            items.push((
                                format!("e:project-{p_id}"),
                                EMPTY_ROW_HEIGHT + 1.,
                                SidebarItem::Empty {
                                    id: p_id.clone(),
                                    nested: true,
                                },
                            ));
                        } else {
                            for (chat, status) in project_chats {
                                items.push((
                                    chat.id.clone(),
                                    CHAT_ROW_PITCH,
                                    SidebarItem::Row(chat, status, true),
                                ));
                            }
                        }
                    }
                }
            }
        }

        let spaces_gap = major_section_gap(show_projects, projects_collapsed);
        let spaces_pitch = section_header_pitch(spaces_gap);
        items.push((
            "h:spaces-header".into(),
            spaces_pitch,
            SidebarItem::SpacesHeader(spaces_gap),
        ));
        let spaces_collapsed = !focused && self.state.is_section_collapsed("spaces");
        let chats_collapsed = !focused && self.state.is_section_collapsed("chats");
        // Under "Spaces", the same placeholder "Chats" gets when it's empty.
        let no_spaces = !focused && sections.iter().all(|s| s.loose);
        if no_spaces && !spaces_collapsed {
            items.push((
                "e:spaces".into(),
                EMPTY_ROW_HEIGHT + 1.,
                SidebarItem::NoSpaces,
            ));
        }
        for section in sections {
            let space_id = section.space_id.clone();
            let nested = !section.loose;
            if nested && spaces_collapsed {
                continue;
            }
            let gap = if section.loose {
                major_section_gap(!focused, spaces_collapsed)
            } else {
                0.
            };
            items.push((
                format!("h:{space_id}"),
                if stack_folder_hint(self.state.sidebar_width(), hints.contains_key(&space_id)) {
                    CHAT_ROW_PITCH + gap
                } else {
                    section_header_pitch(gap)
                },
                SidebarItem::Header(section.clone(), gap),
            ));
            if section.loose && chats_collapsed {
                continue;
            }
            for (chat, status) in section.rows {
                items.push((
                    chat.id.clone(),
                    CHAT_ROW_PITCH,
                    SidebarItem::Row(chat, status, nested),
                ));
            }
            if section.loose && section.total == 0 {
                items.push((
                    format!("e:{space_id}"),
                    EMPTY_ROW_HEIGHT + 1.,
                    SidebarItem::Empty {
                        id: space_id.clone(),
                        nested: false,
                    },
                ));
            }
            let all_shown = !focused
                && self.state.space_show_all.contains(&space_id)
                && section.total > SPACE_ROW_CAP;
            if section.hidden > 0 || all_shown {
                items.push((
                    format!("m:{space_id}"),
                    MORE_ROW_PITCH,
                    SidebarItem::More(space_id, section.hidden, nested),
                ));
            }
        }
        // Shift selection follows exactly the rendered rows, excluding folded sections.
        let order: std::rc::Rc<Vec<String>> = std::rc::Rc::new(
            items
                .iter()
                .filter_map(|(key, _, item)| {
                    matches!(item, SidebarItem::Row(..)).then(|| key.clone())
                })
                .collect(),
        );
        let mut y = 0.;
        let positions: Vec<(String, f32)> = items
            .iter()
            .map(|(key, pitch, _)| {
                let at = y;
                y += pitch;
                (key.clone(), at)
            })
            .collect();
        self.plan_glides(&positions);

        let selecting =
            self.select_mode || !self.selected_chats.is_empty() || self.select_leaving.is_some();
        let select_leaving = self.select_leaving.is_some();
        let select_gen = self.select_mode_gen;
        let exit_gen = self.rows_exit_gen;
        if self.sidebar_toggling() {
            self.row_glide.clear();
            self.row_enter.clear();
        }
        if selecting
            || self
                .sidebar_chat_menu
                .as_ref()
                .is_some_and(|id| !self.row_order.contains_key(id))
        {
            self.sidebar_chat_menu = None;
        }
        let reduced = self.reduced();
        let glide_now = std::time::Instant::now();
        let gliding = !reduced && (!self.row_glide.is_empty() || !self.row_enter.is_empty());
        let mut row_ix = 0;
        let children: Vec<AnyElement> = items
            .into_iter()
            .map(|(key, _, item)| {
                // A moved item is drawn offset from its slot, easing to 0. A
                // style, not an animation wrapper: the row keeps its identity
                // (hover, clicks) and a second move retargets smoothly.
                let offset = self.row_glide.get(&key).map_or(0., |&(from, at)| {
                    crate::motion::reorder_offset(
                        from,
                        glide_now.saturating_duration_since(at),
                        reduced,
                    )
                });
                let el = match item {
                    SidebarItem::ProjectsLabel => self.render_projects_header(t, cx),
                    SidebarItem::NoProjects => empty_row(
                        "projects-empty-row".into(),
                        "Create project",
                        false,
                        true,
                        t,
                    )
                    .on_click(cx.listener(
                        |this, _: &ClickEvent, window, cx| {
                            this.open_project_modal(window, cx);
                        },
                    )),
                    SidebarItem::ProjectHeader(project, open, first) => {
                        self.render_project_header(project, open, first, t, cx)
                    }
                    SidebarItem::SpacesHeader(gap) => self.render_sidebar_header(gap, t, cx),
                    SidebarItem::Header(section, gap) => self.render_space_header(
                        hints.get(&section.space_id).cloned(),
                        section,
                        gap,
                        t,
                        cx,
                    ),
                    SidebarItem::More(space_id, hidden, nested) => {
                        self.render_more_row(space_id, hidden, nested, t, cx)
                    }
                    SidebarItem::Empty { id, nested } => {
                        let row = empty_row(
                            format!("space-empty-row-{id}"),
                            "No chats",
                            nested,
                            !nested,
                            t,
                        );
                        if nested {
                            row
                        } else {
                            row.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.new_chat_in_space(id.clone(), cx);
                            }))
                        }
                    }
                    SidebarItem::NoSpaces => {
                        empty_row("spaces-empty-row".into(), "Add folder", false, true, t).on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.pick_folder_for_new_chat(cx);
                            }),
                        )
                    }
                    SidebarItem::Row(chat, status, nested) => {
                        let ix = row_ix;
                        row_ix += 1;
                        self.render_chat_row(
                            &chat,
                            status,
                            ix,
                            order.clone(),
                            selecting,
                            select_gen,
                            select_leaving,
                            nested,
                            t,
                            cx,
                        )
                    }
                };
                let el = el.when(offset != 0., |el| el.relative().top(px(offset)));
                if self.rows_exiting.iter().any(|id| id == &key) {
                    crate::motion::vanish(
                        el,
                        ElementId::Name(format!("row-exit-{exit_gen}-{key}").into()),
                        reduced,
                    )
                    .into_any_element()
                } else if let Some(at) = self.row_enter.get(&key) {
                    let fraction = glide_now.saturating_duration_since(*at).as_secs_f32()
                        / crate::motion::BASE.as_secs_f32();
                    el.opacity(crate::motion::ease_out(fraction.min(1.)))
                        .into_any_element()
                } else {
                    el.into_any_element()
                }
            })
            .collect();

        div()
            .id("chat-list")
            .flex_1()
            .min_h_0()
            .mb(zpx(5.))
            .overflow_y_scroll()
            .on_scroll(cx.listener(|this, _, _, cx| {
                this.sidebar_chat_menu = None;
                this.summary_hover.clear();
                this.projects.folder_card = None;
                cx.notify();
            }))
            .px(zpx(10.))
            .pb_2()
            .flex()
            .flex_col()
            .gap_px()
            // The "Add folder" action alone still leaves the list empty.
            .when(
                !show_projects && empty && children.len() <= usize::from(no_spaces) + 1,
                |d| {
                    d.child(
                        div()
                            .px_2()
                            .py_6()
                            .t_small()
                            .text_color(c(t.text_faint))
                            .child("No chats yet. Press + or just start typing."),
                    )
                },
            )
            .children(children)
            .when(gliding, |d| {
                d.child(
                    gpui::canvas(
                        |_, _, _| (),
                        |_, _, window, _| window.request_animation_frame(),
                    )
                    .absolute()
                    .top_0()
                    .left_0()
                    .size(px(0.)),
                )
            })
    }

    /// A space's header: chevron, name, and an urgent mark when folded and
    /// the marked row is not already listed. Click folds; ⌥-click shows only
    /// this space. `+` and `⋯` appear on hover.
    fn render_space_header(
        &mut self,
        hint: Option<String>,
        section: SpaceSection,
        gap: f32,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let focused = self.state.space_filter.is_some();
        let reduced = self.reduced();
        let SpaceSection {
            space_id,
            name,
            urgent,
            collapsed,
            loose,
            rows,
            ..
        } = section;
        let show_mark = header_shows_status(urgent, rows.iter().map(|(_, status)| *status));

        if loose {
            let chats_collapsed = !focused && self.state.is_section_collapsed("chats");
            let chats_chevron = self.render_fold_chevron("sec:chats", chats_collapsed);
            return div()
                .id(ElementId::Name(format!("space-header-{space_id}").into()))
                .flex_none()
                .pt(zpx(gap))
                .child(
                    div()
                        .id("chats-header-group")
                        .when(!focused, |d| {
                            d.role(gpui::Role::Button)
                                .aria_label("Chats")
                                .focusable()
                                .tab_stop(true)
                                .focus_visible(|s| {
                                    s.shadow(super::controls::settings_focus_outline(t))
                                })
                                .aria_expanded(!chats_collapsed)
                        })
                        .hover_probe("chats-header")
                        .group("chats-header")
                        .h(zpx(SECTION_HEADER_HEIGHT))
                        .px(zpx(8.))
                        .rounded(zpx(8.))
                        .when(!focused, |d| {
                            d.cursor_pointer()
                                .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.toggle_section_fold("chats", cx);
                                }))
                        })
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(section_title(
                            "Chats",
                            chats_chevron,
                            (!focused).then_some("chats-header"),
                            t,
                        )),
                );
        }

        let stacked = stack_folder_hint(self.state.sidebar_width(), hint.is_some());
        let group = format!("space-h-{space_id}");
        let menu_open = self.state.space_menu.as_deref() == Some(&space_id);
        let chevron = self.render_fold_chevron(&space_id, collapsed);
        let (toggle_id, new_id, menu_id) = (space_id.clone(), space_id.clone(), space_id.clone());
        div()
            .id(ElementId::Name(format!("space-header-{space_id}").into()))
            .flex_none()
            .pt(zpx(gap))
            .child(
                div()
                    .id(ElementId::Name(group.clone().into()))
                    .hover_probe(group.clone())
                    .group(group.clone())
                    .h(zpx(if stacked {
                        CHAT_ROW_PITCH - 1.
                    } else {
                        SECTION_HEADER_HEIGHT
                    }))
                    .px(zpx(8.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(8.))
                    .rounded(zpx(8.))
                    .when(!focused, |d| {
                        d.role(gpui::Role::Button)
                            .aria_label(name.clone())
                            .aria_expanded(!collapsed)
                            .when_some(self.state.spaces.get(&space_id), |d, space| {
                                d.aria_description(space.path.clone())
                            })
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(|s| s.shadow(super::controls::settings_focus_outline(t)))
                            .cursor_pointer()
                            .hover_fade(c(t.hover), None)
                    })
                    .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                        if this.state.space_filter.is_some() {
                            return;
                        }
                        if event.modifiers().alt {
                            this.state.new_chat_no_project = false;
                            this.state.space_filter = Some(toggle_id.clone());
                        } else {
                            this.animate_sidebar_fold(toggle_id.clone(), collapsed);
                            this.state.toggle_space_collapsed(&toggle_id);
                        }
                        cx.notify();
                    }))
                    .child(
                        div()
                            .size(zpx(16.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(c(t.text_faint))
                            .when(!focused, |d| d.child(chevron)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .when(stacked, |d| d.flex_col())
                            .when(!stacked, |d| d.flex_row().items_center().gap(zpx(6.)))
                            .child(
                                div()
                                    .min_w_0()
                                    .when(!stacked, |d| d.flex_1())
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(zpx(13.5))
                                    .line_height(zpx(18.))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(c(t.text_muted))
                                    .group_hover(group.clone(), |s| s.text_color(c(t.text)))
                                    .child(name),
                            )
                            .when_some(hint, |d, hint| {
                                d.child(
                                    div()
                                        .min_w_0()
                                        .when(!stacked, |d| d.max_w(gpui::relative(0.5)))
                                        .text_size(zpx(12.))
                                        .line_height(zpx(16.))
                                        .text_color(c(t.text_muted))
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .child(hint),
                                )
                            }),
                    )
                    .when(collapsed && show_mark, |d| {
                        d.children(status_dot(urgent, &format!("space-{space_id}"), t, reduced))
                    })
                    .child(reveal_on_hover(
                        "space-new-reveal",
                        group,
                        if menu_open { 1. } else { 0. },
                        1.,
                        div()
                            .relative()
                            .flex()
                            .flex_row()
                            .items_center()
                            .child(
                                header_button(format!("space-new-{space_id}"), Icon::Plus, t)
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                        cx.stop_propagation();
                                        this.new_chat_in_space(new_id.clone(), cx);
                                    })),
                            )
                            // A Keel-made folder: nothing to rename or delete.
                            .child(
                                header_button(format!("space-more-{space_id}"), Icon::Ellipsis, t)
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                        cx.stop_propagation();
                                        if this.menu_just_dismissed("space-menu") {
                                            return;
                                        }
                                        let open =
                                            this.state.space_menu.as_deref() == Some(&menu_id);
                                        this.state.space_menu = (!open).then(|| menu_id.clone());
                                        this.state.show_overflow_menu = false;
                                        cx.notify();
                                    })),
                            )
                            .children(
                                self.menu_phase(format!("space-menu-{space_id}"), menu_open, cx)
                                    .map(|leaving| {
                                        self.render_space_menu(space_id.clone(), leaving, t, cx)
                                    }),
                            ),
                    )),
            )
    }

    /// "Show N more" under a capped space, or "Show less" once it's open.
    fn render_more_row(
        &mut self,
        space_id: String,
        hidden: usize,
        nested: bool,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        div()
            .id(ElementId::Name(format!("space-more-row-{space_id}").into()))
            .role(gpui::Role::Button)
            .focusable()
            .tab_stop(true)
            .focus_visible(|s| s.shadow(super::controls::settings_focus_outline(t)))
            .h(zpx(MORE_ROW_HEIGHT))
            .flex_none()
            // Lines up with the group's chat titles (8 px top-level, 32 px nested).
            .pl(zpx(if nested { 32. } else { 8. }))
            .pr(zpx(8.))
            .flex()
            .items_center()
            .rounded(zpx(8.))
            .cursor_pointer()
            .t_caption()
            .text_color(c(t.text_faint))
            .hover(|s| s.text_color(c(t.text_muted)))
            .child(if hidden > 0 {
                format!("Show {hidden} more")
            } else {
                "Show less".into()
            })
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                if !this.state.space_show_all.remove(&space_id) {
                    this.state.space_show_all.insert(space_id.clone());
                }
                cx.notify();
            }))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_chat_row(
        &mut self,
        chat: &AttentionChat,
        status: keel_proto::DisplayStatus,
        ix: usize,
        order: std::rc::Rc<Vec<String>>,
        selecting: bool,
        select_gen: u64,
        select_leaving: bool,
        nested: bool,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let open_id = chat.id.clone();
        let right_click_id = chat.id.clone();
        let menu_id = chat.id.clone();
        let menu_open = self.sidebar_chat_menu.as_ref() == Some(&chat.id);
        let active = self.state.active_tab.as_deref() == Some(&chat.id);
        let selected = self.selected_chats.contains(&chat.id);
        let title = self
            .state
            .chats
            .get(&chat.id)
            .map(|c| c.title.clone())
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| "New chat".to_string());
        let action_label = format!("Actions for {title}");
        let model = self
            .state
            .chats
            .get(&chat.id)
            .filter(|c| !c.model.is_empty())
            .map(|c| {
                let (provider, name) = self.model_display_parts(&c.harness, &c.model);
                // Antigravity can report bare Gemini IDs, which imply the Google mark.
                if c.harness == "acp_antigravity" {
                    (Some("Antigravity".into()), name)
                } else {
                    (provider, name)
                }
            });
        let git = self.git_badge(&chat.id);
        let has_git = git.is_some();
        let compact_meta = has_git && px(self.state.sidebar_width()) < zpx(240.);
        let group = format!("chat-row-{}", chat.id);
        let chat_id = chat.id.clone();
        div()
            .id(ElementId::Name(group.clone().into()))
            .role(gpui::Role::Button)
            .aria_label(title.clone())
            .aria_selected(if selecting { selected } else { active })
            .focusable()
            .tab_stop(true)
            .focus_visible(|s| s.shadow(super::controls::settings_focus_outline(t)))
            .flex_none()
            .hover_probe(group.clone())
            .group(group.clone())
            .when(!selecting && self.sidebar_chat_menu.is_none(), |d| {
                let cid = chat_id.clone();
                let probe = gpui::SharedString::from(group.clone());
                d.on_hover(cx.listener(move |this, hovered: &bool, window, cx| {
                    let y =
                        crate::hover_fade::probe_top(&probe).unwrap_or(window.mouse_position().y);
                    this.chat_summary_hover(cid.clone(), f32::from(y), *hovered, cx);
                }))
            })
            .pl(zpx(if nested { 32. } else { 8. }))
            .pr(zpx(8.))
            .h(zpx(CHAT_ROW_PITCH - 1.))
            .rounded(zpx(7.))
            .border_1()
            .border_color(if selected && !active {
                c(t.border).opacity(0.35)
            } else {
                gpui::transparent_black()
            })
            .flex()
            .flex_row()
            .items_center()
            .gap(zpx(4.))
            .cursor_pointer()
            .when(active || selected, |s| s.bg(c(t.selected)))
            .when(!active && !selected, |s| s.hover_fade(c(t.hover), None))
            // ⌘-click toggles, ⇧-click selects a range; while in select mode or
            // anything is selected a plain click toggles too. Otherwise it opens.
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                this.chat_summary_press(&open_id, cx);
                let m = event.modifiers();
                let click = Click {
                    toggle: m.secondary(cx),
                    range: m.shift,
                };
                let in_select = this.select_mode || !this.selected_chats.is_empty();
                match next_selection(
                    &this.selected_chats,
                    this.select_anchor.as_deref(),
                    &order,
                    &open_id,
                    click,
                    in_select,
                ) {
                    Some((selection, anchor)) => {
                        let had = this.selected_chats.len();
                        if had > 0 && selection.is_empty() && !this.select_mode {
                            // Last item unchecked: play the exit, don't snap off.
                            this.clear_selection(cx);
                        } else {
                            this.selected_chats = selection;
                            this.select_anchor = anchor;
                            this.note_selection_changed(had, cx);
                        }
                    }
                    None => {
                        this.close_menus(cx);
                        this.close_pages();
                        this.finish_settings_exit(cx);
                        this.state.open_or_focus_tab(&open_id);
                    }
                }
                cx.notify();
            }))
            .on_mouse_down(
                gpui::MouseButton::Right,
                cx.listener(move |this, _: &gpui::MouseDownEvent, _, cx| {
                    this.chat_summary_press(&right_click_id, cx);
                    if !this.select_mode {
                        this.enter_select_mode(cx);
                    }
                    if !this.selected_chats.contains(&right_click_id) {
                        let had = this.selected_chats.len();
                        this.selected_chats.push(right_click_id.clone());
                        this.select_anchor = Some(right_click_id.clone());
                        this.note_selection_changed(had, cx);
                    }
                    cx.notify();
                }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(zpx(1.))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .when(selecting, |d| {
                                d.child(check_circle(
                                    selected,
                                    t,
                                    &chat.id,
                                    select_gen,
                                    ix,
                                    select_leaving,
                                    self.reduced(),
                                ))
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(zpx(13.5))
                                    .line_height(zpx(18.))
                                    .font_weight(if active {
                                        gpui::FontWeight::MEDIUM
                                    } else {
                                        gpui::FontWeight::NORMAL
                                    })
                                    .text_color(c(if active { t.text } else { t.text_muted }))
                                    .child(title),
                            )
                            .children(self.unread_mark(&chat.id, t)),
                    )
                    .child(
                        div()
                            // Fixed, so the row pitch holds with an empty line.
                            .h(zpx(16.))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .text_size(zpx(12.))
                            .line_height(zpx(16.))
                            .text_color(c(t.text_muted))
                            .children(model.map(|(provider, name)| {
                                div()
                                    .flex_initial()
                                    .min_w_0()
                                    .when(has_git, |d| {
                                        d.max_w(gpui::relative(if compact_meta {
                                            0.68
                                        } else {
                                            0.58
                                        }))
                                    })
                                    .overflow_hidden()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(zpx(4.5))
                                    .when_some(provider.filter(|_| !compact_meta), |d, p| {
                                        d.child(super::model_picker::provider_mark(
                                            &p,
                                            11.,
                                            c(t.text_muted),
                                            t,
                                        ))
                                    })
                                    .child(
                                        div()
                                            .flex_initial()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .child(name),
                                    )
                            }))
                            // The space is the section header now; the branch gets the room.
                            .children(git.map(|git| {
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(git)
                            })),
                    ),
            )
            .children(session_indicator(status, &chat.id, t, self.reduced()))
            .when(!selecting, |d| {
                d.child(
                    div()
                        .relative()
                        .flex_none()
                        .child(
                            div()
                                .id(ElementId::Name(format!("chat-actions-{menu_id}").into()))
                                .role(gpui::Role::Button)
                                .aria_label(action_label)
                                .focusable()
                                .tab_stop(true)
                                .size(zpx(24.))
                                .rounded(crate::style::r_sm())
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_color(c(t.text_muted))
                                .hover_fade(c(t.hover), None)
                                .when(!active && !menu_open, |b| {
                                    b.opacity(0.).group_hover(group, |s| s.opacity(1.))
                                })
                                .focus_visible(|s| {
                                    s.opacity(1.)
                                        .shadow(super::controls::settings_focus_outline(t))
                                })
                                .child(Icon::Ellipsis.el(zpx(14.)))
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    cx.stop_propagation();
                                    if this.menu_just_dismissed("sidebar-chat-actions") {
                                        return;
                                    }
                                    this.chat_summary_press(&menu_id, cx);
                                    this.sidebar_chat_menu = Some(menu_id.clone());
                                    cx.notify();
                                })),
                        )
                        .when(menu_open, |d| {
                            d.child(self.render_sidebar_chat_menu(&chat.id, t, cx))
                        }),
                )
            })
    }

    fn render_sidebar_chat_menu(&self, id: &str, t: Tokens, cx: &mut Context<Self>) -> AnyElement {
        let archive = id.to_owned();
        let delete = id.to_owned();
        let items = vec![
            menu_action("sidebar-archive", Icon::Archive.el(zpx(14.)), false, t)
                .focusable()
                .tab_stop(true)
                .focus_visible(|s| s.bg(c(t.selected)))
                .child("Archive chat")
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    this.sidebar_chat_menu = None;
                    this.archive_chat(archive.clone(), cx);
                }))
                .into_any_element(),
            menu_action("sidebar-delete", Icon::Trash.el(zpx(14.)), true, t)
                .focusable()
                .tab_stop(true)
                .focus_visible(|s| s.bg(c(t.selected)))
                .child("Delete chat…")
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    this.sidebar_chat_menu = None;
                    this.ask_delete_chats(vec![delete.clone()], cx);
                }))
                .into_any_element(),
        ];
        super::floating_menu(
            "sidebar-chat-actions",
            t,
            164.,
            None,
            self.reduced(),
            cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
                this.note_menu_dismissed("sidebar-chat-actions");
                this.sidebar_chat_menu = None;
                cx.notify();
            }),
            items,
        )
    }

    /// Compare this frame's layout with the last one. An item that moved
    /// glides from where it was drawn; an item that just appeared (a space
    /// or project unfolding, "Show more", a new chat) fades in with its siblings.
    /// A filter change redraws the list without motion.
    fn plan_glides(&mut self, items: &[(String, f32)]) {
        let filter = Some(self.state.space_filter.clone());
        let filter_matches = self.row_order_filter.as_ref() == filter.as_ref();
        let reduced = self.reduced() || self.resizing_sidebar;
        plan_glides_map(
            items,
            filter_matches,
            reduced,
            &mut self.row_order,
            &mut self.row_glide,
            &mut self.row_enter,
        );
        self.row_order_filter = filter;
    }
}

pub(super) fn plan_glides_map(
    items: &[(String, f32)],
    filter_matches: bool,
    reduced: bool,
    row_order: &mut HashMap<String, f32>,
    row_glide: &mut HashMap<String, (f32, std::time::Instant)>,
    row_enter: &mut HashMap<String, Instant>,
) {
    let now = std::time::Instant::now();
    if !reduced && filter_matches && !row_order.is_empty() {
        for (key, y) in items {
            match row_order.get(key) {
                Some(&old) if (old - y).abs() > 0.5 => {
                    // Start from where the row is drawn now (mid-glide
                    // included), so a retarget never jumps.
                    let drawn = old
                        + row_glide.get(key).map_or(0., |&(from, at)| {
                            crate::motion::reorder_offset(
                                from,
                                now.saturating_duration_since(at),
                                reduced,
                            )
                        });
                    row_glide.insert(key.clone(), (drawn - y, now));
                    row_enter.remove(key);
                }
                Some(_) => {}
                None => {
                    row_enter.insert(key.clone(), now);
                    row_glide.remove(key);
                }
            }
        }
    } else {
        row_glide.clear();
        row_enter.clear();
    }
    let order: HashMap<String, f32> = items.iter().cloned().collect();
    row_glide.retain(|id, (_, at)| {
        order.contains_key(id) && now.saturating_duration_since(*at) < crate::motion::REORDER
    });
    row_enter.retain(|id, at| {
        order.contains_key(id) && now.saturating_duration_since(*at) < crate::motion::BASE
    });
    *row_order = order;
}

impl KeelWindow {
    /// `branch +a -d`, or whichever half is known.
    fn git_badge(&self, chat_id: &str) -> Option<String> {
        let chat = self.state.chats.get(chat_id)?;
        let diff = (!chat.checkout_id.is_empty())
            .then(|| self.state.diffs.get(&chat.checkout_id))
            .flatten()
            .filter(|d| d.additions > 0 || d.deletions > 0)
            .map(|d| format!("+{} −{}", d.additions, d.deletions));
        match (chat.branch.is_empty(), diff) {
            (false, Some(diff)) => Some(format!("{} {diff}", chat.branch)),
            (false, None) => Some(chat.branch.clone()),
            (true, diff) => diff,
        }
    }
}

/// Modifiers on a sidebar row click.
#[derive(Clone, Copy, Default)]
struct Click {
    toggle: bool,
    range: bool,
}

/// The selection after clicking `id`, with the new range anchor; `None`
/// means "just open it" (a plain click with nothing selected).
fn next_selection(
    selected: &[String],
    anchor: Option<&str>,
    order: &[String],
    id: &str,
    click: Click,
    in_select_mode: bool,
) -> Option<(Vec<String>, Option<String>)> {
    if click.range {
        let anchor = anchor
            .filter(|a| order.iter().any(|o| o == a))
            .unwrap_or(id);
        let (a, b) = (
            order.iter().position(|o| o == anchor)?,
            order.iter().position(|o| o == id)?,
        );
        let mut next = selected.to_vec();
        for chat in &order[a.min(b)..=a.max(b)] {
            if !next.contains(chat) {
                next.push(chat.clone());
            }
        }
        return Some((next, Some(anchor.to_string())));
    }
    if !click.toggle && !in_select_mode && selected.is_empty() {
        return None;
    }
    let mut next = selected.to_vec();
    match next.iter().position(|s| s == id) {
        Some(ix) => {
            next.remove(ix);
        }
        None => next.push(id.to_string()),
    }
    Some((next, Some(id.to_string())))
}

/// Selection-mode checkbox at a row's left.
pub(super) fn check_circle(
    checked: bool,
    t: Tokens,
    id: &str,
    enter_gen: u64,
    index: usize,
    leaving: bool,
    reduced: bool,
) -> AnyElement {
    use gpui::AnimationExt as _;
    let circle = div()
        .size(zpx(14.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .border_1()
        .border_color(c(if checked { t.accent } else { t.text_faint }))
        .when(checked, |d| {
            d.bg(c(t.accent))
                .text_color(c(t.text_on_accent))
                .child(Icon::Check.el(zpx(9.)))
        });
    let eid = |kind: &str| ElementId::Name(format!("{kind}-{enter_gen}-{id}").into());
    // Checked pop, then enter/leave. Always go through AnyElement so the
    // branches share a type (AnimationElement vs Div is a mismatch).
    let circle: AnyElement = if checked && !reduced {
        circle
            .with_animation(
                eid("check-on"),
                gpui::Animation::new(crate::motion::FAST).with_easing(crate::motion::ease_out),
                |el, delta| el.opacity(0.55 + 0.45 * delta),
            )
            .into_any_element()
    } else {
        circle.into_any_element()
    };
    if leaving {
        crate::motion::dismiss(div().child(circle), eid("check-out"), reduced)
    } else {
        let delay_ix = index.min(8);
        crate::motion::slide_x(
            div().child(circle),
            eid("check-in"),
            -10. - delay_ix as f32,
            crate::motion::BASE,
            reduced,
        )
    }
}

fn inline_card(t: Tokens, edge: u32) -> gpui::Div {
    div()
        .mx_2()
        .mb_2()
        .p_2()
        .rounded(crate::style::r_lg())
        .bg(c(t.surface))
        .border_1()
        .border_color(c(edge))
        .flex()
        .flex_col()
        .gap_2()
}

pub(super) fn session_indicator(
    status: keel_proto::DisplayStatus,
    id: &str,
    t: Tokens,
    reduced: bool,
) -> Option<gpui::Div> {
    use keel_proto::DisplayStatus;

    let slot = div()
        .flex_none()
        .size(zpx(14.))
        .flex()
        .items_center()
        .justify_center();
    Some(match status {
        DisplayStatus::Running => {
            slot.child(crate::motion::activity_bars(id, c(t.accent), reduced))
        }
        DisplayStatus::AwaitingInput => {
            slot.child(Icon::SessionReply.el(zpx(14.)).text_color(c(t.warning)))
        }
        DisplayStatus::Aborted => slot.child(
            div()
                .w(zpx(10.))
                .h(zpx(1.75))
                .rounded_full()
                .bg(c(t.danger)),
        ),
        DisplayStatus::Unknown => {
            slot.child(Icon::SessionUnlink.el(zpx(14.)).text_color(c(t.text_muted)))
        }
        DisplayStatus::Idle => return None,
    })
}

/// A folded header shows its urgent mark only when no listed row already
/// carries that status. The count stays either way.
pub(super) fn header_shows_status(
    urgent: keel_proto::DisplayStatus,
    shown: impl IntoIterator<Item = keel_proto::DisplayStatus>,
) -> bool {
    use keel_proto::DisplayStatus;
    matches!(
        urgent,
        DisplayStatus::Running | DisplayStatus::AwaitingInput
    ) && !shown.into_iter().any(|status| status == urgent)
}

pub(super) fn text_button(
    id: &'static str,
    label: &'static str,
    t: Tokens,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .px_2()
        .py_0p5()
        .rounded(crate::style::r_md())
        .t_small()
        .text_color(c(t.text_muted))
        .cursor_pointer()
        .hover(|s| s.text_color(c(t.text)))
        .hover_fade(c(t.hover), Some(c(t.selected)))
        .child(label)
}

pub(super) fn filled_button(
    id: &'static str,
    label: &'static str,
    fill: u32,
    t: Tokens,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .px_2()
        .py_0p5()
        .rounded(crate::style::r_md())
        .bg(c(fill))
        .t_small()
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(c(t.text_on_accent))
        .cursor_pointer()
        .hover(|s| s.opacity(0.9))
        .active(|s| s.opacity(crate::style::PRESS_OPACITY))
        .child(label)
}

impl KeelWindow {
    /// A chat's unread alerts in its row, per Settings → Notifications → Badge:
    /// a count pill or a dot (amber while it waits on you, red after an error).
    fn unread_mark(&self, chat_id: &str, t: Tokens) -> Option<gpui::AnyElement> {
        use crate::notify::{NotifyEvent, RowBadge};
        let badge = self
            .unread
            .row_badge(chat_id, self.state.ui_settings.notifications.badge)?;
        let color = match self.unread.latest(chat_id) {
            Some(NotifyEvent::NeedsInput) => t.warning,
            Some(NotifyEvent::Error) => t.danger,
            _ => t.accent,
        };
        Some(match badge {
            RowBadge::Dot => div()
                .size(zpx(7.))
                .flex_none()
                .rounded_full()
                .bg(c(color))
                .into_any_element(),
            RowBadge::Count(n) => div()
                .flex_none()
                .min_w(zpx(16.))
                .h(zpx(16.))
                .px(zpx(4.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(c(color))
                .t_caption()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(c(t.text_on_accent))
                .child(if n > 99 {
                    "99+".to_string()
                } else {
                    n.to_string()
                })
                .into_any_element(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sidebar_folder_hints_use_shortest_distinct_parent() {
        let paths = [
            "/one/dev/workspace",
            "/two/dev/workspace",
            "/two/docs/workspace",
        ];
        assert_eq!(folder_hint(paths[0], &paths).as_deref(), Some("one/dev"));
        assert_eq!(folder_hint(paths[2], &paths).as_deref(), Some("docs"));
        assert_eq!(folder_hint("", &paths), None);
        assert_eq!(folder_hint(paths[1], &[paths[1]; 2]), None);
    }

    #[test]
    fn sidebar_fold_reverses_and_respects_reduced_motion() {
        let first = retarget_fold(None, true, false).unwrap();
        let reverse = retarget_fold(Some(first), false, false).unwrap();
        assert!(!reverse.opening());
        assert!(reverse.chevron(Instant::now()) < 0.5);
        assert!(retarget_fold(Some(reverse), true, true).is_none());
    }

    #[test]
    fn sidebar_reduced_motion_clears_in_flight_rows() {
        let mut order = HashMap::from([("a".to_string(), 10.)]);
        let mut glide = HashMap::from([("a".to_string(), (10., Instant::now()))]);
        let mut entering = HashMap::from([("b".to_string(), Instant::now())]);
        plan_glides_map(
            &[("a".into(), 0.), ("b".into(), 44.)],
            true,
            true,
            &mut order,
            &mut glide,
            &mut entering,
        );
        assert!(glide.is_empty() && entering.is_empty());
        assert_eq!(order["b"], CHAT_ROW_PITCH);
    }

    #[test]
    fn folded_header_hides_a_mark_the_row_already_shows() {
        use keel_proto::DisplayStatus;
        assert!(!header_shows_status(
            DisplayStatus::Running,
            [DisplayStatus::Running]
        ));
        assert!(header_shows_status(DisplayStatus::Running, []));
        assert!(header_shows_status(
            DisplayStatus::Running,
            [DisplayStatus::Idle]
        ));
        assert!(!header_shows_status(
            DisplayStatus::AwaitingInput,
            [DisplayStatus::AwaitingInput]
        ));
        assert!(!header_shows_status(DisplayStatus::Idle, []));
        assert!(!header_shows_status(
            DisplayStatus::Aborted,
            [DisplayStatus::Aborted]
        ));
    }

    #[test]
    fn row_clicks_open_toggle_and_select_ranges() {
        let order: Vec<String> = ["a", "b", "c", "d"].map(String::from).to_vec();
        let plain = Click::default();
        let cmd = Click {
            toggle: true,
            range: false,
        };
        let shift = Click {
            toggle: false,
            range: true,
        };
        // Nothing selected and not in select mode: a plain click opens.
        assert!(next_selection(&[], None, &order, "b", plain, false).is_none());
        // In select mode: a plain click toggles even with nothing selected.
        let (sel, anchor) = next_selection(&[], None, &order, "b", plain, true).unwrap();
        assert_eq!(
            (sel.clone(), anchor.as_deref()),
            (vec!["b".to_string()], Some("b"))
        );
        // ⌘ starts a selection; then plain clicks toggle.
        let (sel, anchor) = next_selection(&[], None, &order, "b", cmd, false).unwrap();
        assert_eq!(
            (sel.clone(), anchor.as_deref()),
            (vec!["b".to_string()], Some("b"))
        );
        let (sel, _) = next_selection(&sel, Some("b"), &order, "d", plain, false).unwrap();
        assert_eq!(sel, ["b", "d"]);
        let (sel, _) = next_selection(&sel, Some("d"), &order, "b", plain, false).unwrap();
        assert_eq!(sel, ["d"]);
        // ⇧ fills from the anchor, either direction, without duplicates.
        let (sel, _) = next_selection(&sel, Some("d"), &order, "b", shift, false).unwrap();
        assert_eq!(sel, ["d", "b", "c"]);
    }

    #[test]
    fn project_and_space_glides_are_unified() {
        let mut row_order = HashMap::new();
        let mut row_glide = HashMap::new();
        let mut row_enter = HashMap::new();

        // Frame 1: Project 1 open with 2 chats, followed by Spaces header and a space chat
        let initial_items = vec![
            ("l:projects".to_string(), 0.0),
            ("p:p1".to_string(), 33.0),
            ("c1".to_string(), 62.0),
            ("c2".to_string(), 109.0),
            ("h:spaces-header".to_string(), 156.0),
            ("h:s1".to_string(), 189.0),
            ("c3".to_string(), 218.0),
        ];
        plan_glides_map(
            &initial_items,
            true,
            false,
            &mut row_order,
            &mut row_glide,
            &mut row_enter,
        );
        assert!(row_glide.is_empty());
        assert!(row_enter.is_empty());

        // Frame 2: Project 1 folds -> c1 and c2 are hidden
        // h:spaces-header moves from 156 to 62 (drawn - new = 94.0)
        // h:s1 moves from 189 to 95 (drawn - new = 94.0)
        // c3 moves from 218 to 124 (drawn - new = 94.0)
        let folded_items = vec![
            ("l:projects".to_string(), 0.0),
            ("p:p1".to_string(), 33.0),
            ("h:spaces-header".to_string(), 62.0),
            ("h:s1".to_string(), 95.0),
            ("c3".to_string(), 124.0),
        ];
        plan_glides_map(
            &folded_items,
            true,
            false,
            &mut row_order,
            &mut row_glide,
            &mut row_enter,
        );
        assert!(!row_order.contains_key("c1"));
        assert!(!row_order.contains_key("c2"));

        let (spaces_header_offset, _) = *row_glide.get("h:spaces-header").unwrap();
        assert!((spaces_header_offset - 94.0).abs() < 1e-4);
        let (s1_offset, _) = *row_glide.get("h:s1").unwrap();
        assert!((s1_offset - 94.0).abs() < 1e-4);
        let (c3_offset, _) = *row_glide.get("c3").unwrap();
        assert!((c3_offset - 94.0).abs() < 1e-4);

        // Simulate completion of the fold glide
        row_glide.clear();

        // Frame 3: Project 1 unfolds -> c1 and c2 enter, Spaces and below glide down (-94.0)
        plan_glides_map(
            &initial_items,
            true,
            false,
            &mut row_order,
            &mut row_glide,
            &mut row_enter,
        );
        assert!(row_enter.contains_key("c1"));
        assert_eq!(row_enter.get("c1"), row_enter.get("c2"));

        let (spaces_header_offset_down, _) = *row_glide.get("h:spaces-header").unwrap();
        assert!((spaces_header_offset_down - (-94.0)).abs() < 1e-4);
        let (s1_offset_down, _) = *row_glide.get("h:s1").unwrap();
        assert!((s1_offset_down - (-94.0)).abs() < 1e-4);
        let (c3_offset_down, _) = *row_glide.get("c3").unwrap();
        assert!((c3_offset_down - (-94.0)).abs() < 1e-4);
    }

    #[test]
    fn major_section_gap_stays_tight_when_collapsed_and_separates_when_expanded() {
        assert_eq!(major_section_gap(false, true), 0.0);
        assert_eq!(major_section_gap(false, false), 0.0);
        assert_eq!(major_section_gap(true, true), COLLAPSED_SECTION_GAP);
        assert_eq!(major_section_gap(true, false), SECTION_GAP);
        assert!(COLLAPSED_SECTION_GAP < SECTION_GAP);
    }
}
