//! Presentation only. The transcript projection accepts complete, validated
//! v1 and v2 specs. Containers deliberately have no chrome: headings, verdicts,
//! fact strips, bullet target bars, collapsible disclosures, and unpadded
//! native cards compose one cohesive, scannable answer with one shared
//! provenance footer when evidence is shown.
use super::*;
use gpui::{FontWeight, Role};

const GAP: f32 = 12.;
const HEAD_GAP: f32 = 4.;
const PROVENANCE_GAP: f32 = 8.;
const PROVENANCE_TESTS: &str =
    "Agent-reported data — metrics and test results were not independently verified by Keel.";
const PROVENANCE_DATA: &str =
    "Agent-reported data — Keel did not independently verify these numbers.";

fn children(v: &Value) -> &[Value] {
    list(&v["children"])
}

fn contains_evidence(node: &Value) -> bool {
    match text(&node["kind"]) {
        "card" => matches!(
            text(&node["card"]["component"]),
            "chart" | "table" | "statistics" | "tests" | "compare"
        ),
        "facts" | "target_bar" | "matrix" => true,
        "row" | "stack" | "disclosure" => children(node).iter().any(contains_evidence),
        "tabs" => list(&node["items"])
            .iter()
            .any(|tab| children(tab).iter().any(contains_evidence)),
        _ => false,
    }
}

fn contains_tests(node: &Value) -> bool {
    match text(&node["kind"]) {
        "card" => text(&node["card"]["component"]) == "tests",
        "row" | "stack" | "disclosure" => children(node).iter().any(contains_tests),
        "tabs" => list(&node["items"])
            .iter()
            .any(|tab| children(tab).iter().any(contains_tests)),
        _ => false,
    }
}

fn provenance_line(root: &Value) -> Option<&'static str> {
    if contains_tests(root) {
        Some(PROVENANCE_TESTS)
    } else if contains_evidence(root) {
        Some(PROVENANCE_DATA)
    } else {
        None
    }
}

fn text_style(node: &Value) -> crate::style::TypeStep {
    match text(&node["role"]) {
        "heading" => crate::style::TITLE,
        "caption" => crate::style::SMALL,
        _ => READING,
    }
}

fn tone_color(tone: &str, t: Tokens) -> u32 {
    match tone {
        "pass" | "success" | "met" => t.success,
        "hold" | "danger" | "failed" => t.danger,
        "incomplete" | "warning" | "not_run" => t.warning,
        "info" => t.info,
        "accent" => t.accent,
        _ => t.text_muted,
    }
}

fn format_num(v: f64, unit: &str) -> String {
    let raw = crate::chart::exact(v);
    let u = unit.trim();
    if u.is_empty() {
        raw
    } else if u == "$" {
        format!("${raw}")
    } else if u == "%" {
        format!("{raw}%")
    } else {
        format!("{raw} {u}")
    }
}

// Minimum useful *column* width. Keeps charts, tests, bullet bars, and fact
// strips readable before pairing side by side, and prevents table squishing.
fn min_column(node: &Value) -> f32 {
    match text(&node["kind"]) {
        "row" | "stack" | "disclosure" => children(node).iter().map(min_column).fold(0., f32::max),
        "tabs" => list(&node["items"])
            .iter()
            .flat_map(children)
            .map(min_column)
            .fold(280., f32::max),
        "timeline" => 260.,
        "matrix" => 130. * (list(&node["columns"]).len() + 1).max(2) as f32,
        "card" => match text(&node["card"]["component"]) {
            "table" => 480.,
            "compare" => 160. * list(&node["card"]["columns"]).len().max(2) as f32,
            "chart" => 320.,
            "tests" => 260.,
            _ => 240.,
        },
        "target_bar" => 260.,
        "facts" => 240.,
        _ => 220.,
    }
}

fn fact_cols(n: usize, width: f32) -> usize {
    if n <= 1 {
        1
    } else if n >= 4 && width >= 540. {
        4
    } else if n == 3 && width >= 420. {
        3
    } else if width >= 280. {
        2
    } else {
        1
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Layout {
    across: bool,
    child_w: f32,
}

fn layout(node: &Value, width: f32) -> Layout {
    let width = width.max(1.);
    let nodes = children(node);
    let half = (width - GAP) / 2.;
    let across =
        node["kind"] == "row" && nodes.len() == 2 && nodes.iter().all(|n| half >= min_column(n));
    Layout {
        across,
        child_w: if across { half } else { width },
    }
}

fn stack_gap(prev: &Value, next: &Value) -> f32 {
    if prev["kind"] == "text" && prev["role"] == "heading" && next["kind"] == "text" {
        HEAD_GAP
    } else {
        GAP
    }
}

// Native GPUI lays out actual text and virtualized rows. Only the initial
// height estimate needs a cheap wrap model, in the same zoom-adjusted units
// and using exactly the same row/stack decision as paint.
fn wrapped_lines(value: &str, width: f32, size: f32) -> usize {
    let capacity = (width / (size * 0.54)).floor().max(1.) as usize;
    value
        .split('\n')
        .map(|s| {
            let mut lines: usize = 1;
            let mut used: usize = 0;
            for word in s.split_whitespace() {
                let n = word.chars().count();
                if used > 0 && used + 1 + n > capacity {
                    lines += 1;
                    used = 0;
                }
                used += n + usize::from(used > 0);
                if used > capacity {
                    lines += (used - 1) / capacity;
                    used = (used - 1) % capacity + 1;
                }
            }
            lines
        })
        .sum()
}

fn estimate_node(node: &Value, w: f32) -> f32 {
    match text(&node["kind"]) {
        "row" | "stack" => {
            let nodes = children(node);
            let Layout { across, child_w } = layout(node, w);
            if across {
                nodes
                    .iter()
                    .map(|n| estimate_node(n, child_w))
                    .fold(0., f32::max)
            } else {
                let mut total = 0.;
                for (i, child) in nodes.iter().enumerate() {
                    if i > 0 {
                        total += stack_gap(&nodes[i - 1], child);
                    }
                    total += estimate_node(child, child_w);
                }
                total
            }
        }
        "disclosure" => {
            let head = 38.;
            if node["default_open"] == true {
                let inner: f32 = children(node)
                    .iter()
                    .enumerate()
                    .map(|(i, c)| {
                        estimate_node(c, (w - 24.).max(1.)) + if i > 0 { GAP } else { 0. }
                    })
                    .sum();
                head + 16. + inner
            } else {
                head
            }
        }
        "verdict" => {
            let label = 16.;
            let takeaway = wrapped_lines(text(&node["text"]), w, crate::style::TITLE.size) as f32
                * crate::style::TITLE.line;
            let scope = node["scope"].as_str().map_or(0., |s| {
                4. + wrapped_lines(s, w, crate::style::SMALL.size) as f32 * crate::style::SMALL.line
            });
            label + 4. + takeaway + scope
        }
        "facts" => {
            let items = list(&node["items"]);
            let cols = fact_cols(items.len(), w);
            let cell_w = ((w - 16. * cols.saturating_sub(1) as f32) / cols as f32).max(1.);
            let mut h = 20.;
            for (r, chunk) in items.chunks(cols).enumerate() {
                if r > 0 {
                    h += 10.;
                }
                let row_h = chunk
                    .iter()
                    .map(|f| {
                        let note_lines = f["note"]
                            .as_str()
                            .filter(|s| !s.trim().is_empty())
                            .map_or(0, |s| wrapped_lines(s, cell_w, crate::style::CAPTION.size));
                        36. + note_lines as f32 * crate::style::CAPTION.line
                    })
                    .fold(52., f32::max);
                h += row_h;
            }
            h
        }
        "target_bar" => 56.,
        "timeline" => {
            list(&node["items"])
                .iter()
                .enumerate()
                .map(|(i, item)| {
                    let detail = item["detail"]
                        .as_str()
                        .filter(|s| !s.trim().is_empty())
                        .map_or(0., |s| {
                            2. + wrapped_lines(s, (w - 22.).max(1.), crate::style::SMALL.size)
                                as f32
                                * crate::style::SMALL.line
                        });
                    let title = wrapped_lines(text(&item["title"]), (w - 22.).max(1.), READING.size)
                        as f32
                        * READING.line;
                    16. + title + detail + if i > 0 { 12. } else { 0. }
                })
                .sum()
        }
        "tabs" => {
            let head = 36.;
            let first = list(&node["items"]).first().map_or(0., |tab| {
                children(tab)
                    .iter()
                    .enumerate()
                    .map(|(i, c)| estimate_node(c, w) + if i > 0 { GAP } else { 0. })
                    .sum()
            });
            head + 12. + first
        }
        "matrix" => {
            let cols = list(&node["columns"]);
            let rows = list(&node["rows"]);
            let col_n = cols.len().max(1);
            let stack = matrix_stacks(w, col_n);
            if stack {
                let rows_h: f32 = rows
                    .iter()
                    .map(|r| {
                        let lbl_len = text(&r["label"]).chars().count();
                        let max_cell = list(&r["cells"])
                            .iter()
                            .map(|cell| {
                                text(&cell["value"]).chars().count()
                                    + if text(&cell["note"]).is_empty() { 0 } else { 20 }
                            })
                            .max()
                            .unwrap_or(0);
                        if max_cell > 18 || lbl_len + max_cell > 40 || w < 260. {
                            48.
                        } else {
                            28.
                        }
                    })
                    .sum();
                col_n as f32 * (34. + rows_h)
            } else {
                let (crit_w, col_ws) = matrix_wide_widths(w, cols, rows);
                let rows_h: f32 = rows
                    .iter()
                    .map(|r| {
                        let lbl_lines = wrapped_lines(text(&r["label"]), crit_w, 12.5);
                        let cell_lines = list(&r["cells"])
                            .iter()
                            .enumerate()
                            .map(|(ci, cell)| {
                                let cw = col_ws.get(ci).copied().unwrap_or(100.);
                                let base = wrapped_lines(text(&cell["value"]), cw - 16., 12.5);
                                let note = text(&cell["note"]);
                                base + if note.is_empty() {
                                    0
                                } else {
                                    wrapped_lines(note, cw, 11.)
                                }
                            })
                            .max()
                            .unwrap_or(1);
                        16. + lbl_lines.max(cell_lines) as f32 * 18.
                    })
                    .sum();
                34. + rows_h
            }
        }
        "text" => {
            let step = text_style(node);
            wrapped_lines(text(&node["text"]), w, step.size) as f32 * step.line
        }
        "card" => {
            let s = &node["card"];
            match text(&s["component"]) {
                "tests" => {
                    let n = list(&s["failures"]).len();
                    let shown = n.min(6);
                    let toggle_h = if n > 6 { 28. } else { 0. };
                    TESTS_SUMMARY_H + if n == 0 { 0. } else { 12. + 22. * shown as f32 + toggle_h }
                }
                "chart" => {
                    crate::chart::HEIGHT
                        + 40.
                        + if s["headline"].is_object() { 32. } else { 0. }
                        + if list(&s["series"]).len() > 1 { 30. } else { 6. }
                }
                "compare" => {
                    let cols = list(&s["columns"]);
                    let col_w = (w / cols.len().max(1) as f32 - 42.).max(1.);
                    let has_summary = cols.iter().any(|v| v["summary"].is_string());
                    let longest = cols
                        .iter()
                        .map(|v| {
                            let heading =
                                24. + 18. * wrapped_lines(text(&v["title"]), col_w, 13.5) as f32;
                            let sub = if has_summary {
                                3. + 16. * wrapped_lines(text(&v["summary"]), col_w, 12.) as f32
                            } else {
                                0.
                            };
                            let points = list(&v["points"])
                                .iter()
                                .map(|p| 18. * wrapped_lines(text(p), col_w, 12.5) as f32 + 8.)
                                .sum::<f32>();
                            heading + sub + points
                        })
                        .fold(0., f32::max);
                    COMPARE_HEAD_H + longest + 24.
                }
                _ => f32::from(super::height(s, zpx(w))) / crate::style::zoom(),
            }
        }
        _ => 0.,
    }
}

fn estimate(node: &Value, w: f32) -> f32 {
    let base = estimate_node(node, w);
    match provenance_line(node) {
        Some(note) => {
            base + PROVENANCE_GAP
                + wrapped_lines(note, w, crate::style::SMALL.size) as f32
                    * crate::style::SMALL.line
        }
        None => base,
    }
}

pub(super) fn height(root: &Value, width: Pixels) -> Pixels {
    zpx(estimate(root, f32::from(width) / crate::style::zoom()))
}

fn child_id(parent: &str, index: usize) -> String {
    format!("{parent}/{index}")
}

pub(super) fn render(item: &TranscriptRowItem, root: &Value, rc: &RowContext) -> Div {
    let body = paint(
        item,
        root,
        rc,
        rc.column_w,
        &format!("{}:composition", item.row_id()),
        &mut 0,
    );
    let Some(note) = provenance_line(root) else {
        return body;
    };
    div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(zpx(PROVENANCE_GAP))
        .child(body)
        .child(
            div()
                .w_full()
                .t_small()
                .text_color(c(rc.tokens.text_muted))
                .child(note),
        )
}

fn render_verdict(
    item_path: &str,
    node: &Value,
    order: &mut u64,
    rc: &RowContext,
) -> AnyElement {
    let t = rc.tokens;
    let tone = text(&node["tone"]);
    let dot = tone_color(tone, t);
    let label = text(&node["label"]);
    let takeaway = text(&node["text"]);
    let ix = *order;
    *order += 1;

    div()
        .id(SharedString::from(format!("{item_path}:verdict")))
        .role(Role::Group)
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(zpx(4.))
        .child(
            div()
                .id(SharedString::from(format!("{item_path}:verdict-label")))
                .role(Role::Heading)
                .flex()
                .items_center()
                .gap(zpx(7.))
                .t_small()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(c(t.text))
                .child(div().size(zpx(6.)).flex_none().rounded_full().bg(c(dot)))
                .child(label.to_owned()),
        )
        .child(
            div()
                .w_full()
                .min_w_0()
                .type_step(crate::style::TITLE)
                .text_color(c(t.text))
                .child(selectable(
                    format!("{item_path}:verdict-select"),
                    takeaway,
                    ix,
                    rc,
                    |s| s.into_any_element(),
                    gpui::StyledText::new(takeaway.to_owned()),
                )),
        )
        .when_some(
            node["scope"].as_str().filter(|s| !s.trim().is_empty()),
            |el, scope| {
                el.child(
                    div()
                        .w_full()
                        .t_small()
                        .text_color(c(t.text_muted))
                        .child(scope.to_owned()),
                )
            },
        )
        .into_any_element()
}

fn render_facts(node: &Value, w: f32, t: Tokens) -> Div {
    let items = list(&node["items"]);
    let cols = fact_cols(items.len(), w);
    let mut wrap = div()
        .w_full()
        .min_w_0()
        .py(zpx(10.))
        .border_t_1()
        .border_b_1()
        .border_color(c(t.border))
        .flex()
        .flex_col()
        .gap(zpx(10.));
    for chunk in items.chunks(cols) {
        let mut row = div().w_full().min_w_0().flex().items_start().gap(zpx(16.));
        for fact in chunk {
            let tone = tone_color(text(&fact["tone"]), t);
            let cell = div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(zpx(2.))
                .child(
                    div()
                        .t_caption()
                        .text_color(c(t.text_muted))
                        .truncate()
                        .child(text(&fact["label"]).to_owned()),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_baseline()
                        .gap(zpx(6.))
                        .child(
                            div()
                                .t_body()
                                .font_weight(FontWeight::SEMIBOLD)
                                .tabular_figures()
                                .text_color(c(match text(&fact["tone"]) {
                                    "danger" => t.danger,
                                    "success" => t.success,
                                    "warning" => t.warning,
                                    _ => t.text,
                                }))
                                .child(text(&fact["value"]).to_owned()),
                        )
                        .when_some(
                            fact["delta"].as_str().filter(|s| !s.trim().is_empty()),
                            |el, delta| {
                                el.child(
                                    div()
                                        .px(zpx(5.))
                                        .py(zpx(1.))
                                        .rounded(crate::style::r_sm())
                                        .bg(c(tone).opacity(0.12))
                                        .text_color(c(tone))
                                        .t_caption()
                                        .tabular_figures()
                                        .font_weight(FontWeight::MEDIUM)
                                        .child(delta.to_owned()),
                                )
                            },
                        ),
                )
                .when_some(
                    fact["note"].as_str().filter(|s| !s.trim().is_empty()),
                    |el, note| {
                        el.child(
                            div()
                                .t_caption()
                                .text_color(c(t.text_faint))
                                .child(note.to_owned()),
                        )
                    },
                );
            row = row.child(cell);
        }
        for _ in chunk.len()..cols {
            row = row.child(div().flex_1().min_w_0());
        }
        wrap = wrap.child(row);
    }
    wrap
}

fn render_target_bar(item: &TranscriptRowItem, node: &Value, rc: &RowContext) -> Div {
    let t = rc.tokens;
    let label = text(&node["label"]);
    let unit = text(&node["unit"]);
    let value = node["value"].as_f64().unwrap_or(0.0).max(0.0);
    let target = node["target"].as_f64().unwrap_or(1.0).max(0.001);
    let baseline = node["baseline"].as_f64().filter(|n| n.is_finite() && *n >= 0.0);
    let natural_max = value.max(target).max(baseline.unwrap_or(0.0));
    let scale_max = node["max"]
        .as_f64()
        .filter(|n| n.is_finite() && *n >= natural_max && *n > 0.0)
        .unwrap_or_else(|| (natural_max * 1.12).max(1.0));

    let status = node["status"].as_str();
    let bar_color = match status {
        Some("met") => t.success,
        Some("failed") => t.danger,
        Some("not_run") => t.warning,
        _ => t.text,
    };
    let status_pill = status.map(|st| {
        let (icon, col, word) = match st {
            "met" => (Some(Icon::Check), t.success, "Met"),
            "failed" => (Some(Icon::Alert), t.danger, "Failed"),
            "not_run" => (Some(Icon::Minus), t.warning, "Not run"),
            _ => (None, t.text_muted, "Unknown"),
        };
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(zpx(4.))
            .px(zpx(6.))
            .h(zpx(19.))
            .rounded_full()
            .bg(c(col).opacity(0.12))
            .text_color(c(col))
            .t_caption()
            .font_weight(FontWeight::MEDIUM)
            .when_some(icon, |el, ic| el.child(ic.el(zpx(10.))))
            .child(word)
    });

    let reveal = super::progress(super::live_start(item, rc), rc.now, 0, motion::BASE);
    let val_frac = ((value / scale_max) as f32).clamp(0.0, 1.0) * reveal;
    let target_frac = ((target / scale_max) as f32).clamp(0.0, 1.0);
    let baseline_frac = baseline.map(|b| ((b / scale_max) as f32).clamp(0.0, 1.0));
    let dir_suffix = match node["direction"].as_str() {
        Some("lower_is_better") => " max",
        Some("higher_is_better") => " min",
        _ => "",
    };

    let track = div()
        .relative()
        .w_full()
        .h(zpx(14.))
        .flex()
        .items_center()
        .child(
            div()
                .w_full()
                .h(zpx(8.))
                .rounded_full()
                .bg(c(t.border))
                .overflow_hidden()
                .child(
                    div()
                        .h_full()
                        .w(relative(val_frac))
                        .rounded_full()
                        .bg(c(bar_color).opacity(if status == Some("not_run") {
                            0.45
                        } else {
                            0.9
                        })),
                ),
        )
        .when_some(baseline_frac, |el, bf| {
            let tick = div()
                .absolute()
                .top(zpx(1.))
                .w(zpx(1.5))
                .h(zpx(12.))
                .rounded_full()
                .bg(c(t.text_muted));
            el.child(if bf >= 0.99 {
                tick.right_0()
            } else {
                tick.left(relative(bf)).ml(zpx(-0.75))
            })
        })
        .child({
            // Outer surface halo wrapping a solid 2px tick so GPUI's border box
            // never collapses the inner fill (fixes invisible white tick in light mode).
            let tick = div()
                .absolute()
                .top_0()
                .w(zpx(4.))
                .h(zpx(14.))
                .rounded_full()
                .bg(c(t.surface))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .w(zpx(2.))
                        .h(zpx(14.))
                        .rounded_full()
                        .bg(c(t.text)),
                );
            if target_frac >= 0.99 {
                tick.right_0()
            } else {
                tick.left(relative(target_frac)).ml(zpx(-2.))
            }
        });
    // Axis endpoints on the edges, plus a value-sorted swatch-keyed legend in
    // the middle so Baseline and Target labels can never contradict tick positions.
    let mut legend_items: Vec<(f64, bool, String)> = vec![(
        target,
        true,
        format!("Target {}{dir_suffix}", format_num(target, unit)),
    )];
    if let Some(b) = baseline {
        let bl = node["baseline_label"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Baseline");
        legend_items.push((b, false, format!("{bl} {}", format_num(b, unit))));
    }
    legend_items.sort_by(|a, b| a.0.total_cmp(&b.0));

    let mut legend = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(zpx(12.));
    for (_, is_target, text_label) in legend_items {
        legend = legend.child(
            div()
                .flex()
                .items_center()
                .gap(zpx(4.))
                .child(
                    div()
                        .w(zpx(if is_target { 2. } else { 1.5 }))
                        .h(zpx(9.))
                        .rounded_full()
                        .bg(c(if is_target { t.text } else { t.text_muted })),
                )
                .child(text_label),
        );
    }

    let anchors = div()
        .w_full()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(zpx(8.))
        .t_caption()
        .tabular_figures()
        .text_color(c(t.text_faint))
        .child("0")
        .child(legend)
        .child(format_num(scale_max, unit));

    div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(zpx(5.))
        .child(
            div()
                .w_full()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(zpx(8.))
                .child(
                    div()
                        .t_body()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(c(t.text))
                        .child(label.to_owned()),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(zpx(8.))
                        .child(
                            div()
                                .t_body()
                                .font_weight(FontWeight::SEMIBOLD)
                                .tabular_figures()
                                .text_color(c(t.text))
                                .child(format_num(value, unit)),
                        )
                        .when_some(
                            node["delta"].as_str().filter(|s| !s.trim().is_empty()),
                            |el, delta| {
                                el.child(
                                    div()
                                        .t_caption()
                                        .tabular_figures()
                                        .text_color(c(t.text_muted))
                                        .child(delta.to_owned()),
                                )
                            },
                        )
                        .children(status_pill),
                ),
        )
        .child(track)
        .child(anchors)
}

#[derive(IntoElement)]
struct Disclosure {
    key: String,
    title: String,
    badge: Option<String>,
    default_open: bool,
    children_nodes: Vec<Value>,
    item: TranscriptRowItem,
    rc_tokens: Tokens,
    rc_reduced: bool,
    rc_width: f32,
    rc_order: u64,
    rc_base: RowContext,
}

struct DisclosureState {
    open: bool,
    toggled_at: Option<Instant>,
}

impl RenderOnce for Disclosure {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state(
            SharedString::from(format!("comp-disc-{}", self.key)),
            cx,
            |_, _| DisclosureState {
                open: self.default_open,
                toggled_at: None,
            },
        );
        let snap = state.read(cx);
        let open = snap.open;
        let t = self.rc_tokens;
        let dur = if open {
            motion::CHEVRON_OPEN
        } else {
            motion::CHEVRON_CLOSE
        };
        let progress = match snap.toggled_at {
            Some(at) if !self.rc_reduced => {
                let elapsed = Instant::now().saturating_duration_since(at);
                if elapsed >= dur {
                    1.0
                } else {
                    window.request_animation_frame();
                    motion::ease_out_strong(elapsed.as_secs_f32() / dur.as_secs_f32())
                }
            }
            _ => 1.0,
        };
        let angle = if open {
            (progress - 1.0) * std::f32::consts::FRAC_PI_2
        } else {
            -progress * std::f32::consts::FRAC_PI_2
        };

        let toggle_click = state.clone();
        let toggle_key = state.clone();
        let header = div()
            .id(SharedString::from(format!("{}:toggle", self.key)))
            .role(Role::Button)
            .focusable()
            .tab_stop(true)
            .aria_label(format!(
                "{} ({})",
                self.title,
                if open { "collapse" } else { "expand" }
            ))
            .w_full()
            .min_h(zpx(36.))
            .px(zpx(12.))
            .py(zpx(8.))
            .flex()
            .items_center()
            .gap(zpx(8.))
            .cursor_pointer()
            .hover_fade(c(t.hover), Some(c(t.selected)))
            .focus_visible(move |el| el.bg(c(t.selected)))
            .active(|el| el.opacity(crate::style::PRESS_OPACITY))
            .on_click(move |_, _, cx| {
                toggle_click.update(cx, |s, cx| {
                    s.open = !s.open;
                    s.toggled_at = Some(Instant::now());
                    cx.notify();
                });
            })
            .on_key_down(move |ev, _, cx| {
                if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                    toggle_key.update(cx, |s, cx| {
                        s.open = !s.open;
                        s.toggled_at = Some(Instant::now());
                        cx.notify();
                    });
                    cx.stop_propagation();
                }
            })
            .child(
                div().flex_none().text_color(c(t.text_muted)).child(
                    Icon::ChevronDown
                        .el(zpx(13.))
                        .with_transformation(gpui::Transformation::rotate(gpui::radians(angle))),
                ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .t_body()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c(t.text))
                    .truncate()
                    .child(self.title),
            )
            .when_some(self.badge, |el, badge| {
                el.child(
                    div()
                        .flex_none()
                        .t_caption()
                        .tabular_figures()
                        .text_color(c(t.text_muted))
                        .child(badge),
                )
            });

        let mut card = div()
            .w_full()
            .min_w_0()
            .rounded(crate::style::r_md())
            .border_1()
            .border_color(c(t.border))
            .overflow_hidden()
            .child(header);
        if open {
            let mut body = div()
                .w_full()
                .min_w_0()
                .px(zpx(12.))
                .py(zpx(10.))
                .border_t_1()
                .border_color(c(t.border))
                .flex()
                .flex_col()
                .gap(zpx(GAP));
            let mut order = self.rc_order;
            let inner_w = (self.rc_width - 24.).max(1.);
            for (i, child) in self.children_nodes.iter().enumerate() {
                let id = child_id(&self.key, i);
                body = body.child(paint(&self.item, child, &self.rc_base, inner_w, &id, &mut order));
            }
            card = card.child(body);
        }
        card
    }
}

fn paint(
    item: &TranscriptRowItem,
    node: &Value,
    rc: &RowContext,
    w: f32,
    path: &str,
    order: &mut u64,
) -> Div {
    let t = rc.tokens;
    match text(&node["kind"]) {
        "row" | "stack" => {
            let nodes = children(node);
            let Layout { across, child_w } = layout(node, w);
            if across {
                let mut group = div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap(zpx(GAP));
                for (i, child) in nodes.iter().enumerate() {
                    let id = child_id(path, i);
                    let inner = paint(item, child, rc, child_w, &id, order);
                    group = group.child(
                        div()
                            .id(SharedString::from(id))
                            .min_w_0()
                            .flex_1()
                            .child(inner),
                    );
                }
                group
            } else {
                let mut group = div().w_full().min_w_0().flex().flex_col();
                for (i, child) in nodes.iter().enumerate() {
                    let id = child_id(path, i);
                    let inner = paint(item, child, rc, child_w, &id, order);
                    let mut slot = div().id(SharedString::from(id)).min_w_0().w_full();
                    if i > 0 {
                        slot = slot.mt(zpx(stack_gap(&nodes[i - 1], child)));
                    }
                    group = group.child(slot.child(inner));
                }
                group
            }
        }
        "verdict" => div()
            .w_full()
            .min_w_0()
            .child(render_verdict(path, node, order, rc)),
        "facts" => render_facts(node, w, t),
        "target_bar" => render_target_bar(item, node, rc),
        "disclosure" => {
            let start_order = *order;
            *order += 8;
            div().w_full().min_w_0().child(Disclosure {
                key: path.to_owned(),
                title: text(&node["title"]).to_owned(),
                badge: node["badge"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
                default_open: node["default_open"] == true,
                children_nodes: children(node).to_vec(),
                item: item.clone(),
                rc_tokens: rc.tokens,
                rc_reduced: rc.reduced,
                rc_width: w,
                rc_order: start_order,
                rc_base: rc.clone(),
            })
        }
        "timeline" => render_timeline(node, t),
        "matrix" => render_matrix(node, w, t),
        "tabs" => {
            let start_order = *order;
            *order += 16;
            div().w_full().min_w_0().child(Tabs {
                key: path.to_owned(),
                tabs: list(&node["items"]).to_vec(),
                item: item.clone(),
                rc_tokens: rc.tokens,
                rc_reduced: rc.reduced,
                rc_width: w,
                rc_order: start_order,
                rc_base: rc.clone(),
            })
        }
        "text" => {
            let label = text(&node["text"]);
            let ix = *order;
            *order += 1;
            let is_heading = node["role"] == "heading";
            let typed = div()
                .id(SharedString::from(format!("{path}:text")))
                .w_full()
                .min_w_0()
                .type_step(text_style(node))
                .when(is_heading, |el| el.role(Role::Heading))
                .text_color(c(if node["role"] == "caption" {
                    t.text_muted
                } else {
                    t.text
                }));
            div().w_full().child(typed.child(selectable(
                format!("{path}:select"),
                label,
                ix,
                rc,
                |s| s.into_any_element(),
                gpui::StyledText::new(label.to_owned()),
            )))
        }
        "card" => {
            let s = &node["card"];
            if !matches!(
                text(&s["component"]),
                "chart" | "table" | "statistics" | "tests" | "compare"
            ) {
                return div();
            }
            let spec = Arc::new(s.clone());
            let leaf = TranscriptRowItem {
                block: TranscriptBlock::Rich {
                    id: path.to_owned(),
                    spec: spec.clone(),
                },
                ..item.clone()
            };
            super::section_view(&leaf, &spec, rc)
        }
        _ => div(),
    }
}

fn matrix_stacks(w: f32, cols: usize) -> bool {
    w < match cols {
        0..=2 => 340.,
        3 => 460.,
        _ => 540.,
    }
}

fn matrix_wide_widths(w: f32, cols: &[Value], rows: &[Value]) -> (f32, Vec<f32>) {
    let col_n = cols.len().max(1);
    let crit_w = (w * match col_n {
        1..=2 => 0.34,
        3 => 0.28,
        _ => 0.24,
    })
    .clamp(120., 210.);
    let gap = 10.;
    let avail = (w - crit_w - gap * col_n as f32).max(col_n as f32 * 80.);
    let weights: Vec<f32> = cols
        .iter()
        .enumerate()
        .map(|(ci, col)| {
            let head_len = text(&col["label"]).chars().count()
                + if col["recommended"] == true { 3 } else { 0 };
            let cell_max = rows
                .iter()
                .filter_map(|r| list(&r["cells"]).get(ci))
                .map(|cell| {
                    text(&cell["value"]).chars().count()
                        + if cell["status"].as_str().is_some_and(|s| s != "context") {
                            3
                        } else {
                            0
                        }
                })
                .max()
                .unwrap_or(0);
            head_len.max(cell_max).clamp(10, 32) as f32
        })
        .collect();
    let total: f32 = weights.iter().sum::<f32>().max(1.);
    let col_ws = weights.into_iter().map(|wt| avail * (wt / total)).collect();
    (crit_w, col_ws)
}

fn render_matrix(node: &Value, w: f32, t: Tokens) -> Div {
    let cols = list(&node["columns"]);
    let rows = list(&node["rows"]);
    let stack = matrix_stacks(w, cols.len());
    let status_ui = |st: Option<&str>| -> (Option<Icon>, u32) {
        match st {
            Some("met") => (Some(Icon::Check), t.success),
            Some("failed") => (Some(Icon::Alert), t.danger),
            Some("not_run") => (Some(Icon::Minus), t.warning),
            Some("unknown") => (Some(Icon::Info), t.text_muted),
            _ => (None, t.text_muted),
        }
    };

    if stack {
        let mut out = div().w_full().min_w_0().flex().flex_col().gap(zpx(10.));
        for (ci, col) in cols.iter().enumerate() {
            let rec = col["recommended"] == true;
            let mut card = div()
                .w_full()
                .min_w_0()
                .border_t_1()
                .border_color(c(t.border))
                .pt(zpx(8.))
                .flex()
                .flex_col()
                .gap(zpx(4.))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(zpx(6.))
                        .child(
                            div()
                                .t_body()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c(t.text))
                                .child(text(&col["label"]).to_owned()),
                        )
                        .when(rec, |el| {
                            el.child(
                                div()
                                    .t_caption()
                                    .font_weight(FontWeight::MEDIUM)
                                    .px(zpx(6.))
                                    .h(zpx(18.))
                                    .flex()
                                    .items_center()
                                    .rounded_full()
                                    .bg(c(t.accent).opacity(0.14))
                                    .text_color(c(t.accent))
                                    .child("Recommended"),
                            )
                        }),
                );
            for row in rows {
                let Some(cell) = list(&row["cells"]).get(ci) else {
                    continue;
                };
                let (icon, col_hex) = status_ui(cell["status"].as_str());
                let is_ctx = row["role"] == "context" || cell["status"] == "context";
                let row_label = text(&row["label"]);
                let val = text(&cell["value"]);
                let note = cell["note"].as_str().filter(|s| !s.trim().is_empty());
                let stack_row = val.chars().count() > 18
                    || row_label.chars().count() + val.chars().count() > 40
                    || note.is_some()
                    || w < 260.;
                let value_el = div()
                    .max_w_full()
                    .min_w_0()
                    .flex()
                    .items_start()
                    .when(!stack_row, |el| el.justify_end())
                    .gap(zpx(4.))
                    .tabular_figures()
                    .font_weight(if is_ctx {
                        FontWeight::NORMAL
                    } else {
                        FontWeight::MEDIUM
                    })
                    .text_color(c(if is_ctx { t.text_muted } else { col_hex }))
                    .when_some(icon, |el, ic| {
                        el.child(div().flex_none().pt(zpx(2.)).child(ic.el(zpx(11.))))
                    })
                    .child(
                        div()
                            .min_w_0()
                            .flex_shrink(1.)
                            .when(!stack_row, |el| el.text_right())
                            .child(val.to_owned()),
                    );
                card = card.child(if stack_row {
                    div()
                        .w_full()
                        .min_w_0()
                        .py(zpx(3.))
                        .flex()
                        .flex_col()
                        .gap(zpx(2.))
                        .t_small()
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .text_color(c(if is_ctx { t.text_faint } else { t.text_muted }))
                                .child(row_label.to_owned()),
                        )
                        .child(value_el)
                        .when_some(note, |el, note| {
                            el.child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .t_caption()
                                    .text_color(c(t.text_faint))
                                    .child(note.to_owned()),
                            )
                        })
                } else {
                    div()
                        .w_full()
                        .min_w_0()
                        .py(zpx(3.))
                        .flex()
                        .items_start()
                        .justify_between()
                        .gap(zpx(8.))
                        .t_small()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_color(c(if is_ctx { t.text_faint } else { t.text_muted }))
                                .child(row_label.to_owned()),
                        )
                        .child(div().flex_none().child(value_el))
                });
            }
            out = out.child(card);
        }
        return out;
    }

    let (crit_w, col_ws) = matrix_wide_widths(w, cols, rows);
    let mut table = div()
        .w_full()
        .min_w_0()
        .border_t_1()
        .border_b_1()
        .border_color(c(t.border))
        .flex()
        .flex_col();
    let mut head = div()
        .w_full()
        .min_w_0()
        .py(zpx(7.))
        .flex()
        .items_center()
        .gap(zpx(10.))
        .t_caption()
        .font_weight(FontWeight::MEDIUM)
        .text_color(c(t.text_muted))
        .child(div().flex_none().w(zpx(crit_w)).min_w_0().child("Criterion"));
    for (ci, col) in cols.iter().enumerate() {
        let rec = col["recommended"] == true;
        let cw = col_ws.get(ci).copied().unwrap_or(100.);
        head = head.child(
            div()
                .flex_none()
                .w(zpx(cw))
                .min_w_0()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_end()
                .gap(zpx(5.))
                .text_color(c(if rec { t.text } else { t.text_muted }))
                .child(text(&col["label"]).to_owned())
                .when(rec, |el| {
                    el.child(
                        div()
                            .size(zpx(6.))
                            .rounded_full()
                            .bg(c(t.accent)),
                    )
                }),
        );
    }
    table = table.child(head);
    for row in rows {
        let is_ctx_row = row["role"] == "context";
        let mut line = div()
            .w_full()
            .min_w_0()
            .py(zpx(7.))
            .border_t_1()
            .border_color(c(t.border).opacity(0.6))
            .flex()
            .items_start()
            .gap(zpx(10.))
            .t_small()
            .child(
                div()
                    .flex_none()
                    .w(zpx(crit_w))
                    .min_w_0()
                    .text_color(c(if is_ctx_row {
                        t.text_faint
                    } else {
                        t.text
                    }))
                    .child(text(&row["label"]).to_owned()),
            );
        for (ci, cell) in list(&row["cells"]).iter().enumerate() {
            let (icon, col_hex) = status_ui(cell["status"].as_str());
            let is_ctx = is_ctx_row || cell["status"] == "context";
            let cw = col_ws.get(ci).copied().unwrap_or(100.);
            line = line.child(
                div()
                    .flex_none()
                    .w(zpx(cw))
                    .min_w_0()
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .items_end()
                    .gap(zpx(1.))
                    .child(
                        div()
                            .max_w_full()
                            .min_w_0()
                            .flex()
                            .items_start()
                            .justify_end()
                            .gap(zpx(4.))
                            .tabular_figures()
                            .font_weight(if is_ctx {
                                FontWeight::NORMAL
                            } else {
                                FontWeight::MEDIUM
                            })
                            .text_color(c(if is_ctx { t.text_muted } else { col_hex }))
                            .when_some(icon, |el, ic| {
                                el.child(div().flex_none().pt(zpx(2.)).child(ic.el(zpx(11.))))
                            })
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_shrink(1.)
                                    .text_right()
                                    .child(text(&cell["value"]).to_owned()),
                            ),
                    )
                    .when_some(
                        cell["note"].as_str().filter(|s| !s.trim().is_empty()),
                        |el, note| {
                            el.child(
                                div()
                                    .max_w_full()
                                    .min_w_0()
                                    .text_right()
                                    .t_caption()
                                    .text_color(c(t.text_faint))
                                    .child(note.to_owned()),
                            )
                        },
                    ),
            );
        }
        table = table.child(line);
    }
    table
}

fn render_timeline(node: &Value, t: Tokens) -> Div {
    let items = list(&node["items"]);
    let mut wrap = div().w_full().min_w_0().flex().flex_col();
    for (ix, entry) in items.iter().enumerate() {
        let is_last = ix + 1 == items.len();
        let dot_col = tone_color(text(&entry["tone"]), t);
        let spine = div()
            .flex_none()
            .w(zpx(14.))
            .flex()
            .flex_col()
            .items_center()
            .child(
                div()
                    .mt(zpx(4.))
                    .size(zpx(8.))
                    .flex_none()
                    .rounded_full()
                    .bg(c(dot_col)),
            )
            .when(!is_last, |el| {
                el.child(
                    div()
                        .flex_1()
                        .w(px(1.))
                        .mt(zpx(3.))
                        .bg(c(t.border)),
                )
            });
        let content = div()
            .flex_1()
            .min_w_0()
            .when(!is_last, |el| el.pb(zpx(12.)))
            .flex()
            .flex_col()
            .gap(zpx(2.))
            .child(
                div()
                    .t_caption()
                    .tabular_figures()
                    .text_color(c(t.text_muted))
                    .child(text(&entry["label"]).to_owned()),
            )
            .child(
                div()
                    .t_body()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c(t.text))
                    .child(text(&entry["title"]).to_owned()),
            )
            .when_some(
                entry["detail"].as_str().filter(|s| !s.trim().is_empty()),
                |el, detail| {
                    el.child(
                        div()
                            .t_small()
                            .text_color(c(t.text_muted))
                            .child(detail.to_owned()),
                    )
                },
            );
        wrap = wrap.child(div().w_full().min_w_0().flex().gap(zpx(10.)).child(spine).child(content));
    }
    wrap
}

#[derive(IntoElement)]
struct Tabs {
    key: String,
    tabs: Vec<Value>,
    item: TranscriptRowItem,
    rc_tokens: Tokens,
    rc_reduced: bool,
    rc_width: f32,
    rc_order: u64,
    rc_base: RowContext,
}

struct TabsState {
    active: usize,
    switched_at: Option<Instant>,
    keyboard: bool,
}

impl RenderOnce for Tabs {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let count = self.tabs.len();
        if count == 0 {
            return div();
        }
        let state = window.use_keyed_state(
            SharedString::from(format!("comp-tabs-{}", self.key)),
            cx,
            |_, _| TabsState {
                active: 0,
                switched_at: None,
                keyboard: false,
            },
        );
        let snap = state.read(cx);
        let active = snap.active.min(count - 1);
        let t = self.rc_tokens;
        let reveal = match snap.switched_at {
            Some(at) if !self.rc_reduced && !snap.keyboard => {
                let elapsed = Instant::now().saturating_duration_since(at);
                if elapsed >= motion::BASE {
                    1.0
                } else {
                    window.request_animation_frame();
                    motion::ease_out_strong(elapsed.as_secs_f32() / motion::BASE.as_secs_f32())
                }
            }
            _ => 1.0,
        };

        let mut bar = div()
            .id(SharedString::from(format!("{}:tablist", self.key)))
            .role(Role::TabList)
            .w_full()
            .min_w_0()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(zpx(14.))
            .border_b_1()
            .border_color(c(t.border));
        for (ix, tab) in self.tabs.iter().enumerate() {
            let selected = ix == active;
            let click_state = state.clone();
            let key_state = state.clone();
            let badge = tab["badge"].as_str().filter(|s| !s.trim().is_empty());
            let btn = div()
                .id(SharedString::from(format!("{}:tab-{ix}", self.key)))
                .role(Role::Tab)
                .focusable()
                .tab_stop(true)
                .aria_selected(selected)
                .relative()
                .pb(zpx(7.))
                .pt(zpx(2.))
                .flex()
                .items_center()
                .gap(zpx(6.))
                .cursor_pointer()
                .text_size(zpx(12.5))
                .font_weight(if selected {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(c(if selected { t.text } else { t.text_muted }))
                .hover(|s| s.text_color(c(t.text)))
                .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                .on_click(move |_, _, cx| {
                    click_state.update(cx, |s, cx| {
                        if s.active != ix {
                            s.active = ix;
                            s.switched_at = Some(Instant::now());
                            s.keyboard = false;
                            cx.notify();
                        }
                    });
                })
                .on_key_down(move |ev, _, cx| {
                    let next = match ev.keystroke.key.as_str() {
                        "right" | "arrowright" => Some((ix + 1) % count),
                        "left" | "arrowleft" => Some((ix + count - 1) % count),
                        "enter" | "space" => Some(ix),
                        _ => None,
                    };
                    if let Some(target) = next {
                        key_state.update(cx, |s, cx| {
                            s.active = target;
                            s.switched_at = Some(Instant::now());
                            s.keyboard = true;
                            cx.notify();
                        });
                        cx.stop_propagation();
                    }
                })
                .child(text(&tab["label"]).to_owned())
                .when_some(badge, |el, b| {
                    el.child(
                        div()
                            .t_caption()
                            .tabular_figures()
                            .px(zpx(5.))
                            .py(zpx(0.5))
                            .rounded(crate::style::r_sm())
                            .bg(c(t.surface).opacity(0.9))
                            .text_color(c(t.text_muted))
                            .child(b.to_owned()),
                    )
                })
                .when(selected, |el| {
                    el.child(
                        div()
                            .absolute()
                            .bottom_0()
                            .left_0()
                            .w(relative(reveal))
                            .h(px(2.))
                            .rounded_full()
                            .bg(c(t.text)),
                    )
                });
            bar = bar.child(btn);
        }

        let mut panel = div()
            .id(SharedString::from(format!("{}:tabpanel-{active}", self.key)))
            .role(Role::TabPanel)
            .w_full()
            .min_w_0()
            .pt(zpx(12.))
            .opacity(if reveal < 1.0 { 0.35 + 0.65 * reveal } else { 1.0 })
            .flex()
            .flex_col()
            .gap(zpx(GAP));
        let mut order = self.rc_order;
        for (ci, child) in children(&self.tabs[active]).iter().enumerate() {
            let id = format!("{}/t{active}/{ci}", self.key);
            panel = panel.child(paint(
                &self.item,
                child,
                &self.rc_base,
                self.rc_width,
                &id,
                &mut order,
            ));
        }

        div().w_full().min_w_0().flex().flex_col().child(bar).child(panel)
    }
}

pub(super) fn markdown_card(s: &Value) -> String {
    match text(&s["component"]) {
        "chart" => crate::chart::Chart::from_spec(s)
            .map(|c| c.to_markdown())
            .unwrap_or_default(),
        "tests" => crate::test_run::TestRun::from_spec(s)
            .map(|run| {
                let mut out = if run.not_run > 0 {
                    format!(
                        "Tests (agent-reported): {} passed, {} failed, {} skipped, {} not run.",
                        run.passed, run.failed, run.skipped, run.not_run
                    )
                } else {
                    format!(
                        "Tests (agent-reported): {} passed, {} failed, {} skipped.",
                        run.passed, run.failed, run.skipped
                    )
                };
                for failure in &run.failures {
                    out.push_str(&format!("\n- {failure}"));
                }
                out
            })
            .unwrap_or_default(),
        "statistics" => list(&s["metrics"])
            .iter()
            .map(|m| {
                let mut line = format!("- {}: {}", text(&m["label"]), text(&m["value"]));
                if let Some(badge) = m["badge"].as_str() {
                    line.push_str(&format!(" ({badge})"));
                }
                line
            })
            .collect::<Vec<_>>()
            .join("\n"),
        "compare" => list(&s["columns"])
            .iter()
            .map(|v| {
                let mut lines = vec![format!(
                    "**{}**{}",
                    text(&v["title"]),
                    if v["recommended"] == true {
                        " (recommended)"
                    } else {
                        ""
                    }
                )];
                if let Some(summary) = v["summary"].as_str() {
                    lines.push(summary.to_owned());
                }
                lines.extend(list(&v["points"]).iter().map(|p| format!("- {}", text(p))));
                lines.join("\n")
            })
            .collect::<Vec<_>>()
            .join("\n\n"),
        "table" => {
            let row = |cells: &[Value]| {
                format!(
                    "| {} |",
                    cells
                        .iter()
                        .map(|v| {
                            let cell = match v {
                                Value::String(s) => s.clone(),
                                Value::Null => "—".to_string(),
                                _ => v.to_string(),
                            };
                            cell.replace('|', "\\|").replace(['\n', '\r'], " ")
                        })
                        .collect::<Vec<_>>()
                        .join(" | ")
                )
            };
            let cols = list(&s["columns"]);
            let mut lines = vec![row(cols), format!("|{}", " --- |".repeat(cols.len()))];
            lines.extend(list(&s["rows"]).iter().map(|r| row(list(r))));
            lines.join("\n")
        }
        _ => String::new(),
    }
}

fn markdown_node(node: &Value) -> String {
    match text(&node["kind"]) {
        "row" | "stack" => children(node)
            .iter()
            .map(markdown_node)
            .collect::<Vec<_>>()
            .join("\n\n"),
        "disclosure" => {
            let mut head = format!("#### {}", text(&node["title"]));
            if let Some(badge) = node["badge"].as_str().filter(|s| !s.trim().is_empty()) {
                head.push_str(&format!(" ({badge})"));
            }
            let body = children(node)
                .iter()
                .map(markdown_node)
                .collect::<Vec<_>>()
                .join("\n\n");
            format!("{head}\n\n{body}")
        }
        "tabs" => list(&node["items"])
            .iter()
            .map(|tab| {
                let mut head = format!("#### {}", text(&tab["label"]));
                if let Some(badge) = tab["badge"].as_str().filter(|s| !s.trim().is_empty()) {
                    head.push_str(&format!(" ({badge})"));
                }
                let body = children(tab)
                    .iter()
                    .map(markdown_node)
                    .collect::<Vec<_>>()
                    .join("\n\n");
                format!("{head}\n\n{body}")
            })
            .collect::<Vec<_>>()
            .join("\n\n"),
        "timeline" => list(&node["items"])
            .iter()
            .map(|item| {
                let mut line = format!("- **{}** — {}", text(&item["label"]), text(&item["title"]));
                if let Some(detail) = item["detail"].as_str().filter(|s| !s.trim().is_empty()) {
                    line.push_str(&format!(": {detail}"));
                }
                line
            })
            .collect::<Vec<_>>()
            .join("\n"),
        "matrix" => {
            let cols = list(&node["columns"]);
            let head = std::iter::once("Criterion".to_string())
                .chain(cols.iter().map(|c| {
                    if c["recommended"] == true {
                        format!("{} (recommended)", text(&c["label"]))
                    } else {
                        text(&c["label"]).to_owned()
                    }
                }))
                .collect::<Vec<_>>()
                .join(" | ");
            let sep = format!("|{}", " --- |".repeat(cols.len() + 1));
            let mut lines = vec![format!("| {head} |"), sep];
            for row in list(&node["rows"]) {
                let cells = std::iter::once(text(&row["label"]).to_owned())
                    .chain(list(&row["cells"]).iter().map(|c| {
                        let mut v = text(&c["value"]).to_owned();
                        if let Some(st) = c["status"].as_str() {
                            v.push_str(&format!(" ({st})"));
                        }
                        v.replace('|', "\\|")
                    }))
                    .collect::<Vec<_>>()
                    .join(" | ");
                lines.push(format!("| {cells} |"));
            }
            lines.join("\n")
        }
        "verdict" => {
            let mut out = format!("**{}**\n\n{}", text(&node["label"]), text(&node["text"]));
            if let Some(scope) = node["scope"].as_str().filter(|s| !s.trim().is_empty()) {
                out.push_str(&format!("\n\n{scope}"));
            }
            out
        }
        "facts" => list(&node["items"])
            .iter()
            .map(|f| {
                let mut line = format!("- {}: {}", text(&f["label"]), text(&f["value"]));
                if let Some(delta) = f["delta"].as_str().filter(|s| !s.trim().is_empty()) {
                    line.push_str(&format!(" ({delta})"));
                }
                if let Some(note) = f["note"].as_str().filter(|s| !s.trim().is_empty()) {
                    line.push_str(&format!(" — {note}"));
                }
                line
            })
            .collect::<Vec<_>>()
            .join("\n"),
        "target_bar" => {
            let unit = text(&node["unit"]);
            let val = format_num(node["value"].as_f64().unwrap_or(0.0), unit);
            let target = format_num(node["target"].as_f64().unwrap_or(0.0), unit);
            let mut line = format!("- {}: {val} (target {target}", text(&node["label"]));
            if let Some(delta) = node["delta"].as_str().filter(|s| !s.trim().is_empty()) {
                line.push_str(&format!(", {delta}"));
            }
            if let Some(st) = node["status"].as_str() {
                line.push_str(&format!(", {st}"));
            }
            line.push(')');
            line
        }
        "text" if node["role"] == "heading" => format!("### {}", text(&node["text"])),
        "text" => text(&node["text"]).to_owned(),
        "card" => markdown_card(&node["card"]),
        _ => String::new(),
    }
}

// Keep the answer useful outside its visual layout (Copy message). Natural
// reading order is the same in wide/narrow layouts, including collapsed
// disclosure sections; don't copy internal JSON.
pub(in crate::transcript) fn markdown(node: &Value) -> String {
    let body = markdown_node(node);
    match provenance_line(node) {
        Some(note) if !body.is_empty() => format!("{body}\n\n{note}"),
        _ => body,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn pair() -> Value {
        json!({"kind":"row","children":[
            {"kind":"text","role":"heading","text":"Two options"},
            {"kind":"stack","children":[
                {"kind":"text","text":"First detail"},
                {"kind":"text","role":"caption","text":"Last detail"}
            ]}
        ]})
    }

    #[test]
    fn same_answer_switches_orientation_in_the_actual_column() {
        let root = pair();
        assert_eq!(
            layout(&root, 680.),
            Layout {
                across: true,
                child_w: 334.
            }
        );
        assert_eq!(
            layout(&root, 360.),
            Layout {
                across: false,
                child_w: 360.
            }
        );
        assert_eq!(
            estimate(&root, 680.),
            READING.line + GAP + crate::style::SMALL.line
        );
        assert_eq!(
            estimate(&root, 360.),
            estimate(&root, 680.) + GAP + crate::style::TITLE.line
        );
        assert_eq!(
            markdown(&root),
            "### Two options\n\nFirst detail\n\nLast detail"
        );
        let table =
            json!({"kind":"row","children":[root,{"kind":"card","card":{"component":"table"}}]});
        assert!(!layout(&table, 760.).across);
        assert!(layout(&table, 1010.).across);

        let chart_and_tests = json!({"kind":"row","children":[
            {"kind":"card","card":{"component":"chart"}},
            {"kind":"card","card":{"component":"tests"}}
        ]});
        assert!(layout(&chart_and_tests, 728.).across);
        assert!(!layout(&chart_and_tests, 620.).across);
    }

    #[test]
    fn wrap_estimate_and_child_keys_do_not_depend_on_sibling_labels() {
        assert_eq!(wrapped_lines("aa bb cc", 4. * 10. * 0.54, 10.), 3);
        assert_eq!(wrapped_lines("a\nb", 300., 10.), 2);
        assert_ne!(child_id("a/1", 0), child_id("a/0", 1));
        assert_eq!(child_id("answer:composition", 0), "answer:composition/0");
    }

    #[test]
    fn v2_primitives_copy_cleanly_including_collapsed_disclosure_and_fact_cols() {
        assert_eq!(fact_cols(4, 700.), 4);
        assert_eq!(fact_cols(4, 420.), 2);
        assert_eq!(fact_cols(4, 240.), 1);

        let root = json!({"kind":"stack","children":[
            {"kind":"verdict","tone":"hold","label":"Hold Candidate","text":"Under limit, one check failed.","scope":"Recommendation only."},
            {"kind":"target_bar","label":"Build time","value":61,"target":75,"unit":"s","delta":"-31 s vs Baseline","status":"met"},
            {"kind":"facts","items":[{"label":"Checks","value":"11 / 12","delta":"1 failed","note":"focus"}]},
            {"kind":"disclosure","title":"Rerun notes","badge":"1 item","default_open":false,"children":[
                {"kind":"text","role":"body","text":"Rerun keyboard_focus_visible after fix."}
            ]}
        ]});
        let out = markdown(&root);
        assert!(out.contains("**Hold Candidate**"));
        assert!(out.contains("Under limit, one check failed."));
        assert!(out.contains("Recommendation only."));
        assert!(out.contains("Build time: 61 s (target 75 s, -31 s vs Baseline, met)"));
        assert!(out.contains("- Checks: 11 / 12 (1 failed) — focus"));
        assert!(out.contains("#### Rerun notes (1 item)"));
        assert!(out.contains("Rerun keyboard_focus_visible after fix."));
        assert!(out.contains(PROVENANCE_DATA));
    }

    #[test]
    fn phase2_tabs_and_timeline_copy_all_slices_and_estimate_cleanly() {
        let root = json!({"kind":"stack","children":[
            {"kind":"timeline","items":[
                {"label":"Was","title":"92 s build","detail":"Before cache","tone":"warning"},
                {"label":"Now","title":"61 s build","detail":"With cache","tone":"info"}
            ]},
            {"kind":"tabs","items":[
                {"label":"Summary","badge":"2","children":[
                    {"kind":"card","card":{"component":"tests","passed":10,"failed":1,"skipped":0,"not_run":2,"failures":["focus"]}}
                ]},
                {"label":"Details","children":[
                    {"kind":"text","role":"body","text":"Hidden slice stays in Copy."}
                ]}
            ]}
        ]});
        let out = markdown(&root);
        assert!(out.contains("- **Was** — 92 s build: Before cache"));
        assert!(out.contains("- **Now** — 61 s build: With cache"));
        assert!(out.contains("#### Summary (2)"));
        assert!(out.contains("10 passed, 1 failed, 0 skipped, 2 not run."));
        assert!(out.contains("#### Details"));
        assert!(out.contains("Hidden slice stays in Copy."));
        assert!(out.contains(PROVENANCE_TESTS));
        assert!(estimate(&root, 680.) > 180.);

        let mat = json!({
            "kind":"matrix",
            "columns":[{"label":"A"},{"label":"B","recommended":true}],
            "rows":[{"label":"Latency","role":"required","cells":[{"value":"142 ms","status":"failed"},{"value":"115 ms","status":"met"}]}]
        });
        let md = markdown(&mat);
        assert!(md.contains("| Criterion | A | B (recommended) |"));
        assert!(md.contains("| Latency | 142 ms (failed) | 115 ms (met) |"));
        assert!(md.contains(PROVENANCE_DATA));
    }

    #[test]
    fn copying_composed_cards_keeps_data_and_marks_reported_results() {
        let root = json!({"kind":"stack","children":[
            {"kind":"card","card":{"component":"statistics","metrics":[{"label":"Retries","value":"2"}]}},
            {"kind":"card","card":{"component":"tests","passed":2,"failed":1,"failures":["restore"]}},
            {"kind":"card","card":{"component":"table","columns":["State","Owner"],"rows":[["A|B",null]]}}
        ]});
        let out = markdown(&root);
        assert!(out.contains("Retries: 2"));
        assert!(out.contains("Tests (agent-reported): 2 passed, 1 failed, 0 skipped."));
        assert!(out.contains("- restore"));
        assert!(out.contains("| A\\|B | — |"));
        assert!(out.contains(PROVENANCE_TESTS));
        assert!(!out.contains("component"));
    }
}
