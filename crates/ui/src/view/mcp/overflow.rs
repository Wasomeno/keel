//! Native overflow actions for a saved Installed MCP row.
use gpui::{
    AccessibleAction, Anchor, AnyElement, App, ClickEvent, Context, FocusHandle, IntoElement,
    KeyDownEvent, RenderOnce, Role, WeakEntity, Window, div, prelude::*,
};
use gpui_base::Popover;
use keel_theme::Tokens;

use super::{CustomFormTarget, KeelWindow, McpMode, confirm_key};
use crate::icons::Icon;
use crate::style::{KeelStyled, c, zpx};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OverflowAction {
    Edit,
    AskToRemove,
    Cancel,
    ConfirmRemove,
}

#[derive(Clone)]
struct MenuFocus {
    trigger: FocusHandle,
    first: FocusHandle,
    second: FocusHandle,
}

#[derive(IntoElement)]
pub(super) struct InstalledMcpOverflow {
    pub(super) server_id: String,
    pub(super) server_name: String,
    pub(super) open: bool,
    pub(super) closing: bool,
    pub(super) anim_gen: u64,
    pub(super) reduced: bool,
    pub(super) confirming: bool,
    pub(super) t: Tokens,
    pub(super) view: WeakEntity<KeelWindow>,
}

impl RenderOnce for InstalledMcpOverflow {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            server_id,
            server_name,
            open,
            closing,
            anim_gen,
            reduced,
            confirming,
            t,
            view,
        } = self;
        let focus = window
            .use_keyed_state(
                gpui::ElementId::Name(format!("mcp-overflow-focus-{server_id}").into()),
                cx,
                |_, cx| MenuFocus {
                    trigger: cx.focus_handle().tab_stop(true),
                    first: cx.focus_handle().tab_stop(true),
                    second: cx.focus_handle().tab_stop(true),
                },
            )
            .read(cx)
            .clone();
        let trigger_focus = focus.trigger.clone();
        let trigger = format!("mcp-more-{server_id}");
        let id_for_trigger = server_id.clone();
        let id_for_change = server_id.clone();
        let view_for_trigger = view.clone();
        let view_for_change = view.clone();
        let focus_for_change = focus.trigger.clone();

        let mounted = open || (closing && !reduced);
        Popover::new(format!("mcp-overflow-{server_id}"))
            .anchor(Anchor::TopRight)
            .offset(zpx(5.))
            .open(mounted)
            .track_focus(&focus.first)
            .trigger_with(move |_, _, _| {
                let a11y_focus = trigger_focus.clone();
                // Popover owns pointer/keyboard activation; the explicit
                // accessibility action also works without a pointer hit.
                div()
                    .id(trigger)
                    .size(zpx(26.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(crate::style::r_md())
                    .text_color(c(t.text_muted))
                    .cursor_pointer()
                    .role(Role::Button)
                    .aria_label(format!("More actions for {server_name}"))
                    .aria_expanded(open)
                    .track_focus(&trigger_focus)
                    .when(open, |d| d.bg(c(t.selected)))
                    .hover(|d| d.text_color(c(t.text)))
                    .focus_visible(|d| d.bg(c(t.selected)).text_color(c(t.text)))
                    .on_a11y_action(AccessibleAction::Click, move |_, window, cx| {
                        let _ = view_for_trigger.update(cx, |this, cx| {
                            if this
                                .mcp
                                .overflow
                                .as_ref()
                                .is_some_and(|(id, _)| id == &id_for_trigger)
                            {
                                this.dismiss_installed_mcp_overflow(window, cx);
                            } else {
                                a11y_focus.focus(window, cx);
                                this.open_installed_mcp_overflow(&id_for_trigger, &a11y_focus, cx);
                            }
                        });
                    })
                    .child(Icon::Ellipsis.el(zpx(15.)).with_transformation(
                        gpui::Transformation::rotate(gpui::radians(std::f32::consts::FRAC_PI_2)),
                    ))
                    .into_any_element()
            })
            .on_open_change(move |is_open, _, cx| {
                let _ = view_for_change.update(cx, |this, cx| {
                    if *is_open {
                        this.open_installed_mcp_overflow(&id_for_change, &focus_for_change, cx);
                    } else if this
                        .mcp
                        .overflow
                        .as_ref()
                        .is_some_and(|(id, _)| id == &id_for_change)
                    {
                        this.close_installed_mcp_overflow(cx);
                    }
                });
            })
            .content(move |_, _, _| {
                render_menu(
                    &server_id, confirming, open, anim_gen, reduced, &focus, t, &view,
                )
            })
    }
}

fn render_menu(
    id: &str,
    confirming: bool,
    open: bool,
    anim_gen: u64,
    reduced: bool,
    focus: &MenuFocus,
    t: Tokens,
    view: &WeakEntity<KeelWindow>,
) -> AnyElement {
    let arrows = focus.clone();
    let row = |label, icon: Icon, danger, action, handle: &FocusHandle| {
        let id = id.to_owned();
        let on_click = view.clone();
        let first = focus.first.clone();
        crate::view::menu_action(
            format!("mcp-overflow-{id}-{action:?}"),
            icon.el(zpx(13.)),
            danger,
            t,
        )
        .track_focus(handle)
        .role(Role::MenuItem)
        .aria_label(label)
        .focus_visible(|d| d.bg(c(t.selected)))
        .child(label)
        .on_click(move |_: &ClickEvent, window, cx| {
            let _ = on_click.update(cx, |this, cx| {
                this.use_installed_mcp_overflow(&id, action, &first, window, cx);
            });
        })
    };
    let (first, second) = if confirming {
        (
            row(
                "Cancel",
                Icon::Close,
                false,
                OverflowAction::Cancel,
                &focus.first,
            ),
            row(
                "Remove server",
                Icon::Trash,
                true,
                OverflowAction::ConfirmRemove,
                &focus.second,
            ),
        )
    } else {
        (
            row(
                "Edit",
                Icon::PenLine,
                false,
                OverflowAction::Edit,
                &focus.first,
            ),
            row(
                "Remove…",
                Icon::Trash,
                true,
                OverflowAction::AskToRemove,
                &focus.second,
            ),
        )
    };

    let menu = div()
        .id("mcp-overflow-menu")
        .role(Role::Menu)
        .aria_label(if confirming {
            "Confirm server removal"
        } else {
            "MCP server actions"
        })
        .w(zpx(158.))
        .p(zpx(4.))
        .floating_surface(t)
        .flex()
        .flex_col()
        .on_key_down(move |event: &KeyDownEvent, window, cx| {
            let key = event.keystroke.key.as_str();
            if !event.keystroke.modifiers.modified()
                && matches!(key, "up" | "down" | "home" | "end")
            {
                match key {
                    "home" => arrows.first.focus(window, cx),
                    "end" => arrows.second.focus(window, cx),
                    _ if arrows.first.is_focused(window) => arrows.second.focus(window, cx),
                    _ => arrows.first.focus(window, cx),
                }
                cx.stop_propagation();
            }
        })
        .when(confirming, |d| {
            d.child(
                div()
                    .px(zpx(8.))
                    .py(zpx(4.))
                    .t_caption()
                    .text_color(c(t.text_muted))
                    .child("Remove this server?"),
            )
        })
        .child(first)
        .child(second);

    // TopRight pins the menu's top edge below the trigger.
    let opens_up = false;
    crate::motion::popover(
        menu,
        &format!("mcp-overflow-{id}-{anim_gen}"),
        opens_up,
        (!open).then_some(anim_gen),
        reduced,
    )
}

impl KeelWindow {
    fn open_installed_mcp_overflow(
        &mut self,
        id: &str,
        trigger: &FocusHandle,
        cx: &mut Context<Self>,
    ) {
        if self.main_page() != crate::view::main_route::MainPage::Mcp
            || self.mcp.mode != McpMode::Installed
            || self.mcp.has_detail()
            || self.mcp.leaving.as_deref() == Some(id)
            || !self.mcp.saved.iter().any(|server| server.id == id)
        {
            cx.notify();
            return;
        }
        self.clear_installed_mcp_overflow();
        self.mcp.overflow_gen = self.mcp.overflow_gen.wrapping_add(1);
        self.mcp.overflow_closing = None;
        self.mcp.overflow = Some((id.to_owned(), trigger.clone()));
        cx.notify();
    }

    pub(in crate::view) fn clear_installed_mcp_overflow(&mut self) {
        self.mcp.overflow_closing = None;
        let Some((id, _)) = self.mcp.overflow.take() else {
            return;
        };
        let key = confirm_key(&id);
        if self
            .account_confirm
            .as_ref()
            .is_some_and(|(current, _)| current == &key)
        {
            self.account_confirm = None;
            self.bump_account_state(&key);
        }
    }

    /// Close the overflow menu, retaining only its existing anchored exit.
    pub(super) fn close_installed_mcp_overflow(&mut self, cx: &mut Context<Self>) {
        let Some((id, _)) = self.mcp.overflow.take() else {
            return;
        };
        let key = confirm_key(&id);
        if self
            .account_confirm
            .as_ref()
            .is_some_and(|(current, _)| current == &key)
        {
            self.account_confirm = None;
            self.bump_account_state(&key);
        }
        if self.reduced() {
            self.mcp.overflow_closing = None;
        } else {
            let seq = self.mcp.overflow_gen;
            self.mcp.overflow_closing = Some((id, seq));
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(crate::motion::POPOVER_OUT)
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if this
                        .mcp
                        .overflow_closing
                        .as_ref()
                        .is_some_and(|(_, g)| *g == seq)
                    {
                        this.mcp.overflow_closing = None;
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        cx.notify();
    }

    pub(in crate::view) fn dismiss_installed_mcp_overflow(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((_, trigger)) = self.mcp.overflow.as_ref() else {
            return false;
        };
        let trigger = trigger.clone();
        self.close_installed_mcp_overflow(cx);
        trigger.focus(window, cx);
        true
    }

    fn use_installed_mcp_overflow(
        &mut self,
        id: &str,
        action: OverflowAction,
        first: &FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.main_page() != crate::view::main_route::MainPage::Mcp
            || self.mcp.mode != McpMode::Installed
            || self.mcp.has_detail()
            || !self.mcp.saved.iter().any(|server| server.id == id)
        {
            return;
        }
        let key = confirm_key(id);
        let confirming = self
            .account_confirm
            .as_ref()
            .is_some_and(|(current, _)| current == &key);
        let owner = self.mcp.overflow.as_ref().map(|(owner, _)| owner.as_str());
        if !allowed_action(owner, id, action, confirming) {
            return;
        }
        match action {
            OverflowAction::Edit => {
                self.clear_installed_mcp_overflow();
                self.open_mcp_form(CustomFormTarget::Edit(id.to_owned()), window, cx);
            }
            OverflowAction::AskToRemove => {
                self.arm_account_confirm(key, cx);
                first.focus(window, cx); // Never focus the destructive confirmation by default.
            }
            OverflowAction::Cancel => {
                self.cancel_account_confirm(cx);
                first.focus(window, cx);
            }
            OverflowAction::ConfirmRemove => {
                self.confirm_mcp_remove(id.to_owned(), cx);
                self.dismiss_installed_mcp_overflow(window, cx);
            }
        }
    }
}

fn allowed_action(
    owner: Option<&str>,
    target: &str,
    action: OverflowAction,
    confirming: bool,
) -> bool {
    owner == Some(target)
        && matches!(
            (action, confirming),
            (OverflowAction::Edit | OverflowAction::AskToRemove, false)
                | (OverflowAction::Cancel | OverflowAction::ConfirmRemove, true)
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removal_requires_the_confirming_state_of_this_menu() {
        let allows = |action, confirming| allowed_action(Some("a"), "a", action, confirming);
        assert!(allows(OverflowAction::AskToRemove, false));
        assert!(!allows(OverflowAction::ConfirmRemove, false));
        assert!(allows(OverflowAction::ConfirmRemove, true));
        assert!(allows(OverflowAction::Cancel, true));
        assert!(!allows(OverflowAction::Edit, true));
        assert!(!allowed_action(
            Some("b"),
            "a",
            OverflowAction::ConfirmRemove,
            true
        ));
        assert!(!allowed_action(
            None,
            "a",
            OverflowAction::ConfirmRemove,
            true
        ));
    }
}
