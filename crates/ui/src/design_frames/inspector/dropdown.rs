//! Four small inspector selects built with GPUI's controlled Select and Popup.
//! Keyed state belongs to one rendered control/layer, not to the document.
//! These frequent editing controls cut immediately; a closing list must not
//! retain focus or a selectable option bound to a now-different layer.
use crate::hover_fade::HoverFadeExt;
use crate::style::zpx;
use std::{cell::Cell, rc::Rc};

use gpui::{
    AccessibleAction, Anchor, App, Bounds, Context, ElementId, Entity, FocusHandle, FontWeight,
    Pixels, RenderOnce, Role, Window, div, prelude::*,
};
use gpui_base::{
    Popup, Select,
    actions::{Confirm, SelectDown, SelectUp},
};
use keel_theme::Tokens;

use super::super::{DesignEditor, Id};
use crate::{icons::Icon, keys::Dismiss, style::c};

#[derive(Clone, Copy)]
struct OptionLabel {
    id: &'static str,
    text: &'static str,
    hint: &'static str,
}

type Commit = Rc<dyn Fn(usize, &mut Window, &mut App)>;

#[derive(IntoElement)]
pub(super) struct Dropdown {
    id: &'static str,
    label: &'static str,
    layer: Id,
    selected: usize,
    options: Vec<OptionLabel>,
    commit: Commit,
    tokens: Tokens,
}

impl Dropdown {
    pub(super) fn new<T: Copy + PartialEq + 'static>(
        id: &'static str,
        label: &'static str,
        layer: Id,
        current: T,
        options: &[(&'static str, &'static str, &'static str, T)],
        tokens: Tokens,
        cx: &Context<DesignEditor>,
        apply: impl Fn(&mut DesignEditor, T, &mut Window, &mut Context<DesignEditor>) + 'static,
    ) -> Self {
        let selected = options
            .iter()
            .position(|(_, _, _, value)| *value == current)
            .unwrap_or(0);
        let values: Vec<_> = options.iter().map(|(_, _, _, value)| *value).collect();
        let callback = cx.listener(move |editor, index: &usize, window, cx| {
            if editor.selected != Some(layer)
                || !editor.selected_extra.is_empty()
                || editor.document.layer_locked(layer)
                || editor.document.layer_hidden(layer)
            {
                return;
            }
            if let Some(value) = values.get(*index) {
                apply(editor, *value, window, cx);
            }
        });
        Self {
            id,
            label,
            layer,
            selected,
            options: options
                .iter()
                .map(|&(id, text, hint, _)| OptionLabel { id, text, hint })
                .collect(),
            commit: Rc::new(move |index, window, cx| callback(&index, window, cx)),
            tokens,
        }
    }
}

struct State {
    open: bool,
    active: usize,
    trigger: FocusHandle,
    menu: FocusHandle,
    _blur: gpui::Subscription,
}

impl State {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let trigger = cx.focus_handle();
        let menu = cx.focus_handle();
        let blur = cx.on_blur(&menu, window, |state, _, cx| {
            if std::mem::take(&mut state.open) {
                cx.notify();
            }
        });
        Self {
            open: false,
            active: 0,
            trigger,
            menu,
            _blur: blur,
        }
    }

    fn open(&mut self, open: bool, selected: usize, cx: &mut Context<Self>) {
        if self.open != open {
            self.open = open;
            if open {
                self.active = selected;
            }
            cx.notify();
        }
    }

    fn select_by(&mut self, down: bool, count: usize, cx: &mut Context<Self>) {
        let next = step(self.active, down, count);
        if self.active != next {
            self.active = next;
            cx.notify();
        }
    }
}

fn step(active: usize, down: bool, count: usize) -> usize {
    if count == 0 {
        return 0;
    }
    let active = active.min(count - 1);
    if down {
        (active + 1) % count
    } else {
        (active + count - 1) % count
    }
}

fn close(state: &Entity<State>, selected: usize, restore: bool, window: &mut Window, cx: &mut App) {
    let trigger = state.update(cx, |state, cx| {
        state.open(false, selected, cx);
        state.trigger.clone()
    });
    if restore {
        trigger.focus(window, cx);
    }
}

impl RenderOnce for Dropdown {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let key = ElementId::Name(format!("{}-state-{}", self.id, self.layer).into());
        let state = window.use_keyed_state(key, cx, State::new);
        let (open, active, trigger, menu) = {
            let state = state.read(cx);
            (
                state.open,
                state.active,
                state.trigger.clone(),
                state.menu.clone(),
            )
        };
        let t = self.tokens;
        let selected = self.selected;
        let label = self.options.get(selected).map_or("", |option| option.text);
        let set_open = state.clone();
        let trigger_state = state.clone();
        let mouse_trigger = trigger.clone();
        let mouse_menu = menu.clone();
        let anchor = Rc::new(Cell::new(None::<Bounds<Pixels>>));
        let measure = anchor.clone();

        let trigger_body = div()
            .id((ElementId::from(self.id), "trigger"))
            .w_full()
            .min_w_0()
            .h(zpx(25.))
            .px(crate::style::Space::Md.px())
            .flex()
            .items_center()
            .justify_between()
            .gap(crate::style::Space::Xs.px())
            .border_1()
            .border_color(c(if open || trigger.is_focused(window) {
                t.focus
            } else {
                t.border
            }))
            .rounded(zpx(5.))
            .bg(c(t.input))
            .text_size(zpx(crate::style::CAPTION.size))
            .text_color(c(t.text))
            .cursor_pointer()
            .hover_fade(c(t.hover), None)
            .when(open, |d| {
                // Do not move focus off the open list on mouse-down:
                // the ensuing blur would close it before the toggle click.
                d.capture_any_mouse_down(|event, window, _| {
                    if event.button == gpui::MouseButton::Left {
                        window.prevent_default();
                    }
                })
            })
            .child(div().flex_1().min_w_0().truncate().child(label))
            .child(
                div()
                    .flex_none()
                    .text_color(c(t.text_muted))
                    .child(Icon::ChevronDown.sized(crate::icons::IconSize::Xs)),
            )
            .on_click(move |_, window, cx| {
                let next = !trigger_state.read(cx).open;
                trigger_state.update(cx, |state, cx| state.open(next, selected, cx));
                if next {
                    mouse_menu.focus(window, cx);
                } else {
                    mouse_trigger.focus(window, cx);
                }
            });

        let popup = Popup::new((ElementId::from(self.id), "popup"), trigger_body)
            .w_full()
            .min_w_0()
            .anchor(Anchor::TopRight)
            .offset(zpx(4.))
            .on_position(move |_, trigger| measure.set(Some(trigger)))
            .when(open, |popup| {
                let dismiss = state.clone();
                let click_outside = state.clone();
                let down = state.clone();
                let up = state.clone();
                let confirm = state.clone();
                let commit_enter = self.commit.clone();
                let count = self.options.len();
                popup.content(
                    div()
                        .id((ElementId::from(self.id), "list"))
                        .role(Role::ListBox)
                        .aria_label(self.label)
                        .track_focus(&menu)
                        .w(zpx(144.))
                        .p(crate::style::Space::Xs.px())
                        .flex()
                        .flex_col()
                        .gap(zpx(1.))
                        .rounded(zpx(7.))
                        .border_1()
                        .border_color(c(t.border))
                        .bg(c(t.floating))
                        .shadow(crate::style::elevation_floating(t))
                        .on_action(move |_: &SelectDown, _, cx| {
                            down.update(cx, |state, cx| state.select_by(true, count, cx));
                        })
                        .on_action(move |_: &SelectUp, _, cx| {
                            up.update(cx, |state, cx| state.select_by(false, count, cx));
                        })
                        .on_action(move |_: &Confirm, window, cx| {
                            let index = confirm.read(cx).active;
                            close(&confirm, selected, true, window, cx);
                            commit_enter(index, window, cx);
                        })
                        .on_action(move |_: &Dismiss, window, cx| {
                            close(&dismiss, selected, true, window, cx);
                            window.prevent_default();
                        })
                        .on_mouse_down_out(move |event, window, cx| {
                            if !anchor
                                .get()
                                .is_some_and(|bounds| bounds.contains(&event.position))
                            {
                                close(&click_outside, selected, false, window, cx);
                            }
                        })
                        .children(self.options.iter().enumerate().map(|(index, option)| {
                            let pointer = state.clone();
                            let option_state = state.clone();
                            let commit = self.commit.clone();
                            let apply = Rc::new(move |window: &mut Window, cx: &mut App| {
                                close(&option_state, selected, true, window, cx);
                                commit(index, window, cx);
                            });
                            let a11y_apply = apply.clone();
                            div()
                                .id(option.id)
                                .accessibility_id(option.id)
                                .role(Role::ListBoxOption)
                                .aria_label(option.text)
                                .aria_description(option.hint)
                                .aria_selected(selected == index)
                                .when(active == index, |d| {
                                    d.aria_active_descendant().bg(c(t.selected))
                                })
                                .w_full()
                                .h(zpx(23.))
                                .px(crate::style::Space::Xs.px())
                                .flex()
                                .items_center()
                                .gap(crate::style::Space::Xs.px())
                                .rounded(zpx(4.))
                                .text_size(zpx(crate::style::CAPTION.size))
                                .text_color(c(t.text))
                                .cursor_pointer()
                                .on_hover(move |entered, _, cx| {
                                    if *entered {
                                        pointer.update(cx, |state, cx| {
                                            if state.active != index {
                                                state.active = index;
                                                cx.notify();
                                            }
                                        });
                                    }
                                })
                                .child(div().flex_1().min_w_0().truncate().child(option.text))
                                .when(selected == index, |d| {
                                    d.font_weight(FontWeight::MEDIUM)
                                        .child(Icon::Check.sized(crate::icons::IconSize::Xs).text_color(c(t.accent)))
                                })
                                .on_click(move |_, window, cx| apply(window, cx))
                                .on_a11y_action(AccessibleAction::Click, move |_, window, cx| {
                                    a11y_apply(window, cx);
                                })
                        })),
                )
            });

        div()
            .w_full()
            .min_w_0()
            .flex()
            .items_center()
            .gap(crate::style::Space::Md.px())
            .child(
                div()
                    .w(zpx(63.))
                    .flex_none()
                    .text_size(zpx(crate::style::CAPTION.size))
                    .text_color(c(t.text_muted))
                    .child(self.label),
            )
            .child(
                Select::new(self.id)
                    .open(open)
                    .focus_handle(&trigger)
                    .content_focus_handle(&menu)
                    .accessibility_label(self.label)
                    .accessibility_value(label)
                    .flex_1()
                    .min_w_0()
                    .on_open_change(move |is_open, _, cx| {
                        set_open.update(cx, |state, cx| state.open(is_open, selected, cx));
                    })
                    .child(popup),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::step;

    #[test]
    fn arrows_wrap_without_leaving_the_available_choices() {
        assert_eq!(step(0, false, 3), 2);
        assert_eq!(step(2, true, 3), 0);
        assert_eq!(step(2, true, 5), 3);
        assert_eq!(step(0, true, 0), 0);
    }
}
