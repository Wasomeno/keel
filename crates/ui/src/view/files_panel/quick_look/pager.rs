use crate::view::tooltip::TooltipExt;
use super::*;
use gpui::{ObjectFit, RenderImage, Task};
use std::sync::Arc;

const FADE: Duration = Duration::from_millis(160);

struct Transition {
    outgoing: Arc<RenderImage>,
    started: Instant,
}

pub(super) struct Pager {
    deck: Rc<slides::Deck>,
    current: usize,
    zoom: f32,
    area: Rc<std::cell::Cell<(f32, f32)>>,
    requested: usize,
    animate: bool,
    image: Arc<RenderImage>,
    transition: Option<Transition>,
    loading: Option<Task<()>>,
    error: Option<String>,
}

impl Pager {
    pub(super) async fn open(
        path: PathBuf,
        data_dir: PathBuf,
        cx: &gpui::AsyncApp,
    ) -> Result<Self, String> {
        let deck = slides::Deck::open(path, data_dir, cx).await?;
        let image = slides::render(deck.clone(), 0, cx).await?;
        Ok(Self {
            zoom: 1.,
            area: Rc::default(),
            deck,
            current: 0,
            requested: 0,
            animate: false,
            image,
            transition: None,
            loading: None,
            error: None,
        })
    }

    pub(super) fn release(self, cx: &mut Context<KeelWindow>) {
        cx.defer(move |cx| {
            cx.drop_image(self.image, None);
            if let Some(transition) = self.transition {
                cx.drop_image(transition.outgoing, None);
            }
        });
    }

    pub(super) fn state_json(&self) -> serde_json::Value {
        serde_json::json!({
            "current": self.current + 1,
            "zoom": self.zoom,
            "requested": self.requested + 1,
            "total": self.deck.len(),
            "transitioning": self.transition.is_some(),
            "loading": self.loading.is_some(),
            "error": self.error,
        })
    }

    pub(super) fn render(
        &mut self,
        t: Tokens,
        reduced: bool,
        window: &mut Window,
        cx: &mut Context<KeelWindow>,
    ) -> AnyElement {
        if self
            .transition
            .as_ref()
            .is_some_and(|transition| reduced || transition.started.elapsed() >= FADE)
            && let Some(transition) = self.transition.take()
        {
            cx.drop_image(transition.outgoing, Some(window));
        }
        let area = self.area.clone();
        let (width, height) = area.get();
        let measure = gpui::canvas(
            move |bounds, window, _| {
                let now = (f32::from(bounds.size.width), f32::from(bounds.size.height));
                if now != area.get() {
                    area.set(now);
                    window.refresh();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        let ratio = self.deck.aspect_ratio();
        let slide_width = width.min(height * ratio) * self.zoom;
        let picture = div()
            .relative()
            .flex_none()
            .w(px(slide_width))
            .h(px(slide_width / ratio))
            .children(
                self.transition
                    .as_ref()
                    .map(|transition| slide_image(transition.outgoing.clone(), 1.)),
            )
            .child(slide_image(
                self.image.clone(),
                self.transition.as_ref().map_or(1., |transition| {
                    window.request_animation_frame();
                    crate::motion::ease_out_strong(
                        (transition.started.elapsed().as_secs_f32() / FADE.as_secs_f32()).min(1.),
                    )
                }),
            ));
        let stage = div()
            .id("presentation-slide")
            .relative()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_scroll()
            .bg(c(t.window))
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.files.focus.focus(window, cx);
                }),
            )
            .child(measure)
            .child(
                div()
                    .flex()
                    .min_w_full()
                    .min_h_full()
                    .items_center()
                    .justify_center()
                    .w(px(width.max(slide_width)))
                    .h(px(height.max(slide_width / ratio)))
                    .child(picture),
            );
        let total = self.deck.len();
        let status = self.error.as_ref().map(|error| {
            div()
                .px_3()
                .py_1()
                .t_caption()
                .text_color(c(t.danger))
                .child(error.clone())
        });
        let controls = {
            div()
                .flex_none()
                .h(zpx(46.))
                .flex()
                .justify_center()
                .items_center()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .px_1()
                        .py_0p5()
                        .rounded_full()
                        .border_1()
                        .border_color(c(t.border))
                        .bg(c(t.surface))
                        .child(slide_button(-1, self.requested > 0, t, cx))
                        .child(
                            div()
                                .id("presentation-slide-count")
                                .min_w(zpx(62.))
                                .text_center()
                                .t_small()
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(c(t.text_muted))
                                .child(format!("{} / {total}", self.current + 1))
                                .keel_tooltip(move |_, cx| {
                                    cx.new(|_| {
                                        crate::view::tooltip::Tip::new(
                                            "Current slide / total slides",
                                            t,
                                        )
                                    })
                                    .into()
                                }),
                        )
                        .child(slide_button(1, self.requested + 1 < total, t, cx))
                        .child(zoom_button(-1, self.zoom, t, cx))
                        .child(zoom_button(1, self.zoom, t, cx))
                        .child(fullscreen_button(window.is_fullscreen(), t, cx)),
                )
        };
        div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .px_2()
            .child(stage)
            .children(status)
            .child(controls)
            .into_any_element()
    }
}

fn slide_image(image: Arc<RenderImage>, opacity: f32) -> impl IntoElement {
    div()
        .absolute()
        .inset_0()
        .opacity(opacity)
        .child(gpui::img(image).size_full().object_fit(ObjectFit::Contain))
}

fn zoom_button(
    direction: i32,
    zoom: f32,
    t: Tokens,
    cx: &mut Context<KeelWindow>,
) -> impl IntoElement {
    let (id, icon, hint) = if direction < 0 {
        ("presentation-zoom-out", Icon::Minus, "Zoom out")
    } else {
        ("presentation-zoom-in", Icon::Plus, "Zoom in")
    };
    let next = (zoom + direction as f32 * 0.5).clamp(1., 4.);
    icon_button(id, icon, t)
        .aria_label(hint)
        .when(next == zoom, |b| b.opacity(0.35).cursor_default())
        .keel_tooltip(move |_, cx| cx.new(|_| crate::view::tooltip::Tip::new(hint, t)).into())
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            if let Some(pager) = this
                .files
                .viewer
                .quick_look
                .as_mut()
                .and_then(|p| p.pager.as_mut())
            {
                pager.zoom = next;
                cx.notify();
            }
        }))
}

fn fullscreen_button(full: bool, t: Tokens, cx: &mut Context<KeelWindow>) -> impl IntoElement {
    let (icon, hint) = if full {
        (Icon::Shrink, "Exit full screen")
    } else {
        (Icon::Expand, "Full screen")
    };
    icon_button("presentation-fullscreen", icon, t)
        .aria_label(hint)
        .keel_tooltip(move |_, cx| cx.new(|_| crate::view::tooltip::Tip::new(hint, t)).into())
        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
            if !full && !this.right_panel_expanded() {
                this.toggle_right_panel_expand(cx);
            }
            window.toggle_fullscreen();
        }))
}

fn slide_button(
    direction: isize,
    enabled: bool,
    t: Tokens,
    cx: &mut Context<KeelWindow>,
) -> impl IntoElement {
    let (id, icon, hint) = if direction < 0 {
        ("presentation-previous", Icon::Back, "Previous slide (←)")
    } else {
        ("presentation-next", Icon::Forward, "Next slide (→)")
    };
    icon_button(id, icon, t)
        .rounded_full()
        .aria_label(hint)
        .focusable()
        .tab_stop(true)
        .focus_visible(|style| style.bg(c(t.selected)))
        .when(!enabled, |button| button.opacity(0.35).cursor_default())
        .keel_tooltip(move |_, cx| cx.new(|_| crate::view::tooltip::Tip::new(hint, t)).into())
        .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
            if enabled {
                this.quick_look_step(direction, !matches!(event, ClickEvent::Keyboard(_)), cx);
            }
        }))
}

impl KeelWindow {
    pub(in crate::view) fn quick_look_step(
        &mut self,
        direction: isize,
        animate: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(pager) = self
            .files
            .viewer
            .quick_look
            .as_mut()
            .filter(|preview| self.files.selected.as_deref() == Some(preview.path.as_str()))
            .and_then(|preview| preview.pager.as_mut())
        else {
            return false;
        };
        let next = pager
            .requested
            .saturating_add_signed(direction)
            .min(pager.deck.len() - 1);
        if next != pager.requested {
            pager.requested = next;
            pager.animate = animate;
            pager.error = None;
            self.quick_look_load_slide(cx);
            cx.notify();
        }
        true
    }

    fn quick_look_load_slide(&mut self, cx: &mut Context<Self>) {
        let Some(preview_id) = self
            .files
            .viewer
            .quick_look
            .as_ref()
            .map(|preview| preview.id())
        else {
            return;
        };
        let Some(pager) = self
            .files
            .viewer
            .quick_look
            .as_mut()
            .and_then(|preview| preview.pager.as_mut())
        else {
            return;
        };
        if pager.loading.is_some() || pager.requested == pager.current {
            return;
        }
        let deck = pager.deck.clone();
        let index = pager.requested;
        pager.loading = Some(cx.spawn(async move |this, cx| {
            let result = slides::render(deck, index, cx).await;
            let _ = this.update(cx, |this, cx| {
                let reduced = this.reduced();
                let Some(preview) = this
                    .files
                    .viewer
                    .quick_look
                    .as_mut()
                    .filter(|preview| preview.id() == preview_id)
                else {
                    if let Ok(image) = result {
                        cx.drop_image(image, None);
                    }
                    return;
                };
                let Some(pager) = preview.pager.as_mut() else {
                    if let Ok(image) = result {
                        cx.drop_image(image, None);
                    }
                    return;
                };
                pager.loading = None;
                match result {
                    Ok(image) if pager.requested == index => {
                        let interrupted = pager.transition.take().is_some_and(|transition| {
                            cx.drop_image(transition.outgoing, None);
                            transition.started.elapsed() < FADE
                        });
                        let outgoing = std::mem::replace(&mut pager.image, image);
                        pager.current = index;
                        if pager.animate && !reduced && !interrupted {
                            pager.transition = Some(Transition {
                                outgoing,
                                started: Instant::now(),
                            });
                        } else {
                            cx.drop_image(outgoing, None);
                        }
                    }
                    Ok(image) => cx.drop_image(image, None),
                    Err(_) if pager.requested != index => {}
                    Err(error) => {
                        pager.requested = pager.current;
                        pager.error = Some(error);
                    }
                }
                this.quick_look_load_slide(cx);
                cx.notify();
            });
        }));
    }
}
