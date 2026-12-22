//! The ordinary chat dock, placed over its owning Design Frames or 3D canvas.
mod active_tools;

use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{
    AnyElement, AvailableSpace, Bounds, ClickEvent, ContentMask, Context, Focusable, IntoElement,
    Pixels, Point, Size, Window, div, point, prelude::*, size,
};
use keel_theme::Tokens;

use super::{KeelWindow, right_panel::RightTabKind};
use crate::{
    icons::Icon,
    style::{KeelStyled, c, zpx},
};

#[derive(Default)]
pub(super) struct DesignChat {
    pointer_enter: Option<(u64, Instant)>,
}

impl DesignChat {
    pub(super) fn mark_pointer_enter(&mut self, opening: bool, generation: u64) {
        self.pointer_enter = opening.then(|| (generation, Instant::now()));
    }
}

fn is_chat_canvas(kind: &RightTabKind, chat: &str, modeling_chat: Option<&str>) -> bool {
    match kind {
        RightTabKind::DesignFrames => true,
        RightTabKind::Browser(_) => modeling_chat == Some(chat),
        _ => false,
    }
}

impl KeelWindow {
    /// Decide against the backing tab ID, not the browser's last viewport index.
    pub(super) fn right_tab_hosts_chat(&self, kind: &RightTabKind) -> bool {
        let Some(owner) = self.current_chat.as_deref().filter(|owner| {
            self.state.active_tab.as_deref() == Some(*owner)
                && self.state.chats.get(*owner).is_some_and(|chat| !chat.tombstoned)
        }) else {
            return false;
        };
        let modeling_chat = match kind {
            RightTabKind::Browser(id) => self.browser.tab_ix(*id)
                .and_then(|ix| self.browser.tabs.get(ix))
                .and_then(|tab| tab.modeling_chat.as_deref()),
            _ => None,
        };
        is_chat_canvas(kind, owner, modeling_chat)
    }

    /// Select exactly one mount site for the ordinary composer and its dock.
    pub(super) fn floating_chat_full_view(&self) -> bool {
        self.right_panel_open()
            && self.right_panel.expanded
            && !self.right_panel_toggling()
            && self.right_panel_active_kind().is_some_and(|kind| self.right_tab_hosts_chat(kind))
    }

    /// The design editor alone supplies frame mentions and board focus.
    pub(super) fn design_chat_full_view(&self) -> bool {
        self.right_panel_active_kind() == Some(&RightTabKind::DesignFrames)
            && self.floating_chat_full_view()
    }

    pub(super) fn floating_chat_focused(&self, window: &Window, cx: &gpui::App) -> bool {
        self.floating_chat_full_view() && self.composer.read(cx).focus_handle(cx).is_focused(window)
    }

    pub(super) fn render_design_chat(
        &mut self,
        show_question: bool,
        t: Tokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DesignChatLayers {
        let entrance = self
            .right_panel
            .design_chat
            .pointer_enter
            .filter(|(generation, _)| *generation == self.chat_gen)
            .and_then(|(_, at)| compact_entrance(at.elapsed(), self.reduced()));
        if entrance.is_some() {
            window.request_animation_frame();
        }

        let controls = if show_question {
            let question = self.render_floating_question_card(t, cx);
            div()
                .id("design-chat-question-scroll")
                .w_full()
                .min_h_0()
                .flex_shrink(1.)
                .overflow_y_scroll()
                .child(question)
                .into_any_element()
        } else {
            let composer = if let Some(bot) = self.active_bot().cloned() {
                self.render_bot_composer(&bot, t, window, cx).into_any_element()
            } else {
                self.render_composer(t, window, false, cx).into_any_element()
            };
            let queued = self.render_queued_sends(t, true, None);
            div()
                .w_full()
                .flex_none()
                .flex()
                .flex_col()
                .children(queued)
                .child(composer)
                .into_any_element()
        };

        let review_plan = (!show_question && self.pending_plan_row_id().is_some()).then(|| {
            div()
                .id("design-chat-review-plan")
                .self_end()
                .flex_none()
                .flex()
                .items_center()
                .gap(zpx(5.))
                .px(zpx(8.))
                .py(zpx(4.))
                .mt(zpx(5.))
                .mr(zpx(8.))
                .rounded(zpx(6.))
                .border_1()
                .border_color(gpui::transparent_black())
                .t_small()
                .text_color(c(t.text))
                .role(gpui::Role::Button)
                .aria_label("Review plan in full chat")
                .cursor_pointer()
                .focusable()
                .tab_stop(true)
                .focus_visible(|d| d.border_color(c(t.focus)))
                .hover(|d| d.bg(c(t.selected)))
                .child("Review plan in chat")
                .child(Icon::ArrowUpRight.el(zpx(12.)))
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.toggle_right_panel_expand(cx);
                }))
        });

        // The standard composer below already mounts the shared active todo tray.
        let active_tools = self.render_design_chat_active_tools(t);
        let divider = active_tools.is_some().then(|| {
            div()
                .id("design-chat-active-tools-divider")
                .w_full()
                .h(gpui::px(1.))
                .flex_none()
                .bg(c(t.border))
        });

        DesignChatLayers {
            card: div()
                .id("floating-standard-composer")
                .w_full()
                .max_h_full()
                .min_h_0()
                .min_w_0()
                .flex()
                .flex_col()
                .floating_surface(t)
                .rounded(zpx(18.))
                .occlude()
                .opacity(entrance.map_or(1., |(opacity, _)| opacity))
                .children(active_tools)
                .children(divider)
                .children(review_plan)
                .child(controls)
                .into_any_element(),
            enter_offset: zpx(entrance.map_or(0., |(_, offset)| offset)),
        }
    }
}

pub(super) struct DesignChatLayers {
    card: AnyElement,
    enter_offset: Pixels,
}

/// A noninteractive wrapper plugs the normal dock into the actual drawing
/// bounds, not a sidebar-width approximation. Only the shared card occludes;
/// the menus use native deferred drawing and can open above it at their
/// ordinary window bounds.
pub(super) fn float_over_canvas(
    layers: DesignChatLayers,
    anchor: Option<Rc<Cell<Option<Bounds<Pixels>>>>>,
) -> AnyElement {
    let DesignChatLayers {
        mut card,
        enter_offset,
    } = layers;
    gpui::canvas(
        move |bounds, window, cx| {
            // The modeling viewport already fills its body. Design Frames
            // supplies an explicit drawing area excluding its properties UI.
            let canvas = match &anchor {
                Some(anchor) => anchor.get()?.intersect(&bounds),
                None => bounds,
            };
            let inset = zpx(14.);
            let available = available_card_size(canvas.size, inset, zpx(560.))?;
            let measured = card.layout_as_root(
                size(
                    AvailableSpace::Definite(available.width),
                    AvailableSpace::Definite(available.height),
                ),
                window,
                cx,
            );
            let origin = card_origin(canvas, measured, inset);
            let mask = ContentMask { bounds: canvas };
            window.with_content_mask(Some(mask.clone()), |window| {
                card.prepaint_at(point(origin.x, origin.y + enter_offset), window, cx);
            });
            Some((card, mask))
        },
        |_, prepared, window, cx| {
            if let Some((mut card, mask)) = prepared {
                window.with_content_mask(Some(mask), |window| card.paint(window, cx));
            }
        },
    )
    .absolute()
    .inset_0()
    .into_any_element()
}

fn available_card_size(
    canvas: Size<Pixels>,
    inset: Pixels,
    max_width: Pixels,
) -> Option<Size<Pixels>> {
    let width = (canvas.width - 2. * inset).min(max_width);
    let height = canvas.height - 2. * inset;
    (width >= zpx(156.) && height >= zpx(94.)).then(|| size(width, height))
}

fn card_origin(canvas: Bounds<Pixels>, card: Size<Pixels>, inset: Pixels) -> Point<Pixels> {
    point(
        canvas.left() + (canvas.size.width - card.width) / 2.,
        canvas.bottom() - inset - card.height,
    )
}

fn compact_entrance(elapsed: Duration, reduced: bool) -> Option<(f32, f32)> {
    if reduced || elapsed >= crate::motion::FAST {
        return None;
    }
    let progress =
        crate::motion::ease_out_strong(elapsed.as_secs_f32() / crate::motion::FAST.as_secs_f32());
    Some((0.88 + 0.12 * progress, 2. * (1. - progress)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floating_composer_only_belongs_to_a_chat_canvas() {
        assert!(is_chat_canvas(&RightTabKind::DesignFrames, "a", None));
        assert!(is_chat_canvas(&RightTabKind::Browser(7), "a", Some("a")));
        assert!(!is_chat_canvas(&RightTabKind::Browser(7), "a", Some("b")));
        assert!(!is_chat_canvas(&RightTabKind::Browser(7), "a", None));
        assert!(!is_chat_canvas(&RightTabKind::Launcher, "a", Some("a")));
    }

    #[test]
    fn ordinary_composer_is_centered_in_the_canvas_and_activity_grows_up() {
        let canvas = Bounds::new(point(zpx(204.), zpx(75.)), size(zpx(590.), zpx(650.)));
        let inset = zpx(14.);
        let plain = size(zpx(560.), zpx(92.));
        let with_activity = size(plain.width, zpx(179.));
        let a = card_origin(canvas, plain, inset);
        let b = card_origin(canvas, with_activity, inset);
        assert_eq!(a.x, canvas.left() + zpx(15.));
        assert_eq!(a.x, b.x);
        assert_eq!(a.y + plain.height, canvas.bottom() - inset);
        assert_eq!(a.y + plain.height, b.y + with_activity.height);
    }

    #[test]
    fn stacked_dock_is_width_limited_and_does_not_mount_in_unusable_space() {
        let inset = zpx(14.);
        let max = zpx(560.);
        assert_eq!(
            available_card_size(size(zpx(220.), zpx(300.)), inset, max),
            Some(size(zpx(192.), zpx(272.))),
        );
        assert_eq!(
            available_card_size(size(zpx(900.), zpx(300.)), inset, max),
            Some(size(zpx(560.), zpx(272.))),
        );
        assert!(available_card_size(size(zpx(140.), zpx(300.)), inset, max).is_none());
        assert!(available_card_size(size(zpx(500.), zpx(100.)), inset, max).is_none());
    }

    #[test]
    fn pointer_entrance_is_short_and_cuts_for_reduced_motion() {
        let (start_opacity, start_offset) = compact_entrance(Duration::ZERO, false).unwrap();
        let (half_opacity, half_offset) = compact_entrance(crate::motion::FAST / 2, false).unwrap();
        assert_eq!((start_opacity, start_offset), (0.88, 2.));
        assert!(half_opacity > start_opacity && half_opacity <= 1.);
        assert!(half_offset >= 0. && half_offset < start_offset);
        assert!(compact_entrance(crate::motion::FAST, false).is_none());
        assert!(compact_entrance(Duration::ZERO, true).is_none());
    }
}
