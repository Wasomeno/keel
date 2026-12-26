//! The approval card and composer share an anchored dock. The transcript
//! keeps the answer receipt while the dock hands control back to the composer.

use crate::hover_fade::HoverFadeExt;
use std::{cell::Cell, rc::Rc, time::Instant};

use gpui::{
    AnyElement, BoxShadow, ClickEvent, Context, ElementId, FontWeight, Hsla, IntoElement, Window,
    canvas, div, point, prelude::*, px,
};
use keel_proto::{QuestionKind, UserInputQuestion};
use keel_theme::Tokens;

use super::KeelWindow;
use crate::approval::{self, ButtonStyle, CardButton, Glyph, Mark, ReceiptLine};
use crate::composer::QuestionPanelState;
use crate::icons::Icon;
use crate::style::{HEADER_HEIGHT, KeelStyled, MONO, c, column_gutter, zpx};

/// A resolved card stays visible long enough to show the selected answer.
pub(super) struct QuestionExit {
    pub chat: String,
    panel: QuestionPanelState,
    chosen: Option<usize>,
}

#[derive(Default)]
pub(super) struct QuestionDock {
    chat: Option<String>,
    motion: approval::DockMotion,
    composer_height: Rc<Cell<f32>>,
    card_height: Rc<Cell<f32>>,
}

#[derive(Clone, Copy)]
pub(super) struct DockFrame {
    pub show_card: bool,
    pub moving: bool,
    card: f32,
    reduced: bool,
}

impl DockFrame {
    fn composer_interactive(self) -> bool {
        !self.show_card && self.card <= 0.5
    }

    fn offset(self, opacity: f32) -> gpui::Pixels {
        zpx(if self.reduced {
            0.
        } else {
            4. * (1. - opacity)
        })
    }
}

fn measure_height(height: Rc<Cell<f32>>) -> impl IntoElement {
    canvas(
        move |bounds, window, _| {
            let measured = f32::from(bounds.size.height);
            if (height.get() - measured).abs() > 0.5 {
                height.set(measured);
                window.refresh();
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
}

use crate::style::ink;

fn glyph_icon(g: Glyph) -> Icon {
    match g {
        Glyph::Browser | Glyph::Web => Icon::Globe,
        Glyph::Command | Glyph::Tool => Icon::Tool,
        Glyph::File => Icon::FileText,
        Glyph::Image => Icon::Image,
    }
}

fn key_chip(label: impl IntoElement, bg: Hsla, fg: Hsla) -> gpui::Div {
    div()
        .flex_none()
        .min_w(zpx(18.))
        .h(zpx(18.))
        .px(zpx(4.))
        .ml(zpx(7.))
        .rounded(zpx(4.))
        .flex()
        .items_center()
        .justify_center()
        .bg(bg)
        .text_size(zpx(10.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .child(label)
}

/// Focus ring: 1.5 px accent plus a soft 3 px halo, drawn as shadows so it
/// never shifts layout.
fn focus_ring(t: Tokens) -> Vec<BoxShadow> {
    vec![
        BoxShadow {
            color: c(t.accent).opacity(0.8),
            offset: point(px(0.), px(0.)),
            blur_radius: px(0.),
            spread_radius: zpx(1.5),
            inset: false,
        },
        BoxShadow {
            color: c(t.accent).opacity(0.22),
            offset: point(px(0.), px(0.)),
            blur_radius: px(0.),
            spread_radius: zpx(4.5),
            inset: false,
        },
    ]
}

/// One receipt line, styled like a tool row.
pub(crate) fn receipt_content(line: &ReceiptLine, t: Tokens, alpha: f32) -> gpui::Div {
    let (mark, color) = match line.mark {
        Mark::Check => (Some(Icon::Check), c(t.success).opacity(0.8)),
        Mark::Cross => (Some(Icon::Close), c(t.danger).opacity(0.7)),
        Mark::Stop => (Some(Icon::Stop), ink(t, 0.45)),
        Mark::None => (None, ink(t, 0.45)),
    };
    let quiet = matches!(line.mark, Mark::Stop | Mark::None);
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(zpx(6.))
        .min_w_0()
        .text_size(zpx(12.5))
        .line_height(zpx(18.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(ink(t, if quiet { 0.45 } else { 0.55 } * alpha))
        .children(mark.map(|m| m.sized(crate::icons::IconSize::Xs).text_color(color)))
        .child(div().flex_none().child(line.verb.clone()))
        .children(
            line.title
                .clone()
                .map(|title| div().flex_none().child(format!("· {title}"))),
        )
        .children(line.arg.clone().map(|arg| {
            div()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .font_family(MONO)
                .font_weight(FontWeight::NORMAL)
                .text_color(ink(t, 0.4 * alpha))
                .child(format!("· {arg}"))
        }))
}

/// Read-only arguments: keys mono 11.5 at 40%, values mono 12.5 at 92%,
/// commands led by a faint `$`.
pub(crate) fn args_block(args: &[(String, String)], t: Tokens, clamp: Option<usize>) -> gpui::Div {
    args_block_with(args, t, clamp, false)
}

fn args_block_with(
    args: &[(String, String)],
    t: Tokens,
    clamp: Option<usize>,
    omit_sole_key: bool,
) -> gpui::Div {
    let ordered = approval::ordered_args(args);
    let hide_keys = omit_sole_key && ordered.len() == 1;
    div()
        .w_full()
        .rounded(zpx(10.))
        .px(zpx(12.))
        .py(zpx(10.))
        .bg(c(t.code).opacity(0.75))
        .flex()
        .flex_col()
        .gap(zpx(3.))
        .when_some(clamp, |d, lines| {
            d.max_h(zpx(20. * lines as f32 + 18.)).overflow_hidden()
        })
        .children(ordered.into_iter().map(|(key, value)| {
            let command = approval::is_command_key(&key);
            div()
                .flex()
                .flex_row()
                .items_start()
                .gap(zpx(12.))
                .font_family(MONO)
                .when(!hide_keys, |d| {
                    d.child(
                        div()
                            .flex_none()
                            .min_w(zpx(56.))
                            .text_size(zpx(11.5))
                            .line_height(zpx(20.))
                            .text_color(ink(t, 0.42))
                            .child(key),
                    )
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(zpx(12.5))
                        .line_height(zpx(20.))
                        .text_color(ink(t, 0.92))
                        .whitespace_normal()
                        .when_some(clamp, |d, lines| d.line_clamp(lines))
                        .child(if command {
                            gpui::StyledText::new(format!("$ {value}"))
                                .with_highlights([(
                                    0..1,
                                    gpui::HighlightStyle {
                                        color: Some(ink(t, 0.42)),
                                        ..Default::default()
                                    },
                                )])
                                .into_any_element()
                        } else {
                            value.into_any_element()
                        }),
                )
        }))
}

impl KeelWindow {
    pub(super) fn begin_question_exit(
        &mut self,
        chat: String,
        panel: QuestionPanelState,
        chosen: Option<usize>,
    ) {
        // The engine can still report AwaitingInput after a local answer.
        self.question_resolved.insert(chat.clone());
        self.question_exit = Some(QuestionExit {
            chat,
            panel,
            chosen,
        });
    }

    pub(super) fn question_exit_showing(&self) -> bool {
        let dock = &self.question_dock;
        dock.chat == self.current_chat
            && !dock.motion.show_card
            && dock.motion.sample(Instant::now()).0 > 0.5
    }

    pub(super) fn prepare_question_dock(
        &mut self,
        show_card: bool,
        hero_drop: bool,
        window: &Window,
    ) -> DockFrame {
        let now = self.frame_now.get().unwrap_or_else(Instant::now);
        let reduced = self.reduced();
        let dock = &mut self.question_dock;
        if dock.chat != self.current_chat {
            dock.chat.clone_from(&self.current_chat);
            dock.motion.settle(show_card);
        } else {
            dock.motion.retarget(show_card, now, reduced);
        }

        let (card, moving) = dock.motion.sample(now);
        if moving {
            window.request_animation_frame();
        } else if !show_card {
            self.question_exit = None;
        }

        if !hero_drop || show_card || moving {
            // Keep the transcript viewport fixed. Its tail reserves the same
            // blend of the two measured dock heights throughout the handoff.
            let composer = dock.composer_height.get();
            let question = dock.card_height.get();
            let composer = if composer > 0. { composer } else { question };
            let question = if question > 0. { question } else { composer };
            let space = if reduced {
                if show_card { question } else { composer }
            } else {
                composer + (question - composer) * card
            };
            self.dock_h.set(space);
        }

        DockFrame {
            show_card,
            moving,
            card,
            reduced,
        }
    }

    pub(super) fn render_chat_dock(
        &mut self,
        frame: DockFrame,
        composer: Option<AnyElement>,
        hero_drop: bool,
        t: Tokens,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let dm_rail = self.teammate_message_rail(window, false);
        let composer_layer = composer.map(|composer| {
            let opacity = 1. - frame.card;
            dock_layer()
                .children(super::dev::GeoTrace::probe(&self.geo_trace, |g| &g.dock))
                .when(!hero_drop, |d| {
                    d.child(dock_backdrop(t, opacity))
                        .child(measure_height(self.question_dock.composer_height.clone()))
                })
                .child(
                    div()
                        .relative()
                        .top(frame.offset(opacity))
                        .opacity(opacity)
                        .when(dm_rail.is_some(), |d| d.pt(zpx(16.)))
                        .child(composer),
                )
                .when(!frame.composer_interactive(), |d| {
                    d.child(div().absolute().inset_0().block_mouse_except_scroll())
                })
        });
        let card_layer = (frame.show_card || frame.moving).then(|| {
            let panel = self.current_panel().cloned();
            let exit = self
                .question_exit
                .as_ref()
                .filter(|e| Some(&e.chat) == self.current_chat.as_ref());
            let live = frame.show_card;
            let card = match (live, panel, exit) {
                (true, Some(panel), _) => self.render_card(&panel, true, None, t, cx),
                (false, _, Some(exit)) => {
                    let panel = exit.panel.clone();
                    let chosen = exit.chosen;
                    self.render_card(&panel, false, chosen, t, cx)
                }
                _ => self.render_orphan_card(live, t, cx),
            };
            let panel = div()
                .id("question-dock-panel")
                .relative()
                .top(frame.offset(frame.card))
                .opacity(frame.card)
                .max_h((window.viewport_size().height - HEADER_HEIGHT * 2.).max(zpx(80.)))
                .overflow_y_scroll()
                .when(dm_rail.is_none(), |d| d.px_4().pt_1())
                .when_some(dm_rail, |d, rail| d.px(rail.gutter))
                .pb(zpx(16.))
                .flex()
                .justify_center()
                .child(card);
            // Reserve the clear strip outside the scrollable approval. It
            // contributes to the same measured dock blend, without making
            // a long question lose 16pt of usable scroll area.
            let panel = if dm_rail.is_some() {
                div().pt(zpx(16.)).child(panel).into_any_element()
            } else {
                panel.into_any_element()
            };
            dock_layer()
                .child(dock_backdrop(t, frame.card))
                .child(measure_height(self.question_dock.card_height.clone()))
                .child(panel)
        });
        div()
            .absolute()
            .inset_0()
            .children(composer_layer)
            .children(card_layer)
            .child(self.timeline_view.clone())
    }

    pub(super) fn render_floating_question_card(
        &mut self,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let Some(panel) = self.current_panel().cloned() {
            self.render_card(&panel, true, None, t, cx)
        } else {
            self.render_orphan_card(true, t, cx)
        }
    }

    fn card_shell(&self, t: Tokens, id: impl Into<ElementId>) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .relative()
            .flex_none()
            .w_full()
            .max_w(self.column_max() - column_gutter())
            .when(!self.design_chat_full_view(), |d| {
                d.rounded(zpx(18.))
                    .bg(c(t.floating))
                    .border_1()
                    .border_color(c(t.border))
            })
    }

    fn card_padding(el: gpui::Div) -> gpui::Div {
        el.pt(zpx(14.))
            .px(zpx(16.))
            .pb(zpx(14.))
            .flex()
            .flex_col()
            .gap(zpx(12.))
    }

    /// Waiting with no question this window saw (it was asked earlier).
    fn render_orphan_card(&mut self, live: bool, t: Tokens, cx: &mut Context<Self>) -> AnyElement {
        self.card_shell(t, "question-orphan")
            .when(live, |d| d.block_mouse_except_scroll())
            .child(
                Self::card_padding(div())
                    .child(self.card_header(
                        t,
                        None,
                        "Waiting for input".to_string(),
                        1,
                        false,
                        None,
                    ))
                    .child(
                        div()
                            .text_size(zpx(crate::style::BODY.size))
                            .line_height(zpx(18.))
                            .text_color(ink(t, 0.65))
                            .child("This chat is waiting for input, but the question was asked before this window saw it. Stop the run to continue."),
                    )
                    .child(div().flex().flex_row().child(div().flex_1()).child(self.stop_button(t, 0, live, cx))),
            )
            .into_any_element()
    }

    fn card_header(
        &self,
        t: Tokens,
        icon: Option<Icon>,
        title: String,
        max_lines: usize,
        question: bool,
        tag: Option<String>,
    ) -> gpui::Div {
        let color = if question { t.accent } else { t.warning };
        let tile = div()
            .flex_none()
            .size(zpx(26.))
            .rounded(zpx(7.))
            .bg(ink(t, 0.06))
            .flex()
            .items_center()
            .justify_center()
            .text_color(ink(t, 0.86))
            .child(match icon {
                Some(icon) => icon.el(zpx(14.)).into_any_element(),
                None => div()
                    .text_size(zpx(crate::style::BODY.size))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(if question { "?" } else { "!" })
                    .into_any_element(),
            });
        let status = div()
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(zpx(6.))
            .child(div().flex_none().size(zpx(5.)).rounded_full().bg(c(color)))
            .child(
                div()
                    .text_size(zpx(crate::style::SMALL.size))
                    .line_height(zpx(16.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(ink(t, 0.58))
                    .child(if question {
                        "Question"
                    } else {
                        "Needs approval"
                    }),
            );
        div()
            .flex()
            .flex_row()
            .items_start()
            .gap(zpx(10.))
            .child(tile)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .pt(zpx(3.))
                    .text_size(zpx(14.5))
                    .line_height(zpx(20.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(ink(t, 0.94))
                    .line_clamp(max_lines)
                    .child(title),
            )
            .child(
                div()
                    .flex_none()
                    .pt(zpx(5.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(8.))
                    .children(tag.map(|tag| {
                        div()
                            .flex_none()
                            .text_size(zpx(crate::style::CAPTION.size))
                            .text_color(ink(t, 0.45))
                            .child(tag)
                    }))
                    .child(status),
            )
    }

    fn stop_button(
        &self,
        t: Tokens,
        epoch: u64,
        live: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        div()
            .id(ElementId::Name(format!("approval-stop-{epoch}").into()))
            .flex_none()
            .h(zpx(32.))
            .px(zpx(10.))
            .rounded(zpx(9.))
            .flex()
            .flex_row()
            .items_center()
            .gap(zpx(6.))
            .text_size(zpx(crate::style::SMALL.size))
            .font_weight(FontWeight::MEDIUM)
            .text_color(ink(t, 0.52))
            .child(div().size(zpx(8.)).rounded(zpx(2.)).bg(ink(t, 0.48)))
            .child("Stop run")
            .when_some(
                crate::keys::display_for_id(
                    &self.state.ui_settings.shortcuts,
                    "stop_run",
                    crate::keys::current_os(),
                ),
                |d, key| {
                    d.child(
                        div()
                            .text_size(zpx(crate::style::CAPTION.size))
                            .text_color(ink(t, 0.34))
                            .child(key),
                    )
                },
            )
            .when(live, |d| {
                d.cursor_pointer()
                    .hover(|s| s.text_color(c(t.danger)))
                    .hover_fade(c(t.danger).opacity(0.09), Some(c(t.danger).opacity(0.16)))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.handle_interrupt(cx)))
            })
    }

    fn render_card(
        &self,
        panel: &QuestionPanelState,
        live: bool,
        chosen: Option<usize>,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let rows = match panel.current_question() {
            Some(q) if q.is_permission() => self.permission_rows(panel, q, live, chosen, t, cx),
            Some(q) => self.question_rows(panel, q, live, chosen, t, cx),
            None => Vec::new(),
        };
        self.card_shell(
            t,
            ElementId::Name(format!("approval-card-{}", panel.epoch).into()),
        )
        .when(live, |d| d.block_mouse_except_scroll())
        .child(Self::card_padding(div()).children(rows))
        .into_any_element()
    }

    fn permission_rows(
        &self,
        panel: &QuestionPanelState,
        q: &UserInputQuestion,
        live: bool,
        chosen: Option<usize>,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let epoch = panel.epoch;
        let tool = approval::tool_of(q);
        let title = approval::humanize_title(&tool.name);
        let mut rows = vec![
            self.card_header(
                t,
                Some(glyph_icon(approval::glyph(&tool))),
                title.clone(),
                2,
                false,
                tool.source.clone(),
            )
            .into_any_element(),
        ];
        if let Some(description) = tool.description.clone().filter(|d| !d.trim().is_empty()) {
            rows.push(
                div()
                    .text_size(zpx(crate::style::BODY.size))
                    .line_height(zpx(18.))
                    .text_color(ink(t, 0.65))
                    .line_clamp(3)
                    .child(description)
                    .into_any_element(),
            );
        }
        if !tool.args.is_empty() {
            let long = approval::arg_lines(&tool.args, 72) > approval::ARG_LINES;
            let clamp = (long && !panel.show_all).then_some(approval::ARG_LINES);
            let omit_sole_key =
                tool.args.len() == 1 && approval::omit_sole_arg_key(&title, &tool.args[0].0);
            let block = div()
                .flex()
                .flex_col()
                .gap(zpx(5.))
                .child(args_block_with(&tool.args, t, clamp, omit_sole_key))
                .when(long, |d| {
                    d.child(
                        div()
                            .id(ElementId::Name(format!("approval-showall-{epoch}").into()))
                            .text_size(zpx(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(ink(t, 0.55))
                            .child(if panel.show_all {
                                "Show less"
                            } else {
                                "Show all"
                            })
                            .when(live, |d| {
                                d.cursor_pointer()
                                    .hover(|s| s.text_color(ink(t, 0.85)))
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                        this.with_panel(|p| p.show_all = !p.show_all);
                                        cx.notify();
                                    }))
                            }),
                    )
                });
            rows.push(block.into_any_element());
        }
        let mut buttons = approval::permission_buttons(q);
        if Self::external_permission(&q.id) {
            for button in &mut buttons {
                if button.role == keel_proto::OptionRole::AllowOnce {
                    button.label = "Allow once".into();
                }
                if !panel.keyboard {
                    button.key = None;
                }
            }
        }
        let mut actions = div().flex().flex_row().items_center().gap(zpx(8.));
        for (ix, button) in buttons.iter().enumerate() {
            let picked = chosen == Some(ix);
            let focused = live && panel.keyboard && panel.focus == ix;
            actions =
                actions.child(self.action_button(button, ix, epoch, t, live, picked, focused, cx));
        }
        actions = actions
            .child(div().flex_1())
            .child(self.stop_button(t, epoch, live, cx));
        rows.push(div().pt(zpx(2.)).child(actions).into_any_element());
        rows
    }

    #[allow(clippy::too_many_arguments)]
    fn action_button(
        &self,
        button: &CardButton,
        ix: usize,
        epoch: u64,
        t: Tokens,
        live: bool,
        chosen: bool,
        focused: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let (bg, fg, chip_bg, chip_fg) = match button.style {
            ButtonStyle::Primary => (
                ink(t, 0.94),
                c(t.window).opacity(0.95),
                c(t.window).opacity(0.10),
                c(t.window).opacity(0.65),
            ),
            ButtonStyle::Secondary => (ink(t, 0.07), ink(t, 0.88), ink(t, 0.06), ink(t, 0.54)),
            ButtonStyle::Ghost => (ink(t, 0.04), ink(t, 0.74), ink(t, 0.05), ink(t, 0.50)),
        };
        let danger = c(t.danger);
        let style = button.style;
        let chip: AnyElement = if chosen {
            key_chip(Icon::Check.el(zpx(12.)), chip_bg, chip_fg).into_any_element()
        } else if let Some(key) = button.key {
            key_chip(key.to_string(), chip_bg, chip_fg).into_any_element()
        } else {
            div().into_any_element()
        };
        let (hover_tint, press_tint) = match style {
            ButtonStyle::Primary => (ink(t, 0.06), c(t.window).opacity(0.14)),
            ButtonStyle::Secondary => (ink(t, 0.05), ink(t, 0.11)),
            ButtonStyle::Ghost => (danger.opacity(0.12), danger.opacity(0.20)),
        };
        let pick = button.option;
        div()
            .id(ElementId::Name(format!("approval-btn-{epoch}-{ix}").into()))
            .flex_none()
            .relative()
            .h(zpx(32.))
            .pl(zpx(13.))
            .pr(zpx(if button.key.is_some() || chosen {
                9.
            } else {
                13.
            }))
            .rounded(zpx(9.))
            .flex()
            .flex_row()
            .items_center()
            .bg(bg)
            .text_size(zpx(crate::style::BODY.size))
            .font_weight(FontWeight::MEDIUM)
            .text_color(fg)
            .when(focused, |d| d.shadow(focus_ring(t)))
            .when(chosen && style == ButtonStyle::Ghost, |d| {
                d.bg(danger.opacity(0.12)).text_color(danger.opacity(0.95))
            })
            .child(button.label.clone())
            .child(chip)
            .when(live, |d| {
                d.cursor_pointer()
                    .hover(move |s| match style {
                        ButtonStyle::Ghost => s.text_color(danger.opacity(0.95)),
                        ButtonStyle::Primary => s.text_color(c(t.window)),
                        ButtonStyle::Secondary => s.text_color(ink(t, 0.96)),
                    })
                    .hover_fade(hover_tint, Some(press_tint))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.answer_option(pick, Some(ix), cx)
                    }))
            })
    }

    fn question_rows(
        &self,
        panel: &QuestionPanelState,
        q: &UserInputQuestion,
        live: bool,
        chosen: Option<usize>,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let epoch = panel.epoch;
        let (title, split_context) = match q.prompt.trim().split_once('\n') {
            Some((first, rest)) => (
                first.trim().to_string(),
                Some(rest.trim().to_string()).filter(|r| !r.is_empty()),
            ),
            None => (q.prompt.trim().to_string(), None),
        };
        let context = q
            .context
            .clone()
            .filter(|c| !c.trim().is_empty())
            .or(split_context);
        let total = panel.questions.len();
        let page = (total > 1).then(|| format!("{} of {total}", panel.current_page + 1));
        let mut rows = Vec::new();
        if total > 1 {
            let tabs = div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(zpx(6.))
                .pb(zpx(2.))
                .children(panel.questions.iter().enumerate().map(|(ix, item)| {
                    let active = ix == panel.current_page;
                    let done = panel.is_answered(ix);
                    let label = item
                        .header
                        .clone()
                        .filter(|h| !h.trim().is_empty())
                        .unwrap_or_else(|| format!("Q{}", ix + 1));
                    div()
                        .id(ElementId::Name(format!("question-tab-{epoch}-{ix}").into()))
                        .h(zpx(24.))
                        .px_2()
                        .rounded(zpx(6.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(zpx(5.))
                        .text_size(zpx(11.5))
                        .font_weight(if active {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .bg(if active {
                            c(t.accent).opacity(0.14)
                        } else if done {
                            c(t.success).opacity(0.1)
                        } else {
                            ink(t, 0.04)
                        })
                        .border_1()
                        .border_color(if active {
                            c(t.accent).opacity(0.45)
                        } else {
                            ink(t, 0.07)
                        })
                        .text_color(if active {
                            c(t.accent)
                        } else if done {
                            c(t.success)
                        } else {
                            ink(t, 0.6)
                        })
                        .when(live, |d| {
                            d.cursor_pointer()
                                .hover_fade(ink(t, 0.06), None)
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.jump_question_page(ix, cx);
                                }))
                        })
                        .when(done, |d| d.child(Icon::Check.el(zpx(10.))))
                        .child(format!("{}. {label}", ix + 1))
                }));
            rows.push(tabs.into_any_element());
        }
        rows.push(
            self.card_header(t, None, title, 4, true, page)
                .into_any_element(),
        );
        if let Some(context) = context {
            rows.push(
                div()
                    .text_size(zpx(crate::style::BODY.size))
                    .line_height(zpx(18.))
                    .text_color(ink(t, 0.6))
                    .line_clamp(6)
                    .child(context)
                    .into_any_element(),
            );
        }
        let text_only =
            matches!(q.kind, QuestionKind::Input | QuestionKind::Editor) && q.options.is_empty();
        let mut list = div().flex().flex_col().gap(zpx(6.));
        for (ix, option) in q.options.iter().enumerate() {
            let recommended =
                option.recommended || option.label.to_lowercase().contains("(recommended)");
            let label = option
                .label
                .replace(" (Recommended)", "")
                .replace(" (recommended)", "");
            let checked = panel.checked.contains(&ix);
            let focused = live && panel.keyboard && panel.focus == ix;
            let picked = chosen == Some(ix);
            let key = (ix < 9).then(|| (ix + 1).to_string());
            let multi = q.multi;
            let row = div()
                .id(ElementId::Name(format!("question-row-{epoch}-{ix}").into()))
                .min_h(zpx(40.))
                .px(zpx(12.))
                .py(zpx(10.))
                .rounded(zpx(9.))
                .bg(ink(t, if checked || picked { 0.08 } else { 0.035 }))
                .flex()
                .flex_row()
                .items_center()
                .gap(zpx(10.))
                .when(focused, |d| d.shadow(focus_ring(t)))
                .when(live, |d| d.hover_fade(ink(t, 0.06), None))
                .when(multi, |d| {
                    d.child(
                        div()
                            .flex_none()
                            .size(zpx(16.))
                            .rounded(zpx(4.))
                            .border_1()
                            .border_color(ink(t, if checked { 0.9 } else { 0.3 }))
                            .bg(if checked {
                                ink(t, 0.9)
                            } else {
                                gpui::transparent_black()
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(c(t.window))
                            .when(checked, |d| d.child(Icon::Check.el(zpx(11.)))),
                    )
                })
                .children(key.map(|k| {
                    let chip = if picked {
                        Icon::Check.el(zpx(12.)).into_any_element()
                    } else {
                        k.into_any_element()
                    };
                    key_chip(chip, ink(t, 0.06), ink(t, 0.54)).ml_0()
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .text_size(zpx(13.5))
                                .line_height(zpx(18.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(ink(t, 0.9))
                                .child(label),
                        )
                        .children(option.detail.clone().map(|d| {
                            div()
                                .text_size(zpx(crate::style::SMALL.size))
                                .line_height(zpx(16.))
                                .text_color(ink(t, 0.5))
                                .child(d)
                        })),
                )
                .when(recommended, |d| {
                    d.child(
                        div()
                            .flex_none()
                            .text_size(zpx(crate::style::CAPTION.size))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(c(t.accent).opacity(0.8))
                            .child("Recommended"),
                    )
                })
                .when(live, |d| {
                    d.cursor_pointer()
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            if multi {
                                this.with_panel(|p| {
                                    p.toggle(ix);
                                    p.focus = ix;
                                });
                                cx.notify();
                            } else {
                                this.answer_option(ix, Some(ix), cx);
                            }
                        }))
                });
            list = list.child(row);
        }
        let other_ix = q.options.len();
        let field = |this: &Self| {
            div()
                .min_h(zpx(36.))
                .px(zpx(10.))
                .py(zpx(6.))
                .rounded(zpx(8.))
                .bg(c(t.code).opacity(0.6))
                .border_1()
                .border_color(c(t.accent).opacity(0.5))
                .t_reading()
                .when(live, |d| d.child(this.question_input.clone()))
        };
        if q.other {
            let focused = live && panel.keyboard && panel.focus == other_ix;
            let el: AnyElement = if panel.other_open {
                field(self).into_any_element()
            } else {
                div()
                    .id(ElementId::Name(format!("question-other-{epoch}").into()))
                    .min_h(zpx(40.))
                    .px(zpx(12.))
                    .py(zpx(10.))
                    .rounded(zpx(9.))
                    .bg(ink(t, 0.035))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(10.))
                    .when(focused, |d| d.shadow(focus_ring(t)))
                    .when(live, |d| d.hover_fade(ink(t, 0.06), None))
                    .child(key_chip("O", ink(t, 0.06), ink(t, 0.54)).ml_0())
                    .child(
                        div()
                            .text_size(zpx(13.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(ink(t, 0.6))
                            .child("Other…"),
                    )
                    .when(live, |d| {
                        d.cursor_pointer().on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| this.open_other(cx)),
                        )
                    })
                    .into_any_element()
            };
            list = list.child(el);
        }
        if text_only {
            list = list.child(field(self));
        }
        rows.push(list.into_any_element());

        let hint = if text_only || panel.other_open {
            if q.required {
                "⏎ send"
            } else {
                "⏎ send · Esc skip"
            }
        } else if q.multi {
            if q.required {
                "↑↓ move · Space toggle · ⏎ submit"
            } else {
                "↑↓ move · Space toggle · ⏎ submit · Esc skip"
            }
        } else if q.required {
            "↑↓ move · ⏎ choose"
        } else {
            "↑↓ move · ⏎ choose · Esc skip"
        };
        let can_submit = !panel.checked.is_empty();
        let submit = (q.multi || text_only || panel.other_open).then(|| {
            let enabled = if q.multi && !panel.other_open {
                can_submit
            } else {
                true
            };
            div()
                .id(ElementId::Name(format!("question-submit-{epoch}").into()))
                .flex_none()
                .h(zpx(28.))
                .pl(zpx(10.))
                .pr(zpx(6.))
                .rounded(zpx(8.))
                .flex()
                .flex_row()
                .items_center()
                .bg(ink(t, if enabled { 0.92 } else { 0.1 }))
                .text_size(zpx(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if enabled {
                    c(t.window).opacity(0.9)
                } else {
                    ink(t, 0.35)
                })
                .when(live && enabled, |d| {
                    d.hover_fade(c(t.window).opacity(0.1), Some(c(t.window).opacity(0.18)))
                })
                .child("Submit")
                .child(key_chip(
                    "⏎",
                    c(t.window).opacity(if enabled { 0.10 } else { 0.0 }),
                    if enabled {
                        c(t.window).opacity(0.65)
                    } else {
                        ink(t, 0.34)
                    },
                ))
                .when(live && enabled, |d| {
                    d.cursor_pointer()
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            let text_mode = this.current_panel().is_some_and(|p| p.needs_text());
                            if text_mode {
                                this.submit_question_text(window, cx);
                            } else {
                                this.submit_checked(cx);
                            }
                        }))
                })
        });
        let skip_all = panel.can_skip_all().then(|| {
            let label = if total > 1 {
                "Skip & use defaults"
            } else {
                "Skip"
            };
            div()
                .id(ElementId::Name(format!("question-skip-all-{epoch}").into()))
                .flex_none()
                .h(zpx(28.))
                .px(zpx(10.))
                .rounded(zpx(8.))
                .flex()
                .items_center()
                .text_size(zpx(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(ink(t, 0.62))
                .when(live, |d| {
                    d.cursor_pointer()
                        .hover(|s| s.text_color(ink(t, 0.92)))
                        .hover_fade(ink(t, 0.06), None)
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.skip_all_questions(cx);
                        }))
                })
                .child(label)
        });
        let footer = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(zpx(8.))
            .child(
                div()
                    .flex_1()
                    .text_size(zpx(11.5))
                    .text_color(ink(t, 0.4))
                    .child(hint),
            )
            .children(skip_all)
            .children(submit)
            .child(self.stop_button(t, epoch, live, cx));
        rows.push(footer.into_any_element());
        rows
    }
}

fn dock_layer() -> gpui::Div {
    div().absolute().bottom_0().left_0().right_0()
}

/// Soft vertical window-colored fade behind the floating dock so scrolled
/// transcript lines dissolve above the composer instead of peeking under its
/// rounded bottom corners and margin.
fn dock_backdrop(t: Tokens, opacity: f32) -> gpui::Div {
    div()
        .absolute()
        .inset_0()
        .opacity(opacity)
        .flex()
        .flex_col()
        .child(
            div().flex_none().h(zpx(28.)).bg(gpui::linear_gradient(
                180.,
                gpui::linear_color_stop(c(t.window).opacity(0.), 0.),
                gpui::linear_color_stop(c(t.window), 1.),
            )),
        )
        .child(div().flex_1().bg(c(t.window)))
}
