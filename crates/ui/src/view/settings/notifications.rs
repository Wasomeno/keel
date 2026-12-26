//! Settings → Notifications: organized into three scannable cards
//! (Triggers, Alerts, Sound) with hover tooltips instead of inline prose.

use std::time::Instant;

use gpui::{
    AnyElement, App, ClickEvent, Context, ElementId, IntoElement, WeakEntity, Window, div,
    prelude::*,
};
use keel_theme::Tokens;

use super::super::KeelWindow;
use super::super::attached_menu::{PickerAnchor, measured_menu};
use super::controls::{
    ButtonKind, button, card_group_header, render_sound_preview_btn, setting_row_info,
    settings_card, toggle,
};
use crate::hover_fade::HoverFadeExt;
use crate::icons::Icon;
use crate::motion::FoldMotion;
use crate::notify::NotifyEvent;
use crate::style::{CONTROL_H, KeelStyled, c, r_md, r_sm, zpx};

/// Render-local state: only the glyph moves, while picker state and focus change immediately.
struct SoundChevron {
    open: bool,
    pointer_click: Option<bool>,
    motion: Option<FoldMotion>,
}

impl SoundChevron {
    fn new(open: bool) -> Self {
        Self {
            open,
            pointer_click: None,
            motion: None,
        }
    }

    fn frame(&mut self, open: bool, cut: bool, pointer_exit: bool, now: Instant) -> (f32, bool) {
        let pointer = self.pointer_click.take().unwrap_or(!open && pointer_exit);
        if self.open != open {
            self.open = open;
            if pointer && !cut {
                let mut motion = if let Some(mut motion) = self.motion.take() {
                    motion.reverse(now);
                    motion
                } else {
                    FoldMotion::new(open)
                };
                motion.start(now);
                self.motion = Some(motion);
            } else {
                self.motion = None;
            }
        }
        if cut {
            self.motion = None;
        }
        let target = if open { 1. } else { 0. };
        let fraction = self.motion.map_or(target, |motion| motion.chevron(now));
        let moving = fraction != target;
        if !moving {
            self.motion = None;
        }
        (std::f32::consts::PI * fraction, moving)
    }
}

/// Translate the existing menu phase into a paint clock, without changing
/// which owner receives Escape, outside clicks, or focus.
#[derive(Default)]
struct SoundMenuClock {
    phase: Option<Option<u64>>,
    since: Option<Instant>,
    cut: bool,
}

impl SoundMenuClock {
    fn frame(
        &mut self,
        phase: Option<Option<u64>>,
        cut: bool,
        now: Instant,
    ) -> Option<(bool, Option<Instant>)> {
        if self.phase != phase {
            self.phase = phase;
            self.since = phase.map(|_| now);
            self.cut = false;
        }
        self.cut |= cut;
        let leaving = phase?.is_some();
        (!leaving || !self.cut).then_some((leaving, self.since.filter(|_| !self.cut)))
    }
}

#[derive(IntoElement)]
struct SoundTrigger {
    button: gpui::Stateful<gpui::Div>,
    view: WeakEntity<KeelWindow>,
    tint: gpui::Hsla,
    open: bool,
    cut: bool,
    anchor: PickerAnchor,
    menu: Option<(Option<u64>, gpui::Stateful<gpui::Div>)>,
}

impl RenderOnce for SoundTrigger {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state("sound-trigger-motion", cx, |_, _| {
            (SoundChevron::new(self.open), SoundMenuClock::default())
        });
        let now = Instant::now();
        let phase = self.menu.as_ref().map(|(leaving, _)| *leaving);
        let ((radians, moving), animation) = state.update(cx, |(chevron, menu_clock), _| {
            let keyboard_click = chevron.pointer_click == Some(false);
            (
                chevron.frame(self.open, self.cut, matches!(phase, Some(Some(_))), now),
                menu_clock.frame(phase, self.cut || keyboard_click, now),
            )
        });
        if moving {
            window.request_animation_frame();
        }
        let trigger = self
            .button
            .child(
                Icon::ChevronDown
                    .el(zpx(11.))
                    .text_color(self.tint)
                    .with_transformation(gpui::Transformation::rotate(gpui::radians(radians))),
            )
            .on_click(move |event: &ClickEvent, _, cx| {
                let _ = self.view.update(cx, |this, cx| {
                    if this.menu_just_dismissed("sound-list") {
                        return;
                    }
                    state.update(cx, |(chevron, _), _| {
                        chevron.pointer_click = Some(!event.is_keyboard());
                    });
                    this.show_sound_menu = !this.show_sound_menu;
                    cx.notify();
                });
            });
        let popup = self
            .menu
            .zip(animation)
            .map(|((_, panel), (leaving, since))| {
                measured_menu(
                    self.anchor.clone(),
                    panel,
                    Some(zpx(180.)),
                    zpx(200.),
                    since,
                    leaving,
                    super::super::overlay_routing::MODAL_LAYER,
                )
            });
        div()
            .relative()
            .child(trigger)
            .child(self.anchor.measure())
            .children(popup)
    }
}

impl KeelWindow {
    fn set_notify(&mut self, change: impl FnOnce(&mut keel_proto::NotifySettings)) {
        change(&mut self.state.ui_settings.notifications);
        self.state.save_settings();
        self.refresh_dock_badge();
    }

    fn notify_toggle(&mut self, change: impl FnOnce(&mut keel_proto::NotifySettings)) {
        self.set_notify(change);
    }

    pub(in crate::view) fn preview_sound(&mut self, cx: &mut Context<Self>) {
        self.preview_event_sound(NotifyEvent::Finished, cx);
    }

    fn preview_event_sound(&mut self, event: NotifyEvent, cx: &mut Context<Self>) {
        let n = &self.state.ui_settings.notifications;
        let Some(duration) = crate::background::alert_sound(&self.state.data_dir, &n.sound, event)
            .and_then(|sound| crate::platform_notify::play_sound(sound, n.volume.max(0.05)))
        else {
            return;
        };
        self.sound_preview = Some(event);
        self.sound_preview_epoch = self.sound_preview_epoch.wrapping_add(1);
        let epoch = self.sound_preview_epoch;
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(duration).await;
            let _ = this.update(cx, |this, cx| {
                if this.sound_preview_epoch == epoch {
                    this.sound_preview = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn choose_sound(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Use sound".into()),
        });
        let data_dir = self.state.data_dir.clone();
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let result = cx
                .background_spawn(async move { crate::background::import_sound(&data_dir, &path) })
                .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(name) => {
                        this.import_error = None;
                        this.set_notify(|n| n.sound = keel_proto::SoundChoice::Custom(name));
                        this.preview_sound(cx);
                    }
                    Err(err) => this.import_error = Some(format!("Couldn't use that sound: {err}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn render_notifications_tab(
        &mut self,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        use crate::platform_notify::{BannerPermission, banner_permission};
        use keel_proto::{BadgeStyle, SoundChoice};

        let n = self.state.ui_settings.notifications.clone();
        let switch = |id: &'static str, on: bool| toggle(id.to_string(), on, t);

        // 1. Triggers card
        let per_event = matches!(n.sound, SoundChoice::Default);
        let trigger_rows = [
            (
                NotifyEvent::Finished,
                "Agent finished",
                "notify-finished",
                "preview-finished",
            ),
            (
                NotifyEvent::NeedsInput,
                "Needs your input",
                "notify-input",
                "preview-input",
            ),
            (
                NotifyEvent::Error,
                "Turn error",
                "notify-error",
                "preview-error",
            ),
        ]
        .into_iter()
        .map(|(event, label, id, preview_id)| {
            let controls = div()
                .flex()
                .items_center()
                .gap(zpx(10.))
                .when(per_event, |row| {
                    row.child(
                        render_sound_preview_btn(preview_id, self.sound_preview == Some(event), t)
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.preview_event_sound(event, cx);
                            })),
                    )
                })
                .child(switch(id, event.enabled(&n)).on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        this.notify_toggle(|n| match event {
                            NotifyEvent::Finished => n.on_finished = !n.on_finished,
                            NotifyEvent::NeedsInput => n.on_needs_input = !n.on_needs_input,
                            NotifyEvent::Error => n.on_error = !n.on_error,
                        });
                        cx.notify();
                    },
                )));
            setting_row_info(t, label, None, controls.into_any_element())
        })
        .collect::<Vec<_>>();

        // 2. Alerts card (Badge, Dock bounce, macOS Banner + permission notice)
        crate::platform_notify::refresh_permission();
        let permission = banner_permission();
        let banner_notice = (n.banner && permission != BannerPermission::Allowed).then(|| {
            let (msg, action): (&'static str, Option<AnyElement>) = match permission {
                BannerPermission::Denied => (
                    "Banners are blocked in macOS System Settings.",
                    Some(
                        button(
                            "notify-open-settings",
                            "Open Settings",
                            ButtonKind::Ghost,
                            true,
                            t,
                        )
                        .on_click(|_, _, _| crate::platform_notify::open_notification_settings())
                        .into_any_element(),
                    ),
                ),
                BannerPermission::NotAsked => (
                    "Permission required to show macOS banners.",
                    Some(
                        button("notify-ask", "Allow", ButtonKind::Ghost, true, t)
                            .on_click(|_, _, _| crate::platform_notify::request_permission())
                            .into_any_element(),
                    ),
                ),
                _ => ("Banners require the installed Keel.app bundle.", None),
            };
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(zpx(12.))
                .py(zpx(8.))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(zpx(8.))
                        .t_small()
                        .text_color(c(t.warning))
                        .child(Icon::Alert.el(zpx(13.)))
                        .child(msg),
                )
                .children(action)
        });

        let mut alert_rows = vec![
            setting_row_info(
                t,
                "Badge",
                Some("On the Dock icon and sidebar chats."),
                self.render_segmented_control(
                    "badge",
                    &[
                        ("Count", BadgeStyle::Count),
                        ("Dot", BadgeStyle::Dot),
                        ("None", BadgeStyle::None),
                    ],
                    n.badge,
                    52.0,
                    t,
                    cx,
                    |this, style, _| {
                        this.set_notify(|n| n.badge = style);
                    },
                )
                .into_any_element(),
            ),
            setting_row_info(
                t,
                "Bounce Dock icon",
                None,
                switch("notify-bounce", n.bounce)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.notify_toggle(|n| n.bounce = !n.bounce);
                        cx.notify();
                    }))
                    .into_any_element(),
            ),
            setting_row_info(
                t,
                "macOS banner",
                Some("Click a banner to jump to its chat."),
                switch("notify-banner", n.banner)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.notify_toggle(|n| n.banner = !n.banner);
                        if this.state.ui_settings.notifications.banner
                            && banner_permission() == BannerPermission::NotAsked
                        {
                            crate::platform_notify::request_permission();
                        }
                        cx.notify();
                    }))
                    .into_any_element(),
            ),
        ];
        if let Some(notice) = banner_notice {
            alert_rows.push(notice);
        }

        // 3. Sound card
        if self.show_sound_menu && self.system_sounds.is_empty() {
            self.system_sounds = crate::background::system_sounds();
        }
        let sound_label = crate::background::sound_label(&n.sound);
        let volumes = [
            (0.25_f32, "25%"),
            (0.5, "50%"),
            (0.75, "75%"),
            (1.0, "100%"),
        ];
        let nearest = volumes
            .iter()
            .min_by(|a, b| (a.0 - n.volume).abs().total_cmp(&(b.0 - n.volume).abs()))
            .map(|v| v.0)
            .unwrap_or(0.75);

        let sound_anchor = PickerAnchor::default();
        let sound_phase = self.menu_phase("sound-list", self.show_sound_menu, cx);
        let sound_menu = if let Some(leaving) = sound_phase {
            let mut options: Vec<(SoundChoice, String)> = vec![
                (SoundChoice::None, "None".into()),
                (
                    SoundChoice::Default,
                    crate::background::sound_label(&SoundChoice::Default),
                ),
            ];
            options.extend(
                self.system_sounds
                    .iter()
                    .map(|name| (SoundChoice::System(name.clone()), name.clone())),
            );
            if let SoundChoice::Custom(_) = &n.sound {
                options.push((n.sound.clone(), crate::background::sound_label(&n.sound)));
            }

            let weak_dismiss = cx.entity().downgrade();
            let outside_anchor = sound_anchor.clone();
            let dismiss =
                move |event: &gpui::MouseDownEvent, _: &mut gpui::Window, cx: &mut gpui::App| {
                    if !outside_anchor.outside_trigger(event.position) {
                        return;
                    }
                    let _ = weak_dismiss.update(cx, |this: &mut KeelWindow, cx| {
                        this.note_menu_dismissed("sound-list");
                        this.show_sound_menu = false;
                        cx.notify();
                    });
                };

            let mut items: Vec<AnyElement> = options
                .into_iter()
                .enumerate()
                .map(|(ix, (choice, label))| {
                    let selected = choice == n.sound;
                    div()
                        .id(ElementId::Name(format!("sound-opt-{ix}").into()))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(zpx(8.))
                        .px(zpx(8.))
                        .py(zpx(4.))
                        .rounded(r_sm())
                        .t_small()
                        .cursor_pointer()
                        .when(selected, |d| d.bg(c(t.selected)))
                        .when(!selected, |d| d.hover_fade(c(t.hover), None))
                        .child(
                            div()
                                .w(zpx(12.))
                                .text_color(c(t.accent))
                                .when(selected, |d| {
                                    d.child(Icon::Check.sized(crate::icons::IconSize::Xs))
                                }),
                        )
                        .child(label)
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            if !this.show_sound_menu {
                                return;
                            }
                            let choice = choice.clone();
                            this.show_sound_menu = false;
                            this.set_notify(|n| n.sound = choice);
                            this.preview_sound(cx);
                            cx.notify();
                        }))
                        .into_any_element()
                })
                .collect();

            items.push(
                div()
                    .id("sound-opt-custom")
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(8.))
                    .px(zpx(8.))
                    .py(zpx(4.))
                    .rounded(r_sm())
                    .t_small()
                    .text_color(c(t.accent))
                    .cursor_pointer()
                    .hover_fade(c(t.hover), None)
                    .child(div().w(zpx(12.)))
                    .child("Custom…")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        if !this.show_sound_menu {
                            return;
                        }
                        this.show_sound_menu = false;
                        this.choose_sound(cx);
                    }))
                    .into_any_element(),
            );

            let panel = super::super::menu_panel_surface("sound-list", t, items)
                .when(leaving.is_none(), |d| d.on_mouse_down_out(dismiss));
            Some((leaving, panel))
        } else {
            None
        };

        let is_playing = self.sound_preview.is_some();
        let is_none = matches!(n.sound, SoundChoice::None);

        let sound_control_trigger = SoundTrigger {
            button: div()
                .id("sound-picker")
                .flex()
                .flex_row()
                .items_center()
                .gap(zpx(8.))
                .px(zpx(10.))
                .h(zpx(CONTROL_H))
                .rounded(r_md())
                .bg(if self.show_sound_menu {
                    c(t.selected)
                } else {
                    c(t.input)
                })
                .border_1()
                .border_color(if self.show_sound_menu {
                    c(t.accent)
                } else {
                    c(t.border)
                })
                .t_small()
                .text_color(c(t.text))
                .cursor_pointer()
                .hover_fade(c(t.hover), Some(c(t.selected)))
                .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                .child(Icon::Volume2.el(zpx(12.)).text_color(c(if is_none {
                    t.text_faint
                } else {
                    t.text_muted
                })))
                .child(sound_label),
            view: cx.entity().downgrade(),
            tint: c(t.text_muted),
            open: self.show_sound_menu,
            cut: self.reduced() || self.menus_cut_now,
            anchor: sound_anchor,
            menu: sound_menu,
        };

        let sound_control = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(zpx(8.))
            .child(sound_control_trigger)
            .when(!is_none && !per_event, |d| {
                d.child(
                    render_sound_preview_btn("sound-preview-btn", is_playing, t).on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| this.preview_sound(cx)),
                    ),
                )
            });

        let sound_rows = vec![
            setting_row_info(t, "Sound", None, sound_control.into_any_element()),
            setting_row_info(
                t,
                "Volume",
                None,
                self.render_segmented_control(
                    "volume",
                    &[
                        ("25%", 0.25_f32),
                        ("50%", 0.5),
                        ("75%", 0.75),
                        ("100%", 1.0),
                    ],
                    nearest,
                    46.0,
                    t,
                    cx,
                    |this, volume, cx| {
                        this.set_notify(|n| n.volume = volume);
                        this.preview_sound(cx);
                    },
                )
                .into_any_element(),
            ),
            setting_row_info(
                t,
                "Background only",
                Some("Only while Keel isn't the active window."),
                switch("notify-sound-bg", n.sound_in_background_only)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.notify_toggle(|n| {
                            n.sound_in_background_only = !n.sound_in_background_only
                        });
                        cx.notify();
                    }))
                    .into_any_element(),
            ),
        ];

        div()
            .flex()
            .flex_col()
            .gap(zpx(24.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(card_group_header(
                        "Notify when",
                        Some("For chats you aren't looking at."),
                        None,
                        t,
                    ))
                    .child(settings_card(trigger_rows, t)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(card_group_header("Alerts", None, None, t))
                    .child(settings_card(alert_rows, t)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(card_group_header("Sound", None, None, t))
                    .child(settings_card(sound_rows, t))
                    .when_some(self.import_error.clone(), |d, error| {
                        d.child(
                            div()
                                .pt(zpx(8.))
                                .t_small()
                                .text_color(c(t.danger))
                                .child(error),
                        )
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{SoundChevron, SoundMenuClock};
    use std::f32::consts::PI;
    use std::time::{Duration, Instant};

    #[test]
    fn sound_disclosure_pointer_uses_shared_endpoints_and_reverses_in_place() {
        let now = Instant::now();
        let mut chevron = SoundChevron::new(false);
        chevron.pointer_click = Some(true);
        assert_eq!(chevron.frame(true, false, false, now), (0., true));
        let middle = now + Duration::from_millis(40);
        let (partial, true) = chevron.frame(true, false, false, middle) else {
            panic!("pointer-open glyph should still be moving");
        };
        assert!(partial > 0. && partial < PI);
        assert_eq!(chevron.frame(false, false, true, middle), (partial, true));
        assert_eq!(
            chevron.frame(false, false, true, middle + crate::motion::CHEVRON_CLOSE),
            (0., false),
        );

        chevron.pointer_click = Some(true);
        let reopen = middle + crate::motion::CHEVRON_CLOSE;
        assert_eq!(chevron.frame(true, false, false, reopen), (0., true));
        assert_eq!(
            chevron.frame(true, false, false, reopen + crate::motion::CHEVRON_OPEN),
            (PI, false),
        );
    }

    #[test]
    fn sound_disclosure_keyboard_reduce_motion_and_programmatic_open_cut() {
        let now = Instant::now();
        let mut chevron = SoundChevron::new(false);
        assert_eq!(chevron.frame(true, false, false, now), (PI, false));
        chevron.pointer_click = Some(false);
        assert_eq!(chevron.frame(false, false, true, now), (0., false));
        chevron.pointer_click = Some(true);
        assert_eq!(chevron.frame(true, false, false, now), (0., true));
        assert_eq!(chevron.frame(true, true, false, now), (PI, false));
        assert_eq!(chevron.frame(false, true, true, now), (0., false));
        assert_eq!(chevron.frame(false, false, false, now), (0., false));
    }

    #[test]
    fn sound_menu_clock_preserves_mount_phase_and_cuts_keyboard_exits() {
        let now = Instant::now();
        let next = now + Duration::from_millis(30);
        let mut clock = SoundMenuClock::default();
        assert_eq!(clock.frame(None, false, now), None);
        assert_eq!(
            clock.frame(Some(None), false, now),
            Some((false, Some(now)))
        );
        assert_eq!(
            clock.frame(Some(None), false, next),
            Some((false, Some(now)))
        );
        assert_eq!(
            clock.frame(Some(Some(1)), false, next),
            Some((true, Some(next)))
        );
        assert_eq!(clock.frame(Some(Some(1)), true, next), None);
        assert_eq!(clock.frame(Some(Some(1)), false, next), None);
        assert_eq!(clock.frame(Some(None), true, next), Some((false, None)));
        assert_eq!(clock.frame(Some(None), false, next), Some((false, None)));
    }
}
