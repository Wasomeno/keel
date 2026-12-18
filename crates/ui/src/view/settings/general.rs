//! Settings → General: Appearance, Background, and Updates in three compact,
//! scannable cards that fit in a single viewport without scrolling.

use gpui::{ClickEvent, Context, IntoElement, div, prelude::*};
use keel_proto::ThemeChoice;
use keel_theme::Tokens;

use super::super::KeelWindow;
use super::controls::{
    SegmentedGroup, card_group_header, focus_ring, labeled_toggle, setting_row_info, settings_card,
};
use crate::background::{COLUMNS, GRAPHITE, IVORY, MIDNIGHT, SILK, bank_choice};
use crate::icons::Icon;
use crate::style::{KeelStyled, c, r_md, zpx};

impl KeelWindow {
    pub(super) fn render_general_tab(&mut self, t: Tokens, cx: &mut Context<Self>) -> gpui::Div {
        div()
            .flex()
            .flex_col()
            .gap(zpx(24.))
            .child(self.render_appearance_card(t, cx))
            .child(self.render_background_card(t, cx))
            .child(self.render_updates_section(t, cx))
    }

    fn render_appearance_card(&mut self, t: Tokens, cx: &mut Context<Self>) -> gpui::Div {
        let current_theme = self.state.ui_settings.theme;
        let theme_options = [
            ("System", None),
            ("Light", Some(ThemeChoice::Light)),
            ("Dark", Some(ThemeChoice::Dark)),
        ];

        let is_reduced = self.state.effective_reduced_motion(self.os_reduced_motion);

        let rows = vec![
            setting_row_info(
                t,
                "Theme",
                None,
                self.render_segmented_control(
                    SegmentedGroup::labeled("theme", "Theme"),
                    &theme_options,
                    current_theme,
                    58.0,
                    t,
                    cx,
                    |this, choice, _| {
                        this.state.set_theme(choice);
                    },
                )
                .into_any_element(),
            ),
            setting_row_info(
                t,
                "Reduced motion",
                None,
                labeled_toggle(
                    "settings-motion".into(),
                    "Reduced motion",
                    is_reduced,
                    t,
                    cx.listener(|this, _, _, cx| {
                        let cur = this.state.effective_reduced_motion(this.os_reduced_motion);
                        let next = !cur;
                        this.state.set_reduced_motion(Some(next));
                        this.sync_effective_reduced_motion(cx);
                        cx.notify();
                    }),
                )
                .into_any_element(),
            ),
        ];

        div()
            .flex()
            .flex_col()
            .child(card_group_header("Appearance", None, None, t))
            .child(settings_card(rows, t))
    }

    fn render_background_card(&mut self, t: Tokens, cx: &mut Context<Self>) -> gpui::Div {
        let selected = bank_choice(self.state.ui_settings.background.as_deref());
        let dim = self.state.ui_settings.background_dim.unwrap_or(0.);
        let steps = [
            (0.0_f32, "Off"),
            (0.2, "20%"),
            (0.4, "40%"),
            (0.6, "60%"),
            (0.8, "80%"),
        ];
        let nearest = steps
            .iter()
            .min_by(|a, b| (a.0 - dim).abs().total_cmp(&(b.0 - dim).abs()))
            .map(|s| s.0)
            .unwrap_or(0.);

        let choices = [
            ("Auto", None),
            ("Ivory", Some(IVORY)),
            ("Graphite", Some(GRAPHITE)),
            ("Columns", Some(COLUMNS)),
            ("Silk", Some(SILK)),
            ("Midnight", Some(MIDNIGHT)),
        ];
        let picture_row = div().child(
            div()
                .id("chat-background-options")
                .role(gpui::Role::Group)
                .aria_label("New chat background")
                .w_full()
                .flex()
                .gap(zpx(10.))
                .py(zpx(14.))
                .children(choices.into_iter().map(|(label, choice)| {
                    let active = choice == selected;
                    div()
                        .id(gpui::ElementId::Name(
                            format!("chat-background-{label}").into(),
                        ))
                        .role(gpui::Role::Button)
                        .aria_label(if choice.is_none() {
                            "Auto follows your theme"
                        } else {
                            label
                        })
                        .aria_toggled(if active {
                            gpui::Toggled::True
                        } else {
                            gpui::Toggled::False
                        })
                        .focusable()
                        .tab_stop(true)
                        .focus_visible(move |style| style.shadow(focus_ring(t)))
                        .cursor_pointer()
                        .flex_1()
                        .min_w_0()
                        .rounded(r_md())
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(zpx(6.))
                        .t_small()
                        .text_color(c(if active { t.text } else { t.text_muted }))
                        .hover(|style| style.text_color(c(t.text)))
                        .child(background_thumbnail(choice, active, dim, t))
                        .child(label)
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.state.ui_settings.background = choice.map(str::to_owned);
                            this.state.save_settings();
                            cx.notify();
                        }))
                })),
        );

        let dim_row = setting_row_info(
            t,
            "Dim",
            None,
            self.render_segmented_control(
                SegmentedGroup::labeled("dim", "Background dimming"),
                &[
                    ("Off", 0.0_f32),
                    ("20%", 0.2),
                    ("40%", 0.4),
                    ("60%", 0.6),
                    ("80%", 0.8),
                ],
                nearest,
                42.0,
                t,
                cx,
                |this, step, _| {
                    this.state.ui_settings.background_dim = (step > 0.).then_some(step);
                    this.state.save_settings();
                },
            )
            .into_any_element(),
        );

        div()
            .flex()
            .flex_col()
            .child(card_group_header(
                "Background",
                Some("Shown on the new chat screen. Auto follows your theme."),
                None,
                t,
            ))
            .child(settings_card(vec![picture_row, dim_row], t))
    }
}

/// Auto previews the two textures used for light and dark appearance.
fn background_thumbnail(
    choice: Option<&'static str>,
    active: bool,
    dim: f32,
    t: Tokens,
) -> gpui::Div {
    let image = |asset: &'static str| {
        div().flex_1().min_w_0().h_full().overflow_hidden().child(
            gpui::img(asset)
                .size_full()
                .object_fit(gpui::ObjectFit::Cover),
        )
    };
    let preview = div()
        .relative()
        .flex()
        .w_full()
        .aspect_ratio(16. / 9.)
        .overflow_hidden()
        .rounded(r_md());
    let preview = match choice {
        Some(asset) => preview.child(image(asset)),
        None => preview.child(image(IVORY)).child(image(GRAPHITE)),
    };
    preview
        .when(dim > 0., |d| {
            d.child(div().absolute().inset_0().bg(gpui::hsla(0., 0., 0., dim)))
        })
        .child(
            div()
                .absolute()
                .inset_0()
                .rounded(r_md())
                .border_1()
                .when(active, |d| d.border_2())
                .border_color(c(if active { t.accent } else { t.border })),
        )
        .when(active, |d| {
            d.child(
                div()
                    .absolute()
                    .top(zpx(6.))
                    .right(zpx(6.))
                    .size(zpx(18.))
                    .rounded_full()
                    .bg(c(t.accent))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(Icon::Check.el(zpx(12.)).text_color(c(t.text_on_accent))),
            )
        })
}
