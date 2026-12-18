//! One short-lived cache per window, shared by Accounts and the active provider tab.
use super::KeelWindow;
use super::tooltip::{Tip, TooltipExt};
use crate::style::{KeelStyled, c, zpx};
use gpui::{Context, div, prelude::*, relative};
use keel_proto::rpc::UsageWindow;
use keel_theme::Tokens;
use std::collections::HashMap;
use std::time::{Duration, Instant};

const TTL: Duration = Duration::from_secs(60);

#[derive(Default)]
pub(super) struct UsageCache {
    entries: HashMap<String, Entry>,
}

struct Entry {
    requested: Instant,
    windows: Vec<UsageWindow>,
    loading: bool,
}

impl UsageCache {
    pub(super) fn invalidate(&mut self, provider: &str) {
        self.entries.remove(provider);
    }
}

fn reset_label(seconds: u64) -> String {
    let minutes = seconds.div_ceil(60);
    match minutes {
        0..=59 => format!("{minutes}m"),
        60..=1439 => format!("{}h {}m", minutes / 60, minutes % 60),
        _ => format!("{}d {}h", minutes / 1440, minutes % 1440 / 60),
    }
}

fn remaining(used: f64) -> String {
    let left = 100. - used;
    if left > 0. && left < 1. {
        "<1% left".into()
    } else {
        format!("{}% left", left.floor() as u8)
    }
}

impl KeelWindow {
    fn refresh_usage_if_needed(&mut self, provider: &str, cx: &mut Context<Self>) {
        if self
            .provider_usage
            .entries
            .get(provider)
            .is_some_and(|e| e.requested.elapsed() < TTL)
        {
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        let requested = Instant::now();
        let provider = provider.to_owned();
        self.provider_usage
            .entries
            .entry(provider.clone())
            .and_modify(|e| {
                e.requested = requested;
                e.loading = true;
            })
            .or_insert(Entry {
                requested,
                windows: Vec::new(),
                loading: true,
            });
        cx.spawn(async move |this, cx| {
            let windows = client
                .call("provider_usage", serde_json::json!({"provider":provider}))
                .await
                .ok()
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default();
            let _ = this.update(cx, |this, cx| {
                // Invalidation on sign-in or disconnect also rejects outstanding replies.
                if let Some(entry) = this.provider_usage.entries.get_mut(&provider)
                    && entry.requested == requested
                {
                    entry.loading = false;
                    entry.windows = windows;
                    cx.notify();
                }
            });
            // A visible menu will ask again on repaint. Closed surfaces do no polling.
            cx.background_executor().timer(TTL).await;
            let _ = this.update(cx, |this, cx| {
                if this
                    .provider_usage
                    .entries
                    .get(&provider)
                    .is_some_and(|e| e.requested == requested)
                {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn usage_panel(
        &mut self,
        provider: &str,
        picker: bool,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Div> {
        if !matches!(provider, "openai" | "acp_factory" | "acp_claude") {
            return None;
        }
        // Keep the last rendered meters during the picker's short exit, but
        // closing a picker must never start a provider request.
        if !picker || self.model_picker_is_open() {
            self.refresh_usage_if_needed(provider, cx);
        }
        let now = crate::timer::now_ms() as u64 / 1000;
        let mut rows = Vec::new();
        let entry = self.provider_usage.entries.get(provider)?;
        let reduced = self.reduced();
        let scope = format!("usage-{provider}-{picker}");
        let meter = || {
            div()
                .flex()
                .flex_col()
                .flex_grow(1.)
                .flex_basis(relative(0.44))
                .min_w(zpx(if picker { 0. } else { 178. }))
                .gap(zpx(if picker { 4. } else { 7. }))
        };
        let heading = || {
            div()
                .flex()
                .items_center()
                .gap(zpx(6.))
                .when(picker, |d| d.t_caption())
                .when(!picker, |d| d.t_small())
                .text_color(c(if picker { t.text_muted } else { t.text }))
        };
        let track = || {
            div()
                .w_full()
                .h(zpx(if picker { 3. } else { 4. }))
                .rounded_full()
        };
        for (index, w) in entry.windows.iter().enumerate() {
            if w.resets_at.is_some_and(|end| end <= now) {
                continue;
            }
            let left = 100. - w.used_percent;
            let color = c(if left < 5. {
                t.danger
            } else if left < 20. {
                t.warning
            } else {
                t.accent
            });
            let reset = w
                .resets_at
                .map(|at| format!("Resets in {}", reset_label(at - now)));
            let label = if picker && provider == "acp_factory" {
                w.label
                    .replace(" · weekly", " wk")
                    .replace(" · monthly", " mo")
                    .replace(" · ", " ")
            } else {
                w.label.clone()
            };
            let value = remaining(w.used_percent);
            let mut tip = format!("{} · {value}", w.label);
            if let Some(label) = &reset {
                tip.push_str(" · ");
                tip.push_str(label);
            }
            rows.push(
                meter()
                    .id(gpui::ElementId::Name(
                        format!("{scope}-meter-{index}").into(),
                    ))
                    .aria_label(tip.clone())
                    .when(picker, |d| {
                        d.keel_tooltip(move |_, cx| cx.new(|_| Tip::new(tip.clone(), t)).into())
                    })
                    .child(
                        heading()
                            .child(div().flex_1().min_w_0().truncate().child(label))
                            .child(
                                div()
                                    .whitespace_nowrap()
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(if left < 20. { color } else { c(t.text) })
                                    .child(value),
                            ),
                    )
                    .child(
                        track().bg(c(t.border)).child(
                            div()
                                .h_full()
                                .w(relative(left as f32 / 100.))
                                .rounded_full()
                                .bg(color),
                        ),
                    )
                    .when(!picker, |d| {
                        d.when_some(reset, |d, label| {
                            d.child(div().t_caption().text_color(c(t.text_muted)).child(label))
                        })
                    })
                    .into_any_element(),
            );
        }
        let loading = rows.is_empty() && entry.loading;
        if loading {
            // Match the two common windows exactly. Warm refreshes keep the live rows.
            for i in 0..2 {
                let phase = i as f32 * 0.1;
                let shimmer = |bar: gpui::Div, part: &str| {
                    crate::motion::shimmer(
                        bar.rounded_full().bg(c(t.border)),
                        gpui::ElementId::Name(format!("{scope}-{i}-{part}").into()),
                        phase,
                        c(t.text_muted).opacity(0.18),
                        reduced,
                    )
                };
                rows.push(
                    meter()
                        .child(
                            heading()
                                .h(zpx(if picker {
                                    crate::style::CAPTION.line
                                } else {
                                    crate::style::SMALL.line
                                }))
                                .child(shimmer(
                                    div().h(zpx(7.)).w(zpx(if i == 0 { 42. } else { 36. })),
                                    "label",
                                ))
                                .child(div().flex_1())
                                .child(shimmer(div().h(zpx(7.)).w(zpx(40.)), "left")),
                        )
                        .child(shimmer(track(), "bar"))
                        .when(!picker, |d| {
                            d.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .h(zpx(crate::style::CAPTION.line))
                                    .child(shimmer(div().h(zpx(7.)).w(zpx(78.)), "reset")),
                            )
                        })
                        .into_any_element(),
                );
            }
        } else if rows.is_empty() {
            return None;
        }
        let body = div()
            .flex()
            .flex_wrap()
            .gap_x(zpx(if picker { 18. } else { 28. }))
            .gap_y(zpx(if picker { 10. } else { 16. }))
            .children(rows);
        let content = if loading {
            body.id(gpui::ElementId::Name(format!("{scope}-loading").into()))
                .role(gpui::Role::Status)
                .aria_label("Loading usage limits")
                .into_any_element()
        } else {
            crate::motion::fade_in(
                body,
                gpui::ElementId::Name(format!("{scope}-loaded").into()),
                reduced,
            )
        };
        let title = match provider {
            "acp_factory" => "Factory usage limits",
            "acp_claude" => "Claude Code usage limits",
            _ => "ChatGPT usage limits",
        };
        Some(
            div()
                .flex_none()
                .flex()
                .flex_col()
                .when(picker, |d| {
                    d.border_b_1()
                        .border_color(c(t.border).opacity(0.65))
                        .px(zpx(10.))
                        .py(zpx(10.))
                })
                .when(!picker, |d| {
                    d.pl(zpx(40.)).pt(zpx(14.)).pb(zpx(8.)).gap(zpx(12.)).child(
                        div()
                            .t_small()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(c(t.text_muted))
                            .child(title),
                    )
                })
                .child(div().id(gpui::ElementId::Name(scope.into())).child(content)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_usage_distinguishes_low_and_exhausted_windows() {
        assert_eq!(remaining(99.2), "<1% left");
        assert_eq!(remaining(100.), "0% left");
        assert_eq!(remaining(0.), "100% left");
        assert_eq!(reset_label(61), "2m");
        assert_eq!(reset_label(8040), "2h 14m");
        assert_eq!(reset_label(172800), "2d 0h");
    }
}
