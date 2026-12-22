//! Reusable in-app confirmation and notice modal replacing native macOS alert sheets.
use super::controls::settings_focus_outline;
use super::sidebar::{filled_button, text_button};
use super::*;
use crate::icons::{Icon, IconSize};
use crate::style::{r_md, r_sm, r_xl};
use gpui::{ClickEvent, FontWeight, Role, div, relative};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ConfirmTone {
    Info,
    Warning,
    Danger,
}

#[derive(Clone, Debug)]
pub(super) enum ConfirmAction {
    DeleteBotNote { bot_id: String, key: String },
    RevealArchive { path: PathBuf },
    DesignFrameEdit,
    Acknowledge,
}

#[derive(Clone, Debug)]
pub(super) struct ConfirmSnapshot {
    title: String,
    body: String,
    cancel_label: &'static str,
    confirm_label: &'static str,
    tone: ConfirmTone,
    single_button: bool,
}

#[derive(Default)]
pub(super) struct ConfirmState {
    active: Option<(ConfirmSnapshot, ConfirmAction)>,
    reply: Option<oneshot::Sender<bool>>,
    leaving: Option<(u64, ConfirmSnapshot)>,
    serial: u64,
    fx: Option<crate::motion::Presence>,
}

impl ConfirmState {
    pub(super) fn is_open(&self) -> bool {
        self.active.is_some()
    }

    pub(super) fn is_leaving(&self) -> bool {
        self.leaving.is_some()
    }

    fn resolve_reply(&mut self, approved: bool) {
        if let Some(tx) = self.reply.take() {
            let _ = tx.send(approved);
        }
    }
}

impl KeelWindow {
    fn open_confirm_modal(
        &mut self,
        snapshot: ConfirmSnapshot,
        action: ConfirmAction,
        reply: Option<oneshot::Sender<bool>>,
        cx: &mut Context<Self>,
    ) {
        // Never leave a prior async caller hanging if another modal replaces it.
        self.confirm.resolve_reply(false);
        let mut fx = self
            .confirm
            .fx
            .unwrap_or_else(crate::motion::studio_modal_presence);
        fx.set(true, Instant::now(), self.reduced());
        self.confirm.serial = self.confirm.serial.wrapping_add(1);
        self.confirm.leaving = None;
        self.confirm.fx = Some(fx);
        self.confirm.reply = reply;
        self.confirm.active = Some((snapshot, action));
        cx.notify();
    }

    pub(super) fn confirm_delete_bot_note(
        &mut self,
        bot_id: String,
        key: String,
        cx: &mut Context<Self>,
    ) {
        self.open_confirm_modal(
            ConfirmSnapshot {
                title: "Delete this private note?".into(),
                body: "This removes the saved note. Previous conversations are unchanged.".into(),
                cancel_label: "Cancel",
                confirm_label: "Delete",
                tone: ConfirmTone::Danger,
                single_button: false,
            },
            ConfirmAction::DeleteBotNote { bot_id, key },
            None,
            cx,
        );
    }

    pub(super) fn confirm_reveal_shared_board_archive(
        &mut self,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) {
        self.open_confirm_modal(
            ConfirmSnapshot {
                title: "This frame is on the archived shared board".into(),
                body: "Chats now use their own boards. The previous board and its images are still on this computer.".into(),
                cancel_label: "Cancel",
                confirm_label: "Show Archive",
                tone: ConfirmTone::Warning,
                single_button: false,
            },
            ConfirmAction::RevealArchive { path },
            None,
            cx,
        );
    }

    pub(super) fn confirm_design_frame_edit(
        &mut self,
        detail: String,
        cx: &mut Context<Self>,
    ) -> oneshot::Receiver<bool> {
        let (tx, rx) = oneshot::channel();
        self.open_confirm_modal(
            ConfirmSnapshot {
                title: "Allow this Design Frames edit?".into(),
                body: detail,
                cancel_label: "Cancel",
                confirm_label: "Allow once",
                tone: ConfirmTone::Warning,
                single_button: false,
            },
            ConfirmAction::DesignFrameEdit,
            Some(tx),
            cx,
        );
        rx
    }

    pub(super) fn show_missing_video_modal(&mut self, title: String, cx: &mut Context<Self>) {
        self.open_confirm_modal(
            ConfirmSnapshot {
                title,
                body: "The video file is no longer available.".into(),
                cancel_label: "Cancel",
                confirm_label: "Done",
                tone: ConfirmTone::Info,
                single_button: true,
            },
            ConfirmAction::Acknowledge,
            None,
            cx,
        );
    }

    fn finish_confirm_exit(&mut self, snapshot: ConfirmSnapshot, cx: &mut Context<Self>) {
        let reduced = self.reduced();
        if let Some(fx) = self.confirm.fx.as_mut() {
            fx.set(false, Instant::now(), reduced);
        }
        if reduced {
            self.confirm.leaving = None;
            self.confirm.fx = None;
            cx.notify();
            return;
        }
        let modal_gen = self.confirm.serial;
        self.confirm.leaving = Some((modal_gen, snapshot));
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(crate::motion::STUDIO_MODAL_OUT + Duration::from_millis(30))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this
                    .confirm
                    .leaving
                    .as_ref()
                    .is_some_and(|(g, _)| *g == modal_gen)
                {
                    this.confirm.leaving = None;
                    this.confirm.fx = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn dismiss_confirm_modal(&mut self, cx: &mut Context<Self>) {
        self.confirm.resolve_reply(false);
        let Some((snapshot, _)) = self.confirm.active.take() else {
            return;
        };
        self.finish_confirm_exit(snapshot, cx);
    }

    fn accept_confirm_modal(&mut self, cx: &mut Context<Self>) {
        let Some((snapshot, action)) = self.confirm.active.take() else {
            return;
        };
        match action {
            ConfirmAction::DeleteBotNote { bot_id, key } => {
                if self.bots.info_notes_bot.as_ref() == Some(&bot_id)
                    || self.bots.info_bot.as_ref() == Some(&bot_id)
                {
                    self.load_teammate_notes(bot_id, Some((key, None)), cx);
                }
            }
            ConfirmAction::RevealArchive { path } => {
                super::settings::reveal_in_finder(&path.to_string_lossy());
            }
            ConfirmAction::DesignFrameEdit => {
                self.confirm.resolve_reply(true);
            }
            ConfirmAction::Acknowledge => {}
        }
        self.finish_confirm_exit(snapshot, cx);
    }

    pub(super) fn cut_confirm_modal(&mut self) {
        self.confirm.resolve_reply(false);
        self.confirm.active = None;
        self.confirm.leaving = None;
        if let Some(fx) = self.confirm.fx.as_mut() {
            fx.cut();
        }
        self.confirm.fx = None;
    }

    pub(super) fn cut_reduced_motion_confirm_tail(&mut self) {
        if super::overlay_routing::cut_dismissed_tail_pub(
            self.confirm.active.is_some(),
            &mut self.confirm.leaving,
        ) {
            if let Some(fx) = self.confirm.fx.as_mut() {
                fx.cut();
            }
            self.confirm.fx = None;
        }
    }

    pub(super) fn render_confirm_modal(
        &mut self,
        t: Tokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (leaving, modal_gen, snap) = match (
            self.confirm.active.as_ref(),
            self.confirm.leaving.as_ref(),
        ) {
            (Some((s, _)), _) => (false, self.confirm.serial, s.clone()),
            (None, Some((g, s))) => (true, *g, s.clone()),
            _ => return None,
        };
        let reduced = self.reduced();
        let now = Instant::now();
        let look = if reduced {
            if leaving {
                return None;
            }
            crate::motion::Look::REST
        } else if let Some(fx) = self.confirm.fx.as_ref() {
            if fx.animating(now) {
                window.request_animation_frame();
            }
            fx.look_at(now)
        } else {
            crate::motion::Look::REST
        };

        let (icon, tint, fill) = match snap.tone {
            ConfirmTone::Info => (Icon::Info, c(t.text_muted), t.accent),
            ConfirmTone::Warning => (Icon::Alert, c(t.warning), t.accent),
            ConfirmTone::Danger => (Icon::Trash, c(t.danger), t.danger),
        };

        let mut footer = div()
            .pt_1()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .justify_end()
            .gap_2();
        if !snap.single_button {
            footer = footer.child(
                text_button("confirm-modal-cancel", snap.cancel_label, t)
                    .h(zpx(30.))
                    .px_3()
                    .py_0()
                    .flex_none()
                    .whitespace_nowrap()
                    .flex()
                    .items_center()
                    .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.dismiss_confirm_modal(cx);
                    })),
            );
        }
        footer = footer.child(
            filled_button("confirm-modal-primary", snap.confirm_label, fill, t)
                .h(zpx(30.))
                .px_3()
                .py_0()
                .flex_none()
                .whitespace_nowrap()
                .flex()
                .items_center()
                .focus_visible(|s| s.shadow(settings_focus_outline(t)))
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.accept_confirm_modal(cx);
                })),
        );

        let card = div()
            .id(("confirm-modal-card", modal_gen as usize))
            .w(zpx(412.))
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
                    .gap(zpx(10.))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(zpx(10.))
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .size(zpx(24.))
                                    .flex_none()
                                    .rounded(r_md())
                                    .bg(tint.opacity(0.12))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_color(tint)
                                    .child(icon.el(zpx(13.))),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(zpx(15.))
                                    .line_height(zpx(20.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c(t.text))
                                    .child(snap.title.clone()),
                            ),
                    )
                    .child(
                        div()
                            .id("confirm-modal-close-x")
                            .role(Role::Button)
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
                            .focus_visible(|s| s.shadow(settings_focus_outline(t)))
                            .child(Icon::Close.sized(IconSize::Xs))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.dismiss_confirm_modal(cx);
                            })),
                    ),
            )
            .child(
                div()
                    .text_size(zpx(12.5))
                    .line_height(zpx(18.))
                    .text_color(c(t.text_muted))
                    .child(snap.body.clone()),
            )
            .child(footer);

        let scrim_wash = gpui::Hsla {
            h: 0.,
            s: 0.,
            l: 0.,
            a: crate::motion::MODAL_SCRIM_ALPHA * look.opacity,
        };
        let mut root = div()
            .id(("confirm-modal-scrim", modal_gen as usize))
            .absolute()
            .inset_0()
            .occlude()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .id(("confirm-modal-scrim-wash", modal_gen as usize))
                    .absolute()
                    .inset_0()
                    .bg(scrim_wash)
                    .when(!leaving, |d| {
                        d.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.dismiss_confirm_modal(cx);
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_reply_resolves_once() {
        let (tx, mut rx) = oneshot::channel();
        let mut state = ConfirmState {
            reply: Some(tx),
            ..Default::default()
        };
        state.resolve_reply(true);
        assert_eq!(rx.try_recv(), Ok(true));
        state.resolve_reply(false);
        assert!(state.reply.is_none());
    }
}
