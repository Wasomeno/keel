//! Native, read-only comparison. The engine supplies structured claims; Keel
//! controls layout, qualification wording (explicitly separate from deployment
//! authorization), requirement states, and the verification disclaimer.
use super::*;
use gpui::{Div, FontWeight, Role};
use keel_proto::mcp::decision_brief::{
    BlockerKind, CellStatus, Decision, DecisionBrief, MetricRole, Provenance,
};

const PASS_SCOPE_NOTE: &str = "Recommendation only — does not approve or trigger deployment.";
const GRID_MIN: f32 = 540.;

fn provenance_text(p: Provenance) -> &'static str {
    match p {
        Provenance::UserSupplied => "Supplied data — Keel did not run or verify these checks.",
        Provenance::AgentReported => {
            "Agent-reported evidence — Keel did not verify that checks ran."
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Layout {
    Grid,
    List,
}

fn layout(column_w: f32) -> Layout {
    if column_w >= GRID_MIN {
        Layout::Grid
    } else {
        Layout::List
    }
}

fn candidate_label<'a>(brief: &'a DecisionBrief, id: &str) -> &'a str {
    brief
        .candidates
        .iter()
        .find(|candidate| candidate.id == id)
        .map_or("", |candidate| candidate.label.as_str())
}

fn verdict(brief: &DecisionBrief) -> String {
    match brief.decision {
        Decision::Pass => match brief.selected_candidate_id.as_deref() {
            Some(id) => format!("Meets criteria — {}", candidate_label(brief, id)),
            None => "Meets criteria".to_owned(),
        },
        Decision::Hold => {
            let subject = brief
                .hold_subject_id()
                .map(|id| candidate_label(brief, id))
                .filter(|label| !label.is_empty());
            match (subject, brief.is_hold_incomplete_only()) {
                (Some(label), true) => format!("Hold {label} — incomplete"),
                (Some(label), false) => format!("Hold {label}"),
                (None, true) => "Hold — incomplete".to_owned(),
                (None, false) => "Hold".to_owned(),
            }
        }
        Decision::InsufficientEvidence => "Not enough evidence".to_owned(),
    }
}

fn role_label(role: Option<MetricRole>) -> Option<&'static str> {
    match role {
        Some(MetricRole::Required) => Some("Required"),
        Some(MetricRole::Context) => Some("Context"),
        None => None,
    }
}

fn status_copy(status: CellStatus) -> &'static str {
    match status {
        CellStatus::Met => "met",
        CellStatus::Failed => "failed",
        CellStatus::NotRun => "not run",
        CellStatus::Unknown => "unknown",
        CellStatus::Context => "context",
    }
}

fn status_badge(status: Option<CellStatus>, t: Tokens) -> Option<Div> {
    let status = status?;
    let (icon, color) = match status {
        CellStatus::Met => (Icon::Check, t.success),
        CellStatus::Failed => (Icon::Alert, t.danger),
        CellStatus::NotRun => (Icon::Minus, t.warning),
        CellStatus::Unknown => return None,
        CellStatus::Context => return None,
    };
    Some(
        div()
            .flex_none()
            .mt(zpx(2.))
            .text_color(c(color))
            .child(icon.el(zpx(12.))),
    )
}

fn section_title(key: String, title: &'static str, t: Tokens) -> gpui::Stateful<Div> {
    div()
        .id(SharedString::from(key))
        .role(Role::Heading)
        .t_body()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(c(t.text))
        .child(title)
}

fn rule(t: Tokens) -> Div {
    div().w_full().border_t_1().border_color(c(t.border))
}

fn column(value: &str, fraction: f32, kind: ColumnText, t: Tokens) -> Div {
    let base = div()
        .w(relative(fraction))
        .min_w_0()
        .flex_none()
        .pr(zpx(12.))
        .t_body();
    match kind {
        ColumnText::Header => base
            .font_weight(FontWeight::MEDIUM)
            .text_color(c(t.text_muted)),
        ColumnText::Label => base.text_color(c(t.text_muted)),
    }
    .child(value.to_owned())
}

fn metric_label_cell(
    label: &str,
    role: Option<MetricRole>,
    show_roles: bool,
    fraction: f32,
    t: Tokens,
) -> Div {
    let mut cell = div()
        .w(relative(fraction))
        .min_w_0()
        .flex_none()
        .pr(zpx(12.))
        .flex()
        .flex_col()
        .gap(zpx(2.))
        .child(div().t_body().text_color(c(t.text_muted)).child(label.to_owned()));
    if show_roles && let Some(tag) = role_label(role) {
        cell = cell.child(
            div()
                .t_caption()
                .text_color(c(t.text_faint))
                .child(tag),
        );
    }
    cell
}

fn value_cell(
    value: &str,
    status: Option<CellStatus>,
    fraction: f32,
    t: Tokens,
) -> Div {
    div()
        .w(relative(fraction))
        .min_w_0()
        .flex_none()
        .pr(zpx(12.))
        .flex()
        .items_start()
        .gap(zpx(5.))
        .children(status_badge(status, t))
        .child(
            div()
                .min_w_0()
                .flex_1()
                .t_body()
                .font_weight(FontWeight::MEDIUM)
                .tabular_figures()
                .text_color(c(match status {
                    Some(CellStatus::Unknown | CellStatus::Context) => t.text_muted,
                    _ => t.text,
                }))
                .child(value.to_owned()),
        )
}

#[derive(Clone, Copy)]
enum ColumnText {
    Header,
    Label,
}

fn cell_aria(candidate: &str, value: &str, status: Option<CellStatus>) -> String {
    match status {
        Some(st) => format!("{candidate}: {value} ({})", status_copy(st)),
        None => format!("{candidate}: {value}"),
    }
}

fn evidence_grid(brief: &DecisionBrief, key: &str, t: Tokens) -> Div {
    let show_roles = brief.metrics.iter().any(|m| m.role.is_some());
    let row = || div().w_full().min_w_0().flex().items_start();
    // The cell gutter is interior padding, so every row shares column lines
    // even when a long heading or a value needs to wrap.
    let heading = row()
        .pb(zpx(8.))
        .child(column("Measure", 0.38, ColumnText::Header, t))
        .children(
            brief
                .candidates
                .iter()
                .map(|candidate| column(&candidate.label, 0.31, ColumnText::Header, t)),
        );
    div()
        .w_full()
        .flex()
        .flex_col()
        .child(heading)
        .children(brief.metrics.iter().enumerate().map(|(index, metric)| {
            div()
                .id(SharedString::from(format!("{key}/metric-{index}")))
                .role(Role::Group)
                .aria_label(metric.label.clone())
                .w_full()
                .child(rule(t))
                .child(
                    row()
                        .py(zpx(9.))
                        .child(metric_label_cell(
                            &metric.label,
                            metric.role,
                            show_roles,
                            0.38,
                            t,
                        ))
                        .children(metric.cells.iter().zip(&brief.candidates).enumerate().map(
                            |(cell_index, (cell, candidate))| {
                                value_cell(&cell.value, cell.status, 0.31, t)
                                    .id(SharedString::from(format!(
                                        "{key}/metric-{index}/cell-{cell_index}"
                                    )))
                                    .role(Role::Label)
                                    .aria_label(cell_aria(
                                        &candidate.label,
                                        &cell.value,
                                        cell.status,
                                    ))
                            },
                        )),
                )
        }))
}

fn evidence_list(brief: &DecisionBrief, key: &str, t: Tokens) -> Div {
    let show_roles = brief.metrics.iter().any(|m| m.role.is_some());
    div()
        .w_full()
        .flex()
        .flex_col()
        .children(brief.metrics.iter().enumerate().map(|(index, metric)| {
            let metric_id = format!("{key}/metric-{index}");
            let label = div()
                .id(SharedString::from(format!("{metric_id}/label")))
                .role(Role::Heading)
                .w_full()
                .flex()
                .items_baseline()
                .gap(zpx(8.))
                .child(
                    div()
                        .min_w_0()
                        .t_body()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(c(t.text))
                        .child(metric.label.clone()),
                )
                .when(show_roles, |el| {
                    el.children(role_label(metric.role).map(|tag| {
                        div().t_caption().text_color(c(t.text_faint)).child(tag)
                    }))
                });
            div()
                .id(SharedString::from(metric_id))
                .role(Role::Group)
                .w_full()
                .min_w_0()
                .child(rule(t))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .py(zpx(9.))
                        .gap(zpx(4.))
                        .child(label)
                        .children(metric.cells.iter().zip(&brief.candidates).enumerate().map(
                            |(cell_index, (cell, candidate))| {
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .flex()
                                    .items_start()
                                    .child(column(&candidate.label, 0.45, ColumnText::Label, t))
                                    .child(
                                        value_cell(&cell.value, cell.status, 0.55, t)
                                            .id(SharedString::from(format!(
                                                "{key}/metric-{index}/cell-{cell_index}"
                                            )))
                                            .role(Role::Label)
                                            .aria_label(cell_aria(
                                                &candidate.label,
                                                &cell.value,
                                                cell.status,
                                            )),
                                    )
                            },
                        )),
                )
        }))
}

pub(super) fn render(brief: &DecisionBrief, item: &TranscriptRowItem, rc: &RowContext) -> Div {
    let t = rc.tokens;
    let key = format!("{}/brief", item.row_id());
    let label = verdict(brief);
    let incomplete_only = brief.is_hold_incomplete_only();
    let dot = match brief.decision {
        Decision::Pass => t.success,
        Decision::Hold if incomplete_only => t.warning,
        Decision::Hold => t.danger,
        Decision::InsufficientEvidence => t.text_muted,
    };
    let decision = div()
        .id(SharedString::from(format!("{key}/decision")))
        .role(Role::Heading)
        .w_full()
        .min_w_0()
        .flex()
        .items_start()
        .gap(zpx(7.))
        .t_small()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(c(t.text))
        .child(
            div()
                .size(zpx(6.))
                .mt(zpx(5.))
                .flex_none()
                .rounded_full()
                .bg(c(dot)),
        )
        .child(div().min_w_0().child(label));
    let takeaway = div()
        .w_full()
        .min_w_0()
        .type_step(crate::style::TITLE)
        .text_color(c(t.text))
        .child(selectable(
            format!("{key}/takeaway"),
            &brief.takeaway,
            0,
            rc,
            |s| s.into_any_element(),
            gpui::StyledText::new(brief.takeaway.clone()),
        ));
    let provenance = provenance_text(brief.provenance);
    let meta = if brief.decision == Decision::Pass {
        format!("{PASS_SCOPE_NOTE} {provenance}")
    } else {
        provenance.to_owned()
    };
    let header = div()
        .w_full()
        .flex()
        .flex_col()
        .gap(zpx(5.))
        .child(decision)
        .child(takeaway)
        .child(div().t_small().text_color(c(t.text_muted)).child(meta));
    let evidence = match layout(rc.column_w) {
        Layout::Grid => evidence_grid(brief, &key, t),
        Layout::List => evidence_list(brief, &key, t),
    };
    div()
        .w_full()
        .min_w_0()
        .when(rc.dm_gutter.is_none(), |d| d.py(zpx(5.)))
        .flex()
        .flex_col()
        .gap(zpx(14.))
        .child(header)
        .child(evidence)
        .when(!brief.blockers.is_empty(), |col| {
            col.child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(zpx(6.))
                    .child(section_title(
                        format!("{key}/blockers"),
                        if incomplete_only {
                            "Required checks not run"
                        } else {
                            "Blockers"
                        },
                        t,
                    ))
                    .children(brief.blockers.iter().map(|blocker| {
                        let (icon, color, prefix) = match blocker.kind {
                            Some(BlockerKind::NotRun) => (Icon::Minus, t.warning, " (not run)"),
                            Some(BlockerKind::Failed) => (Icon::Alert, t.danger, ""),
                            _ => (Icon::Alert, t.warning, ""),
                        };
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .items_start()
                            .gap(zpx(8.))
                            .child(
                                icon.el(zpx(13.))
                                    .mt(zpx(2.))
                                    .flex_none()
                                    .text_color(c(color)),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .t_body()
                                    .text_color(c(t.text))
                                    .child(format!(
                                        "{}{prefix}: {}",
                                        candidate_label(brief, &blocker.candidate_id),
                                        blocker.description
                                    )),
                            )
                    })),
            )
        })
        .when(!brief.unknowns.is_empty(), |col| {
            col.child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(zpx(6.))
                    .child(section_title(format!("{key}/unknowns"), "Still unknown", t))
                    .children(brief.unknowns.iter().map(|unknown| {
                        div()
                            .w_full()
                            .min_w_0()
                            .t_body()
                            .text_color(c(t.text_muted))
                            .child(unknown.clone())
                    })),
            )
        })
}

// Pre-layout approximation only; the native transcript measures the actual
// row, including fonts and wraps. Keep estimate and render at one breakpoint.
pub(super) fn height(brief: &DecisionBrief, width: Pixels) -> Pixels {
    let w = (f32::from(width) / crate::style::zoom()).max(1.);
    let approx = |s: &str, w: f32, font: f32, line: f32| {
        (s.chars().count() as f32 / (w.max(1.) / (font * 0.55)))
            .ceil()
            .max(1.)
            * line
    };
    let provenance = provenance_text(brief.provenance);
    let meta = if brief.decision == Decision::Pass {
        format!("{PASS_SCOPE_NOTE} {provenance}")
    } else {
        provenance.to_owned()
    };
    let show_roles = brief.metrics.iter().any(|m| m.role.is_some());
    let mut h = 10. + 16. + 5. + approx(&brief.takeaway, w, 15., 20.) + 14.;
    match layout(w) {
        Layout::Grid => {
            h += 8.
                + brief
                    .candidates
                    .iter()
                    .map(|c| approx(&c.label, w * 0.31 - 12., 13., 18.))
                    .fold(18., f32::max);
            for metric in &brief.metrics {
                let role_extra = if show_roles && metric.role.is_some() {
                    16.
                } else {
                    0.
                };
                let tallest = metric
                    .cells
                    .iter()
                    .map(|c| approx(&c.value, w * 0.31 - 29., 13., 18.))
                    .fold(
                        approx(&metric.label, w * 0.38 - 12., 13., 18.) + role_extra,
                        f32::max,
                    );
                h += tallest + 19.;
            }
        }
        Layout::List => {
            for metric in &brief.metrics {
                h += 19. + approx(&metric.label, w, 13., 18.) + 8.;
                h += metric
                    .cells
                    .iter()
                    .zip(&brief.candidates)
                    .map(|(cell, candidate)| {
                        approx(&cell.value, w * 0.55 - 29., 13., 18.).max(approx(
                            &candidate.label,
                            w * 0.45 - 12.,
                            13.,
                            18.,
                        ))
                    })
                    .sum::<f32>();
            }
        }
    }
    if !brief.blockers.is_empty() {
        h += 14.
            + 18.
            + brief
                .blockers
                .iter()
                .map(|b| {
                    6. + approx(
                        &format!(
                            "{}: {}",
                            candidate_label(brief, &b.candidate_id),
                            b.description
                        ),
                        w - 21.,
                        13.,
                        18.,
                    )
                })
                .sum::<f32>();
    }
    if !brief.unknowns.is_empty() {
        h += 14.
            + 18.
            + brief
                .unknowns
                .iter()
                .map(|s| 6. + approx(s, w, 13., 18.))
                .sum::<f32>();
    }
    zpx(h + 5. + approx(&meta, w, 12., 16.))
}

/// Copy follows the same logical decision → evidence → blockers → unknowns
/// order for both layouts, includes exact candidate labels, keeps status labels
/// intact, and keeps claims distinguishable from Keel's own run receipts.
pub(super) fn copy_text(brief: &DecisionBrief) -> String {
    let provenance = provenance_text(brief.provenance);
    let meta = if brief.decision == Decision::Pass {
        format!("{PASS_SCOPE_NOTE} {provenance}")
    } else {
        provenance.to_owned()
    };
    let mut out = format!("{}\n\n{}\n{meta}", verdict(brief), brief.takeaway);
    for metric in &brief.metrics {
        match role_label(metric.role) {
            Some(role) => out.push_str(&format!("\n\n{} ({role})", metric.label)),
            None => out.push_str(&format!("\n\n{}", metric.label)),
        }
        for (cell, candidate) in metric.cells.iter().zip(&brief.candidates) {
            match cell.status {
                Some(st) => out.push_str(&format!(
                    "\n{}: {} [{}]",
                    candidate.label,
                    cell.value,
                    status_copy(st)
                )),
                None => out.push_str(&format!("\n{}: {}", candidate.label, cell.value)),
            }
        }
    }
    if !brief.blockers.is_empty() {
        let heading = if brief.is_hold_incomplete_only() {
            "Required checks not run"
        } else {
            "Blockers"
        };
        out.push_str(&format!("\n\n{heading}"));
        for b in &brief.blockers {
            let suffix = if b.kind == Some(BlockerKind::NotRun) {
                " (not run)"
            } else {
                ""
            };
            out.push_str(&format!(
                "\n{}{suffix}: {}",
                candidate_label(brief, &b.candidate_id),
                b.description
            ));
        }
    }
    if !brief.unknowns.is_empty() {
        out.push_str("\n\nStill unknown");
        for value in &brief.unknowns {
            out.push_str(&format!("\n{value}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use keel_proto::mcp::decision_brief::parse;
    use serde_json::{Value, json};

    fn fixture() -> Value {
        json!({
            "component":"decision_brief","version":2,"decision":"hold",
            "provenance":"user_supplied",
            "takeaway":"31 seconds faster, but one check failed.",
            "candidates":[{"id":"base","label":"Baseline"},{"id":"try","label":"Candidate"}],
            "metrics":[{"label":"Build time","role":"required","cells":[
                {"candidate_id":"try","value":"61 s","status":"met"},
                {"candidate_id":"base","value":"92 s","status":"context"}
            ]}],
            "blockers":[{"candidate_id":"try","description":"Keyboard focus remains visible check failed.","kind":"failed"}],
            "unknowns":["No fresh rerun has been provided."]
        })
    }

    #[test]
    fn decision_brief_layout_uses_the_available_column_not_the_window() {
        let brief = parse(&fixture()).unwrap();
        assert_eq!(layout(720.), Layout::Grid);
        assert_eq!(layout(539.), Layout::List);
        assert_eq!(layout(360.), Layout::List);
        assert!(height(&brief, zpx(360.)) > height(&brief, zpx(720.)));
    }

    #[test]
    fn decision_brief_copy_preserves_verdict_entity_order_and_provenance() {
        let out = copy_text(&parse(&fixture()).unwrap());
        assert!(out.starts_with("Hold Candidate\n\n31 seconds faster"));
        assert!(out.contains("Build time (Required)\nBaseline: 92 s [context]\nCandidate: 61 s [met]"));
        assert!(out.contains("Candidate: Keyboard focus remains visible check failed."));
        assert!(out.contains("Still unknown\nNo fresh rerun has been provided."));
        assert_eq!(
            out.matches(provenance_text(Provenance::UserSupplied))
                .count(),
            1
        );
        assert!(!out.contains("candidate_id"));
    }

    #[test]
    fn decision_brief_pass_and_incomplete_hold_are_unambiguous() {
        let mut data = fixture();
        data["decision"] = json!("pass");
        data["selected_candidate_id"] = json!("base");
        let pass = parse(&data).unwrap();
        assert_eq!(verdict(&pass), "Meets criteria — Baseline");
        assert!(copy_text(&pass).contains(PASS_SCOPE_NOTE));

        let mut incomplete = fixture();
        incomplete["blockers"] = json!([
            {"candidate_id":"try","description":"Keyboard focus was not run.","kind":"not_run"}
        ]);
        incomplete["metrics"][0]["cells"][0]["status"] = json!("met");
        let hold = parse(&incomplete).unwrap();
        assert_eq!(verdict(&hold), "Hold Candidate — incomplete");
        assert!(copy_text(&hold).contains("Required checks not run"));
    }
}
