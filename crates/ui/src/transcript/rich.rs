//! Native cards shared by standalone transcript rows and dashboard sections.
use super::*;
use crate::motion;
use gpui::{App, Div, FontWeight, RenderOnce};
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration as CardDuration;

// All live reveals share the transcript clock. A virtualized row that scrolls
// back into view, or one loaded from history, must be immediately readable.
fn progress(start: Option<Instant>, now: Instant, delay_ms: u64, duration: CardDuration) -> f32 {
    let Some(start) = start else { return 1. };
    let elapsed = now
        .saturating_duration_since(start)
        .saturating_sub(CardDuration::from_millis(delay_ms));
    if elapsed >= duration {
        return 1.;
    }
    motion::ease_out_strong(elapsed.as_secs_f32() / duration.as_secs_f32())
}

fn live_start(item: &TranscriptRowItem, rc: &RowContext) -> Option<Instant> {
    if rc.reduced || item.leaving.is_some() {
        return None;
    }
    item.enter.or_else(|| match &item.activity_paint {
        Some(ActivityPaint::Card(at)) => Some(*at),
        _ => None,
    })
}

#[cfg(target_os = "macos")]
mod player;
mod records;
pub(super) mod composition;

fn list(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
fn text(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}

pub(super) fn markdown_card(spec: &Value) -> String {
    match text(&spec["component"]) {
        "dashboard" => {
            let mut parts = Vec::new();
            if let Some(title) = spec["title"].as_str().filter(|t| !t.trim().is_empty()) {
                parts.push(format!("### {title}"));
            }
            for section in list(&spec["sections"]) {
                let s = markdown_card(section);
                if !s.is_empty() {
                    parts.push(s);
                }
            }
            parts.join("\n\n")
        }
        _ => composition::markdown_card(spec),
    }
}

pub(super) fn height(s: &Value, width: Pixels) -> Pixels {
    match text(&s["component"]) {
        "composition" => composition::height(&s["root"], width) + zpx(8.),
        "model" => zpx(220.),
        "video" => zpx(245.),
        "statistics" => {
            let n = (f32::from(width) / f32::from(zpx(172.))).floor().max(1.) as usize;
            zpx(10. + list(&s["metrics"]).len().div_ceil(n) as f32 * 80.)
        }
        "table" => records::height(s),
        "dashboard" => list(&s["sections"])
            .iter()
            .take(6)
            .filter(|v| v["component"] != "dashboard")
            .fold(zpx(64.), |h, v| h + height(v, width - zpx(24.)) + zpx(8.)),
        "chart" => zpx(crate::chart::HEIGHT + 100.),
        "tests" => {
            let n = list(&s["failures"]).len();
            zpx(TESTS_SUMMARY_H + if n == 0 { 0. } else { 12. + 22. * n as f32 })
        }
        "steps" => zpx(CHOICE_HEADER_H + CHOICE_ROW_H * list(&s["items"]).len() as f32 + 12.),
        "callout" => zpx(CALLOUT_H + 10.),
        "compare" => {
            let cols = list(&s["columns"]);
            let points = cols
                .iter()
                .map(|c| list(&c["points"]).len())
                .max()
                .unwrap_or(1);
            let has_summary = cols.iter().any(|c| c["summary"].is_string());
            zpx(COMPARE_HEAD_H + if has_summary { 60. } else { 42. } + 26. * points as f32 + 28.)
        }
        _ => zpx(120.),
    }
}

fn frame(t: Tokens) -> Div {
    div()
        .w_full()
        .rounded(crate::style::r_lg())
        .overflow_hidden()
        .border_1()
        .border_color(c(t.border))
        .bg(c(t.floating))
        .text_color(c(t.text))
        .text_size(zpx(12.))
}

pub(super) fn render(item: &TranscriptRowItem, s: &Arc<Value>, rc: &RowContext) -> Div {
    let t = rc.tokens;
    let body = if s["component"] == "composition" {
        composition::render(item, &s["root"], rc)
    } else if s["component"] == "dashboard" {
        let mut stack = frame(t).p_3().flex().flex_col().gap_2().child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .mb_1()
                .text_size(zpx(14.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(
                    Icon::LayoutTemplate
                        .el(zpx(16.))
                        .text_color(c(t.text_muted)),
                )
                .child(div().truncate().child(text(&s["title"]).to_owned())),
        );
        let sections = item.sections.get_or_init(|| {
            list(&s["sections"])
                .iter()
                .take(6)
                .cloned()
                .map(Arc::new)
                .collect()
        });
        for (i, spec) in sections.iter().enumerate() {
            let child = item.with_block(TranscriptBlock::Rich {
                id: format!("{}-section-{i}", item.row_id()),
                spec: spec.clone(),
            });
            let p = progress(live_start(item, rc), rc.now, i as u64 * 16, motion::FAST);
            let section = section_view(&child, spec, rc);
            stack = stack.child(
                section
                    .relative()
                    .top(zpx((1. - p) * 4.))
                    .opacity(0.4 + 0.6 * p),
            );
        }
        stack
    } else {
        section_view(item, s, rc)
    };
    div().w_full().when(rc.dm_gutter.is_none(), |d| d.py_1()).child(body)
}

fn section_view(item: &TranscriptRowItem, s: &Arc<Value>, rc: &RowContext) -> Div {
    let t = rc.tokens;
    match text(&s["component"]) {
        "model" | "video" => div().w_full().child(Media {
            id: format!("media-{}", item.row_id()).into(),
            spec: s.clone(),
            t,
            action: rc.on_action.clone(),
            reduced: rc.reduced,
        }),
        "statistics" => frame(t)
            .flex()
            .flex_wrap()
            .gap_px()
            .bg(c(t.border))
            .children(
                list(&s["metrics"])
                    .iter()
                    .take(8)
                    .enumerate()
                    .map(|(i, m)| {
                        let reveal = progress(
                            live_start(item, rc),
                            rc.now,
                            12 + i as u64 * 6,
                            motion::BASE,
                        );
                        metric(m, t, reveal)
                    }),
            ),
        "table" => div().w_full().child(records::Table {
            key: item.row_id().to_owned(),
            spec: s.clone(),
            reduced: rc.reduced,
            col_w: rc.column_w,
            t,
        }),
        "chart" => crate::chart::Chart::from_spec(s)
            .map(|v| div().w_full().child(render_chart_card(item, &v, &None, rc)))
            .unwrap_or_else(div),
        "tests" => crate::test_run::TestRun::from_spec(s)
            .map(|v| render_tests_card(item, &v, rc))
            .unwrap_or_else(div),
        "steps" => crate::steps::Steps::from_spec(s)
            .map(|v| render_steps(item, &v, rc))
            .unwrap_or_else(div),
        "compare" => crate::compare::from_spec(s)
            .map(|v| render_compare(item, &v, rc))
            .unwrap_or_else(div),
        "callout" => crate::callout::Callout::from_spec(s)
            .map(|v| render_callout(item, &v, rc))
            .unwrap_or_else(div),
        _ => div(),
    }
}

fn metric(m: &Value, t: Tokens, reveal: f32) -> Div {
    let color = c(match text(&m["tone"]) {
        "danger" => t.danger,
        "success" => t.success,
        "accent" => t.accent,
        "warning" => t.warning,
        _ => t.text_muted,
    });
    let icon = match text(&m["icon"]) {
        "trend" => Some(Icon::ChartLine),
        "bars" => Some(Icon::ChartColumn),
        "time" => Some(Icon::Timer),
        "issue" => Some(Icon::Alert),
        "check" => Some(Icon::Check),
        "network" => Some(Icon::Network),
        "views" => Some(Icon::Eye),
        _ => None,
    };
    let points = list(&m["points"])
        .iter()
        .take(64)
        .filter_map(Value::as_f64)
        .collect::<Vec<_>>();
    let bars = m["chart"] == "bar";
    let draw = m["chart"] != "none" && points.len() >= 2;
    div()
        .flex()
        .flex_col()
        .flex_grow(1.)
        .flex_basis(zpx(171.))
        .min_w_0()
        .h(zpx(79.))
        .justify_center()
        .gap_1()
        .px_2()
        .bg(c(t.floating))
        .child(
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .text_color(c(t.text_muted))
                .when_some(icon, |el, i| el.child(i.el(zpx(13.))))
                .child(div().truncate().child(text(&m["label"]).to_owned())),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .tabular_figures()
                        .text_size(zpx(18.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(text(&m["value"]).to_owned()),
                )
                .when_some(m["badge"].as_str(), |el, b| {
                    el.child(
                        div()
                            .flex_shrink_0()
                            .rounded(zpx(5.))
                            .px_1()
                            .py_0p5()
                            .text_size(zpx(11.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(color)
                            .bg(color.opacity(0.11))
                            .child(b.to_owned()),
                    )
                })
                .when(draw, |el| {
                    el.child(
                        div()
                            .ml_auto()
                            .flex_1()
                            .min_w(zpx(18.))
                            .max_w(zpx(68.))
                            .h(zpx(23.))
                            .child(spark(points, color, bars, reveal)),
                    )
                }),
        )
}

fn spark(points: Vec<f64>, color: Hsla, bars: bool, reveal: f32) -> impl IntoElement {
    gpui::canvas(
        |_, _, _| (),
        move |b, _, window, _| {
            let mut lo = points.iter().copied().fold(f64::INFINITY, f64::min);
            let mut hi = points.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            if bars {
                lo = lo.min(0.);
                hi = hi.max(0.);
            }
            let y = |v: f64| {
                b.origin.y
                    + px(2.)
                    + (b.size.height - px(4.))
                        * if hi > lo {
                            ((hi - v) / (hi - lo)) as f32
                        } else {
                            0.5
                        }
            };
            let step = b.size.width / (points.len() - usize::from(!bars)) as f32;
            let mut path = gpui::PathBuilder::stroke(if bars { step * 0.68 } else { px(1.65) });
            for (i, &v) in points.iter().enumerate() {
                let x = b.origin.x + step * (i as f32 + if bars { 0.5 } else { 0. });
                let p = gpui::point(x, y(v));
                if bars {
                    path.move_to(gpui::point(x, y(0.)));
                    path.line_to(p);
                } else if i == 0 {
                    path.move_to(p);
                } else {
                    path.line_to(p);
                }
            }
            if let Ok(p) = path.build() {
                // Clip horizontally, preserving the actual observations and baseline.
                let mut bounds = b;
                bounds.size.width = b.size.width * reveal;
                window.with_content_mask(Some(gpui::ContentMask { bounds }), |w| {
                    w.paint_path(p, color)
                });
            }
        },
    )
    .size_full()
}

#[derive(IntoElement)]
struct Media {
    id: SharedString,
    spec: Arc<Value>,
    action: OnRowAction,
    t: Tokens,
    reduced: bool,
}

impl RenderOnce for Media {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            id,
            spec: s,
            action,
            t,
            reduced,
        } = self;
        let model = s["component"] == "model";
        let hover =
            window.use_keyed_state(SharedString::from(format!("{id}-hover")), cx, |_, _| {
                if model {
                    return crate::hover_fade::Fade::new(false);
                }
                crate::hover_fade::Fade::new_with(false, motion::BASE, motion::FAST, true)
            });
        let (amount, animating) = hover.read(cx).value(Instant::now());
        if animating && !reduced {
            window.request_animation_frame();
        }
        let travel = if reduced || model { 0. } else { amount };

        let path = std::path::PathBuf::from(text(&s["path"]));
        let poster = if model {
            Some(path.clone())
        } else {
            s["poster"].as_str().map(Into::into)
        };
        let title = s["title"]
            .as_str()
            .or_else(|| path.file_name()?.to_str())
            .unwrap_or("Video")
            .to_owned();
        let (w, h) = if model { (212., 212.) } else { (356., 200.) };
        let icon = if model {
            Icon::LayoutTemplate
        } else {
            Icon::Play
        };
        let poster = poster.map(|p| crate::thumbs::source(p, w, h, !model));
        #[cfg(target_os = "macos")]
        let poster = poster.or_else(|| Some(player::poster(path.clone())));
        let preview = div()
            .relative()
            .w_full()
            .h(zpx(h))
            .bg(c(t.code))
            .flex()
            .items_center()
            .justify_center()
            .when_some(poster, |el, p| {
                el.child(
                    gpui::img(p)
                        .size_full()
                        .object_fit(if model {
                            gpui::ObjectFit::Contain
                        } else {
                            gpui::ObjectFit::Cover
                        })
                        .with_fallback(|| Icon::Image.el(zpx(22.)).into_any_element()),
                )
            })
            .when(!model, |el| {
                el.child(
                    div()
                        .absolute()
                        .size(zpx(46. + travel * 4.))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(gpui::rgb(0x101014).opacity(0.73 + amount * 0.15))
                        .text_color(gpui::white())
                        .child(Icon::Play.el(zpx(21.))),
                )
            });
        let label = div()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .h(zpx(34.))
            .text_size(zpx(12.))
            .font_weight(FontWeight::MEDIUM)
            .child(icon.el(zpx(14.)))
            .child(div().flex_1().truncate().child(title.clone()))
            .child(
                div()
                    .relative()
                    .left(zpx(travel))
                    .top(zpx(-travel))
                    .opacity(0.68 + amount * 0.32)
                    .child(Icon::Expand.el(zpx(13.))),
            )
            .when(model, |el| {
                el.absolute()
                    .bottom(zpx(8.))
                    .left_2()
                    .right_2()
                    .rounded(zpx(7.))
                    .bg(c(t.floating).opacity(0.94 + amount * 0.06))
            });
        div().w_full().child(
            frame(t)
                .relative()
                .max_w(zpx(w))
                .id(id)
                .role(gpui::Role::Button)
                .focusable()
                .tab_stop(true)
                .aria_label(if model {
                    format!("Open {title} in 3D canvas")
                } else {
                    format!("Play {title}")
                })
                .cursor_pointer()
                .border_color(c(t.border).blend(c(t.text).opacity(0.22 * amount)))
                .focus_visible(move |el| el.border_color(c(t.focus)))
                .active(move |el| {
                    if model {
                        el.border_color(c(t.focus))
                    } else {
                        el.opacity(0.88)
                    }
                })
                .on_hover(move |over, _, cx| {
                    hover.update(cx, |fade, cx| {
                        if fade.set(*over, Instant::now(), cx.reduce_motion()) {
                            cx.notify();
                        }
                    })
                })
                .child(preview)
                .child(label)
                .on_click(move |_, window, cx| {
                    if model {
                        action(
                            RowAction::OpenModel {
                                poster: path.clone(),
                            },
                            cx,
                        );
                    } else {
                        #[cfg(target_os = "macos")]
                        if !player::open(&path, &title, window) {
                            action(
                                RowAction::MissingVideo {
                                    title: title.clone(),
                                },
                                cx,
                            );
                        }
                        #[cfg(not(target_os = "macos"))]
                        action(
                            RowAction::OpenFile {
                                path: path.display().to_string(),
                            },
                            cx,
                        );
                    }
                }),
        )
    }
}

#[test]
fn rich_cards_live_motion_finishes_with_the_row_and_skips_history() {
    let now = Instant::now();
    assert_eq!(progress(None, now, 16, motion::BASE), 1.);
    assert_eq!(progress(Some(now), now, 16, motion::BASE), 0.);
    let mid = progress(
        Some(now),
        now + CardDuration::from_millis(60),
        16,
        motion::BASE,
    );
    assert!(mid > 0.5 && mid < 1.);
    for (delay, duration) in [(16 * 5, motion::FAST), (12 + 7 * 6, motion::BASE)] {
        assert_eq!(
            progress(Some(now), now + motion::ROW_ENTER, delay, duration),
            1.
        );
    }
}
