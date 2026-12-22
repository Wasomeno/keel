//! Shared teammate portraits, custom media and typing indicators.
mod ink_portrait;
pub(crate) use ink_portrait::feature_preview;

use crate::style::{c, zpx};
use gpui::{AnimationExt as _, AnyElement, Bounds, div, fill, point, prelude::*, px, size};
use keel_proto::bots::BotAppearance;
use keel_theme::Tokens;
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotMood {
    Idle,
    Working,
    Awaiting,
    Still,
}

#[allow(clippy::too_many_arguments)]
pub fn render_bot_avatar(
    bot_id: &str,
    appearance: BotAppearance,
    avatar_path: Option<&std::path::Path>,
    is_creator: bool,
    mood: BotMood,
    logical_size: f32,
    clock_epoch: Instant,
    t: Tokens,
    reduced: bool,
) -> AnyElement {
    if let Some(path) = avatar_path {
        let accent = c(appearance.color.accent_rgba());
        let border = match mood {
            BotMood::Working | BotMood::Awaiting => accent.opacity(0.45),
            BotMood::Idle | BotMood::Still => c(t.border).opacity(0.45),
        };
        return div()
            .size(zpx(logical_size))
            .flex_none()
            .rounded_full()
            .overflow_hidden()
            .bg(accent.opacity(0.10))
            .border_1()
            .border_color(border)
            .child(
                gpui::img(path.to_path_buf())
                    .size_full()
                    .object_fit(gpui::ObjectFit::Cover),
            )
            .into_any_element();
    }
    ink_portrait::render(
        bot_id,
        appearance.portrait,
        is_creator,
        mood,
        logical_size,
        false,
        clock_epoch,
        None,
        t,
        reduced,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn render_bot_stage(
    bot_id: &str,
    appearance: BotAppearance,
    avatar_path: Option<&std::path::Path>,
    is_creator: bool,
    mood: BotMood,
    logical_size: f32,
    clock_epoch: Instant,
    pop_at: Option<Instant>,
    t: Tokens,
    reduced: bool,
) -> AnyElement {
    if let Some(path) = avatar_path {
        let accent = c(appearance.color.accent_rgba());
        let radius = (logical_size * 0.19).round().max(16.);
        let frame = div()
            .size(zpx(logical_size))
            .flex_none()
            .rounded(zpx(radius))
            .overflow_hidden()
            .bg(c(t.window))
            .border_1()
            .border_color(accent.opacity(0.32))
            .shadow(crate::style::elevation_raised(t))
            .child(
                gpui::img(path.to_path_buf())
                    .size_full()
                    .object_fit(gpui::ObjectFit::Cover),
            );
        if !reduced && let Some(at) = pop_at {
            let pop_id = at
                .checked_duration_since(clock_epoch)
                .map_or(0usize, |d| d.as_nanos() as usize);
            return frame
                .with_animation(
                    ("bot-stage-media-pop", pop_id),
                    gpui::Animation::new(crate::motion::BASE)
                        .with_easing(crate::motion::ease_out_strong),
                    |el, delta| {
                        el.opacity(0.65 + 0.35 * delta)
                            .relative()
                            .top(zpx(6. * (1.0 - delta)))
                    },
                )
                .into_any_element();
        }
        return frame.into_any_element();
    }
    ink_portrait::render(
        bot_id,
        appearance.portrait,
        is_creator,
        mood,
        logical_size,
        true,
        clock_epoch,
        pop_at,
        t,
        reduced,
    )
}

/// Compact neutral 3-dot wave indicator for sidebar inbox rows (iMessage /
/// Telegram style). Static under Reduce Motion.
pub(crate) fn render_inline_typing_dots(
    clock_epoch: Instant,
    color: gpui::Hsla,
    reduced: bool,
) -> AnyElement {
    let animate = !reduced;
    gpui::canvas(
        move |_, _, _| (),
        move |bounds, _, window, _| {
            if animate {
                window.request_animation_frame();
            }
            let elapsed = if animate {
                Instant::now()
                    .saturating_duration_since(clock_epoch)
                    .as_secs_f32()
            } else {
                0.0
            };
            let zoom = crate::style::zoom();
            let r = 1.9 * zoom;
            let spacing = 6.2 * zoom;
            let start_x = f32::from(bounds.origin.x) + r;
            let cy = f32::from(bounds.origin.y) + f32::from(bounds.size.height) * 0.56;
            for i in 0..3 {
                let phase = elapsed * 4.0 - (i as f32) * 0.72;
                let wave = if animate {
                    phase.sin().max(0.0).powf(1.5)
                } else {
                    0.5
                };
                let dot_dy = -wave * 2.0 * zoom;
                let alpha = 0.34 + 0.56 * wave;
                let x = start_x + (i as f32) * spacing;
                let y = cy + dot_dy;
                window.paint_quad(
                    fill(
                        Bounds::new(
                            point(px(x - r), px(y - r)),
                            size(px(r * 2.0), px(r * 2.0)),
                        ),
                        color.opacity(alpha),
                    )
                    .corner_radii(px(r)),
                );
            }
        },
    )
    .w(zpx(22.))
    .h(zpx(16.))
    .into_any_element()
}

/// Natural height (px) of the Bot typing loader bubble (`pt_2` + `34px` bubble + `pb_1`).
pub const BOT_LOADER_H: f32 = 46.0;

/// In a direct thread the header already identifies the sender. Shared chats
/// keep a portrait and the sender's accent beside each typing indicator.
pub(crate) fn render_bot_typing_loader(
    sender: Option<&crate::transcript::BotChatTheme>,
    activity: Option<&str>,
    clock_epoch: Instant,
    t: Tokens,
    reduced: bool,
    look: Option<crate::motion::RowLook>,
) -> AnyElement {
    let accent = sender.map(|bot| c(bot.appearance.color.accent_rgba()));
    let dots = accent.unwrap_or_else(|| c(t.text_muted));
    let animate = !reduced;
    let look = look.unwrap_or(crate::motion::RowLook {
        opacity: 1.,
        dy: 0.,
        height: 1.,
    });
    let dy = if reduced { 0. } else { look.dy };

    let bubble = div()
        .min_w_0()
        .max_w(gpui::relative(1.))
        .h(zpx(34.))
        .px_3p5()
        .rounded(zpx(16.))
        .rounded_bl(zpx(4.))
        .bg(c(t.surface))
        .border_1()
        .border_color(accent.map_or_else(gpui::transparent_black, |color| color.opacity(0.22)))
        .flex()
        .items_center()
        .justify_center()
        .child(if let Some(label) = activity {
            div()
                .min_w_0()
                .truncate()
                .text_size(zpx(13.))
                .text_color(c(t.text_muted))
                .child(crate::trace_view::live_activity_word(
                    label, clock_epoch.elapsed(), c(t.text_muted), c(t.text), reduced,
                ))
                .when(animate, |d| d.child(gpui::canvas(
                    |_, _, _| (),
                    |_, _, window, _| window.request_animation_frame(),
                ).absolute().size_0()))
                .into_any_element()
        } else {
            gpui::canvas(
                move |_, _, _| (),
                move |bounds, _, window, _| {
                    if animate {
                        window.request_animation_frame();
                    }
                    let elapsed = if animate {
                        Instant::now()
                            .saturating_duration_since(clock_epoch)
                            .as_secs_f32()
                    } else {
                        0.0
                    };
                    let cx = f32::from(bounds.origin.x) + f32::from(bounds.size.width) * 0.5;
                    let cy = f32::from(bounds.origin.y) + f32::from(bounds.size.height) * 0.5;
                    let zoom = crate::style::zoom();
                    let r = 2.6 * zoom;
                    let spacing = 8.5 * zoom;
                    for i in 0..3 {
                        let phase = elapsed * 5.2 - (i as f32) * 0.72;
                        let wave = if animate {
                            phase.sin().max(0.0).powf(1.5)
                        } else {
                            0.45
                        };
                        let dot_dy = -wave * 3.4 * zoom;
                        let alpha = 0.40 + 0.60 * wave;
                        let x = cx + (i as f32 - 1.0) * spacing;
                        let y = cy + dot_dy;
                        window.paint_quad(
                            fill(
                                Bounds::new(
                                    point(px(x - r), px(y - r)),
                                    size(px(r * 2.0), px(r * 2.0)),
                                ),
                                dots.opacity(alpha),
                            )
                            .corner_radii(px(r)),
                        );
                    }
                },
            )
            .w(zpx(28.))
            .h(zpx(14.))
            .into_any_element()
        });

    let content = div()
        .min_w_0()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .children(sender.map(|bot| {
            render_bot_avatar(
                &bot.id,
                bot.appearance,
                bot.avatar_path.as_deref(),
                bot.is_creator,
                BotMood::Working,
                20.,
                clock_epoch,
                t,
                reduced,
            )
        }))
        .child(bubble);

    div()
        .w_full()
        .flex_none()
        .overflow_hidden()
        .h(zpx(BOT_LOADER_H * look.height))
        .px_4()
        .flex()
        .flex_col()
        .items_start()
        .child(
            div()
                .relative()
                .max_w(gpui::relative(1.))
                .top(zpx(dy))
                .opacity(look.opacity)
                .pt_2()
                .pb_1()
                .child(content),
        )
        .into_any_element()
}

fn is_dark(rgba: u32) -> bool {
    let r = ((rgba >> 24) & 0xFF) as f32;
    let g = ((rgba >> 16) & 0xFF) as f32;
    let b = ((rgba >> 8) & 0xFF) as f32;
    (0.299 * r + 0.587 * g + 0.114 * b) < 128.0
}

fn fnv1a(s: &str) -> u32 {
    let mut hash: u32 = 2_166_136_261;
    for b in s.as_bytes() {
        hash ^= *b as u32;
        hash = hash.wrapping_mul(16_777_619);
    }
    hash
}

fn ease_in_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) * 0.5
    }
}

fn ease_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

fn compute_blink(time: f32, animate: bool) -> f32 {
    if !animate {
        return 1.0;
    }
    let cycle = time.rem_euclid(7.6);
    let blink_at = |start: f32, dur: f32| -> f32 {
        if cycle > start && cycle < start + dur {
            let u = (cycle - start) / dur;
            // Fast close (first 38%), softer open (remaining 62%)
            let shaped = if u < 0.38 {
                ease_out_cubic(u / 0.38)
            } else {
                1.0 - ease_in_out_cubic((u - 0.38) / 0.62)
            };
            1.0 - 0.82 * shaped
        } else {
            1.0
        }
    };
    blink_at(2.20, 0.17)
        .min(blink_at(5.55, 0.15))
        .min(blink_at(5.82, 0.14))
}
