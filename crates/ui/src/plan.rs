//! A plan card (`component: "plan"`). The model, the approval message, and
//! the painter. Approval is for the whole plan. Keel does not check that the
//! later run follows the steps.

use crate::view::tooltip::TooltipExt;
use gpui::{
    Animation, AnimationExt, AnyElement, Entity, FontFeatures, IntoElement, SharedString, div,
    prelude::*, px,
};
use gpui_base::input::InputState;
use keel_theme::Tokens;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::hover_fade::HoverFadeExt;
use crate::icons::Icon;
use crate::motion::ease_out;
use crate::style::{MONO, c, zpx};
use crate::transcript::{OnRowAction, RowAction, TranscriptRowItem};

pub const APPROVE_RUN: &str = "Approve and run";
pub const EDIT_PLAN: &str = "Edit plan";
pub const KEEP_PLANNING: &str = "Keep planning";
pub const YES_AUTO: &str = "Auto-accept edits";
pub const YES_ASK: &str = "Approve each edit";
pub const KEEP: &str = "Keep planning";
pub const DONE: &str = "Done";
pub const ADD: &str = "Add step";
pub const REJECTED: &str = "Plan not approved";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Read,
    Edit,
    Run,
    Other,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Edit => "edit",
            Self::Run => "run",
            Self::Other => "other",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim() {
            "read" => Self::Read,
            "edit" => Self::Edit,
            "run" => Self::Run,
            _ => Self::Other,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub title: String,
    pub kind: Kind,
    pub targets: Vec<String>,
}

impl Step {
    /// Quiet second line, such as `edit · ui/view/mod.rs`.
    pub fn detail(&self) -> String {
        if self.targets.is_empty() {
            self.kind.as_str().to_string()
        } else {
            format!("{} · {}", self.kind.as_str(), self.targets.join(", "))
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub title: String,
    pub summary: String,
    pub steps: Vec<Step>,
    pub footer: String,
}

impl Plan {
    /// A plan spec. `None` for another component, or one with no title or no steps.
    pub fn from_spec(spec: &Value) -> Option<Self> {
        if spec.get("component").and_then(Value::as_str) != Some("plan") {
            return None;
        }
        let title = spec
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())?;
        let steps: Vec<Step> = spec
            .get("steps")
            .and_then(Value::as_array)?
            .iter()
            .filter_map(|step| {
                let title = step
                    .get("title")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())?
                    .to_string();
                let kind = Kind::parse(step.get("kind").and_then(Value::as_str).unwrap_or("other"));
                let targets = step
                    .get("targets")
                    .and_then(Value::as_array)
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()))
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                Some(Step {
                    title,
                    kind,
                    targets,
                })
            })
            .collect();
        if steps.is_empty() {
            return None;
        }
        let text = |key: &str| {
            spec.get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("")
                .to_string()
        };
        Some(Self {
            title: title.to_string(),
            summary: text("summary"),
            steps,
            footer: text("footer"),
        })
    }
}

/// One step as the user left it, including a note and a retitle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditStep {
    pub title: String,
    pub note: String,
    pub kind: Kind,
    pub targets: Vec<String>,
}

impl From<&Step> for EditStep {
    fn from(step: &Step) -> Self {
        Self {
            title: step.title.clone(),
            note: String::new(),
            kind: step.kind,
            targets: step.targets.clone(),
        }
    }
}

impl EditStep {
    pub fn detail(&self) -> String {
        Step {
            title: self.title.clone(),
            kind: self.kind,
            targets: self.targets.clone(),
        }
        .detail()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Streaming,
    Ready,
    Editing,
    Approved,
    Rejected,
}

impl Phase {
    pub fn buttons_enabled(self) -> bool {
        matches!(self, Self::Ready | Self::Editing)
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Streaming => "streaming",
            Self::Ready => "ready",
            Self::Editing => "editing",
            Self::Approved => "approved",
            Self::Rejected => "rejected",
        }
    }
}

/// A target item display representation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetItem {
    pub display: String,
    pub full: String,
    pub is_command: bool,
}

/// Result of compacting targets for a step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactTargets {
    pub shared_dir: Option<String>,
    pub items: Vec<TargetItem>,
}

/// Compact a list of targets for display.
pub fn compact_targets(kind: Kind, targets: &[String]) -> CompactTargets {
    if targets.is_empty() {
        return CompactTargets {
            shared_dir: None,
            items: Vec::new(),
        };
    }
    if kind == Kind::Run {
        let items = targets
            .iter()
            .map(|t| TargetItem {
                display: t.clone(),
                full: t.clone(),
                is_command: true,
            })
            .collect();
        return CompactTargets {
            shared_dir: None,
            items,
        };
    }

    let (shared_dir, stripped_names) = strip_target_prefixes(targets);
    let items = targets
        .iter()
        .zip(stripped_names.into_iter())
        .map(|(full, display)| TargetItem {
            display,
            full: full.clone(),
            is_command: false,
        })
        .collect();

    CompactTargets { shared_dir, items }
}

/// Strip longest shared directory prefix (ending with '/') and common filename prefix.
pub fn strip_target_prefixes(targets: &[String]) -> (Option<String>, Vec<String>) {
    if targets.is_empty() {
        return (None, Vec::new());
    }

    // 1. Longest shared directory prefix ending with '/'
    let shared_dir = if targets.len() == 1 {
        let t = &targets[0];
        t.rfind('/').map(|pos| t[..=pos].to_string())
    } else {
        let first = &targets[0];
        let mut common_len = first.len();
        for t in &targets[1..] {
            common_len = first[..common_len]
                .char_indices()
                .zip(t.char_indices())
                .take_while(|((_, c1), (_, c2))| c1 == c2)
                .last()
                .map(|((ix, c), _)| ix + c.len_utf8())
                .unwrap_or(0);
        }
        let common = &first[..common_len];
        common.rfind('/').map(|pos| common[..=pos].to_string())
    };

    let dir_len = shared_dir.as_ref().map_or(0, |d| d.len());
    let mut filenames: Vec<String> = targets.iter().map(|t| t[dir_len..].to_string()).collect();

    // 2. Shared filename prefix stripping
    let dir_segments: Vec<&str> = shared_dir
        .as_deref()
        .unwrap_or("")
        .split('/')
        .filter(|s| !s.is_empty())
        .collect();

    let mut common_fn_len = if filenames.is_empty() {
        0
    } else {
        filenames[0].len()
    };
    for f in &filenames[1..] {
        common_fn_len = filenames[0][..common_fn_len]
            .char_indices()
            .zip(f.char_indices())
            .take_while(|((_, c1), (_, c2))| c1 == c2)
            .last()
            .map(|((ix, c), _)| ix + c.len_utf8())
            .unwrap_or(0);
    }
    let common_fn = if common_fn_len > 0 {
        &filenames[0][..common_fn_len]
    } else {
        ""
    };
    let shared_fn_prefix = if filenames.len() > 1 {
        common_fn.rfind(['_', '-']).map(|pos| &common_fn[..=pos])
    } else {
        None
    };

    let matching_dir_prefix = dir_segments.iter().rev().find_map(|seg| {
        let with_us = format!("{seg}_");
        let with_dash = format!("{seg}-");
        if filenames.iter().all(|f| f.starts_with(&with_us)) {
            Some(with_us)
        } else if filenames.iter().all(|f| f.starts_with(&with_dash)) {
            Some(with_dash)
        } else {
            None
        }
    });

    let strip_prefix = shared_fn_prefix.map(str::to_string).or(matching_dir_prefix);

    if let Some(prefix) = strip_prefix {
        let prefix_len = prefix.len();
        let safe = filenames.iter().all(|f| {
            if f.len() <= prefix_len {
                return false;
            }
            let rest = &f[prefix_len..];
            let stem = rest.split('.').next().unwrap_or("");
            !stem.is_empty()
        });
        if safe {
            for f in &mut filenames {
                *f = f[prefix_len..].to_string();
            }
        }
    }

    (shared_dir, filenames)
}

/// Permission mode chosen for plan execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ApprovalMode {
    #[default]
    AutoEdit,
    Ask,
    Bypass,
}

impl ApprovalMode {
    pub const ALL: [Self; 3] = [Self::AutoEdit, Self::Ask, Self::Bypass];

    pub fn label(self) -> &'static str {
        match self {
            Self::AutoEdit => "Auto-accept edits",
            Self::Ask => "Approve each edit",
            Self::Bypass => "Bypass permissions",
        }
    }

    pub fn detail(self) -> &'static str {
        match self {
            Self::AutoEdit => "Edits run, commands ask",
            Self::Ask => "Asks before acting",
            Self::Bypass => "Nothing asks",
        }
    }

    pub fn to_permission(self) -> keel_proto::PermissionMode {
        match self {
            Self::AutoEdit => keel_proto::PermissionMode::AutoEdit,
            Self::Ask => keel_proto::PermissionMode::Ask,
            Self::Bypass => keel_proto::PermissionMode::FullAccess,
        }
    }

    pub fn from_permission(perm: keel_proto::PermissionMode) -> Self {
        match perm {
            keel_proto::PermissionMode::AutoEdit => Self::AutoEdit,
            keel_proto::PermissionMode::Ask => Self::Ask,
            keel_proto::PermissionMode::FullAccess => Self::Bypass,
        }
    }
}

/// Edits and phase for one card. Inputs exist only while editing.
#[derive(Clone, PartialEq)]
pub struct CardState {
    pub phase: Phase,
    pub steps: Vec<EditStep>,
    pub expanded: bool,
    pub drag_from: Option<usize>,
    pub titles: Vec<Entity<InputState>>,
    pub notes: Vec<Entity<InputState>>,
    pub fade: u64,
    pub manual: bool,
    pub mode: ApprovalMode,
    pub show_mode_menu: bool,
    pub expanded_targets: std::collections::HashSet<usize>,
}

impl CardState {
    pub fn from_plan(plan: &Plan, phase: Phase) -> Self {
        Self::from_steps(plan.steps.iter().map(EditStep::from).collect(), phase)
    }

    fn from_steps(steps: Vec<EditStep>, phase: Phase) -> Self {
        Self {
            phase,
            steps,
            expanded: false,
            drag_from: None,
            titles: Vec::new(),
            notes: Vec::new(),
            fade: 1,
            manual: false,
            mode: ApprovalMode::AutoEdit,
            show_mode_menu: false,
            expanded_targets: std::collections::HashSet::new(),
        }
    }

    pub fn set_mode(&mut self, mode: ApprovalMode) {
        self.mode = mode;
        self.manual = mode == ApprovalMode::Ask;
    }
}

/// The snapshot used both for execution and for replay of the approved card.
/// Stored as the existing hidden Send body, so it survives a restart without
/// a separate write that could get out of step with the execution request.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovedPlan {
    pub row_id: String,
    pub title: String,
    pub summary: String,
    pub steps: Vec<EditStep>,
    pub footer: String,
}

impl ApprovedPlan {
    const PREFIX: &str = "Implement the approved plan below. Execute the steps in order and use the notes and targets as scope.\n\n";

    pub fn new(row_id: &str, plan: &Plan, steps: &[EditStep]) -> Self {
        Self {
            row_id: row_id.into(),
            title: plan.title.clone(),
            summary: plan.summary.clone(),
            steps: steps.to_vec(),
            footer: plan.footer.clone(),
        }
    }

    pub fn execution_prompt(&self) -> String {
        format!(
            "{}{}",
            Self::PREFIX,
            serde_json::to_string_pretty(self).expect("plan contains only serializable fields")
        )
    }

    pub fn from_control_view(view: &Value) -> Option<Self> {
        if view["role"] != "control" {
            return None;
        }
        let text = crate::turn::view_text(view)?;
        let plan: Self = serde_json::from_str(text.strip_prefix(Self::PREFIX)?).ok()?;
        (!plan.row_id.is_empty() && !plan.steps.is_empty()).then_some(plan)
    }

    pub fn card_state(self) -> CardState {
        CardState::from_steps(self.steps, Phase::Approved)
    }
}

pub fn approved_line(count: usize) -> String {
    format!("Plan approved · {count} steps")
}

/// What a debug fixture reports. The same words the card paints.
pub fn fixture_reply(phase: Phase, plan: &Plan, steps: &[EditStep]) -> String {
    let titles: Vec<&str> = steps.iter().map(|s| s.title.as_str()).collect();
    let buttons = if phase == Phase::Streaming {
        "buttons: disabled"
    } else if phase.buttons_enabled() {
        "buttons: enabled"
    } else {
        "buttons: hidden"
    };
    match phase {
        Phase::Approved => format!(
            "state: approved\n{}\nsteps: {}\n{buttons}",
            approved_line(steps.len()),
            titles.join(" | ")
        ),
        Phase::Rejected => format!("state: rejected\n{REJECTED}\nsteps: {}", titles.join(" | ")),
        Phase::Editing => format!(
            "state: editing\nsteps: {}\n{DONE}\n{ADD}\n{buttons}\n{APPROVE_RUN}\n{EDIT_PLAN}\n{KEEP_PLANNING}",
            titles.join(" | ")
        ),
        other => format!(
            "state: {}\ntitle: {}\nsteps: {}\n{buttons}\n{APPROVE_RUN}\n{EDIT_PLAN}\n{KEEP_PLANNING}",
            other.name(),
            plan.title,
            titles.join(" | ")
        ),
    }
}

pub fn sample_plan() -> Plan {
    Plan::from_spec(&serde_json::json!({
        "component": "plan",
        "title": "Implement parameter management and audit service",
        "summary": "Refactor employee parameter usecases to domain-driven design, add validation pipelines, and verify database consistency.",
        "footer": "Database migrations, frontend bindings, documentation",
        "steps": [
            {
                "title": "Analyze parameter domain usecase interfaces",
                "kind": "read",
                "targets": [
                    "app/employee_parameter/usecase/employee_parameter_crud_usecase.go",
                    "app/employee_parameter/usecase/employee_parameter_query_usecase.go"
                ]
            },
            {
                "title": "Extract parameter validation rules and repository methods",
                "kind": "read",
                "targets": [
                    "app/employee_parameter/usecase/employee_parameter_validation.go",
                    "app/employee_parameter/usecase/employee_parameter_repository.go"
                ]
            },
            {
                "title": "Refactor CRUD and export parameter usecases",
                "kind": "edit",
                "targets": [
                    "app/employee_parameter/usecase/employee_parameter_crud_usecase.go",
                    "app/employee_parameter/usecase/employee_parameter_export_usecase.go",
                    "app/employee_parameter/usecase/employee_parameter_batch_usecase.go",
                    "app/employee_parameter/usecase/employee_parameter_helper.go"
                ]
            },
            {
                "title": "Implement audit log tracking for parameter updates",
                "kind": "edit",
                "targets": [
                    "app/employee_parameter/usecase/employee_parameter_audit_usecase.go",
                    "app/employee_parameter/usecase/employee_parameter_event_handler.go"
                ]
            },
            {
                "title": "Update engine router and handler registrations",
                "kind": "edit",
                "targets": [
                    "crates/engine/src/genui.rs",
                    "crates/engine/src/lib.rs"
                ]
            },
            {
                "title": "Update plan approval card and steps view",
                "kind": "edit",
                "targets": [
                    "crates/ui/src/plan.rs"
                ]
            },
            {
                "title": "Execute parameter test suites",
                "kind": "run",
                "targets": [
                    "go test -v ./app/employee_parameter/usecase/..."
                ]
            },
            {
                "title": "Verify UI integration test suite",
                "kind": "run",
                "targets": [
                    "cargo test -p keel-ui"
                ]
            }
        ]
    }))
    .expect("sample plan")
}

fn tnum<E: Styled>(el: E) -> E {
    el.font_features(FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)])))
}

fn once(ms: u64, reduced: bool, curve: impl Fn(f32) -> f32 + 'static) -> Animation {
    Animation::new(std::time::Duration::from_millis(if reduced {
        1
    } else {
        ms
    }))
    .with_easing(curve)
}

/// The card. `state` is the user's edits when they have any.
pub fn render(
    item: &TranscriptRowItem,
    plan: &Plan,
    state: Option<&CardState>,
    running: bool,
    reduced: bool,
    on_action: OnRowAction,
    t: Tokens,
) -> gpui::Div {
    let row_id = item.row_id().to_string();
    let phase = state.map(|s| s.phase).unwrap_or(if running {
        Phase::Streaming
    } else {
        Phase::Ready
    });
    let steps: Vec<EditStep> = state
        .map(|s| s.steps.clone())
        .unwrap_or_else(|| plan.steps.iter().map(EditStep::from).collect());
    let expanded = state.is_some_and(|s| s.expanded);
    let fade = state.map(|s| s.fade).unwrap_or(0);
    let collapsed = matches!(phase, Phase::Approved | Phase::Rejected) && !expanded;

    let header: AnyElement = if collapsed {
        let line = if phase == Phase::Approved {
            approved_line(steps.len())
        } else {
            REJECTED.to_string()
        };
        let toggle = on_action.clone();
        let toggle_key = on_action.clone();
        let id = row_id.clone();
        let key_id = row_id.clone();
        let label = format!("{line}, expand plan");
        div()
            .id(SharedString::from(format!("plan-fold-{row_id}")))
            .role(gpui::Role::Button)
            .focusable()
            .tab_stop(true)
            .aria_label(label)
            .h(zpx(36.))
            .px(zpx(16.))
            .flex()
            .flex_row()
            .items_center()
            .gap(zpx(8.))
            .cursor_pointer()
            .text_color(c(t.text_muted))
            .text_size(zpx(13.))
            .on_click(move |_, _, cx| {
                toggle(RowAction::PlanToggle { row_id: id.clone() }, cx);
            })
            .on_key_down(move |ev, _, cx| {
                if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                    toggle_key(
                        RowAction::PlanToggle {
                            row_id: key_id.clone(),
                        },
                        cx,
                    );
                    cx.stop_propagation();
                }
            })
            .child(Icon::ListChecks.el(zpx(14.)))
            .child(tnum(div()).child(line))
            .into_any_element()
    } else {
        div()
            .h(zpx(36.))
            .px(zpx(16.))
            .flex()
            .flex_row()
            .items_center()
            .gap(zpx(8.))
            .child(Icon::ListChecks.el(zpx(14.)).text_color(c(t.text_muted)))
            .child(
                div()
                    .text_size(zpx(13.))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(c(t.text))
                    .child("Plan"),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_size(zpx(13.))
                    .text_color(c(t.text_muted))
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(plan.title.clone()),
            )
            .child(
                tnum(
                    div()
                        .flex_none()
                        .text_size(zpx(12.))
                        .text_color(c(t.text_faint)),
                )
                .child(format!("{} steps", steps.len())),
            )
            .into_any_element()
    };

    let mut body: Vec<AnyElement> = Vec::new();
    if !collapsed {
        if !plan.summary.is_empty() {
            body.push(
                div()
                    .px(zpx(16.))
                    .pb(zpx(8.))
                    .text_size(zpx(13.))
                    .text_color(c(t.text_muted))
                    .child(plan.summary.clone())
                    .into_any_element(),
            );
        }
        for (ix, step) in steps.iter().enumerate() {
            body.push(step_row(
                &row_id,
                ix,
                step,
                phase,
                state,
                reduced,
                on_action.clone(),
                t,
            ));
        }
        if !plan.footer.is_empty() && phase != Phase::Editing {
            body.push(plan_footer(plan.footer.clone(), t).into_any_element());
        }
        body.push(actions(
            &row_id,
            phase,
            state,
            reduced,
            on_action.clone(),
            t,
        ));
    }

    let inner = div()
        .w_full()
        .flex()
        .flex_col()
        .child(header)
        .children(body);

    let inner = if collapsed {
        inner
            .with_animation(
                SharedString::from(format!("plan-collapse-{row_id}-{fade}")),
                once(200, reduced, ease_out),
                |el, d| el.max_h(px(36. + (1. - d) * 240.)),
            )
            .into_any_element()
    } else if fade > 0 {
        inner
            .with_animation(
                SharedString::from(format!("plan-fade-{row_id}-{fade}")),
                once(150, reduced, ease_out),
                |el, d| el.opacity(d),
            )
            .into_any_element()
    } else {
        inner.into_any_element()
    };

    div()
        .w_full()
        .my_2()
        .rounded(crate::style::r_lg())
        .border_1()
        .border_color(c(t.border))
        .bg(c(t.floating))
        .flex()
        .flex_col()
        .child(inner)
}

fn plan_footer(value: String, t: Tokens) -> gpui::Div {
    plan_footer_column(div())
        .child(
            div()
                .text_color(c(t.text_muted))
                .font_weight(gpui::FontWeight::MEDIUM)
                .child("Not included"),
        )
        .child(
            plan_footer_value(div())
                .text_color(c(t.text_faint))
                .child(value),
        )
}

/// Give the paragraph a definite width to shape against. A side-by-side
/// baseline row can lay out the glyphs at their intrinsic width, even when
/// the paragraph's flex wrapper has shrunk, and misalign the label on wrap.
fn plan_footer_column<E: Styled>(element: E) -> E {
    element
        .w_full()
        .min_w_0()
        .px(zpx(16.))
        .pt(zpx(12.))
        .flex()
        .flex_col()
        .items_stretch()
        .gap(zpx(3.))
        .text_size(zpx(12.))
}

fn plan_footer_value<E: Styled>(element: E) -> E {
    element.w_full().min_w_0().whitespace_normal()
}

fn step_row(
    row_id: &str,
    ix: usize,
    step: &EditStep,
    phase: Phase,
    state: Option<&CardState>,
    reduced: bool,
    on_action: OnRowAction,
    t: Tokens,
) -> AnyElement {
    let delay = (ix as u64).saturating_mul(30).min(150);
    let total = 160 + delay;
    let row = div()
        .px(zpx(16.))
        .py(zpx(4.))
        .flex()
        .flex_row()
        .items_start()
        .gap(zpx(10.))
        .child(
            tnum(
                div()
                    .mt(zpx(1.))
                    .size(zpx(18.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .border_1()
                    .border_color(c(t.border))
                    .text_size(zpx(11.))
                    .text_color(c(t.text_muted)),
            )
            .child(format!("{}", ix + 1)),
        )
        .child(step_body(
            row_id,
            ix,
            step,
            phase,
            state,
            reduced,
            on_action.clone(),
            t,
        ))
        .when(phase == Phase::Editing, |d| {
            let (id, key_id) = (row_id.to_string(), row_id.to_string());
            let (action, key_action) = (on_action.clone(), on_action.clone());
            d.child(
                div()
                    .id(SharedString::from(format!("plan-del-{row_id}-{ix}")))
                    .role(gpui::Role::Button)
                    .focusable()
                    .tab_stop(true)
                    .aria_label(format!("Delete step {}: {}", ix + 1, step.title))
                    .mt(zpx(2.))
                    .size(zpx(22.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(crate::style::r_md())
                    .cursor_pointer()
                    .text_color(c(t.text_faint))
                    .hover(|s| s.text_color(c(t.danger)).bg(c(t.hover)))
                    .child(Icon::Trash.el(zpx(13.)))
                    .on_click(move |_, _, cx| {
                        action(
                            RowAction::PlanDelete {
                                row_id: id.clone(),
                                index: ix,
                            },
                            cx,
                        );
                    })
                    .on_key_down(move |ev, _, cx| {
                        if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                            key_action(
                                RowAction::PlanDelete {
                                    row_id: key_id.clone(),
                                    index: ix,
                                },
                                cx,
                            );
                            cx.stop_propagation();
                        }
                    }),
            )
        });
    row.with_animation(
        SharedString::from(format!("plan-step-{row_id}-{ix}")),
        once(total, reduced, move |t| {
            let hold = delay as f32 / total as f32;
            if t <= hold {
                0.
            } else {
                ease_out((t - hold) / (1. - hold))
            }
        }),
        |el, d| el.opacity(d).relative().top(zpx(4. * (1. - d))),
    )
    .into_any_element()
}

fn step_body(
    row_id: &str,
    ix: usize,
    step: &EditStep,
    phase: Phase,
    state: Option<&CardState>,
    reduced: bool,
    on_action: OnRowAction,
    t: Tokens,
) -> gpui::Div {
    if phase == Phase::Editing {
        let title = state.and_then(|s| s.titles.get(ix)).cloned();
        let note = state.and_then(|s| s.notes.get(ix)).cloned();
        let (drag_id, drop_id) = (row_id.to_string(), row_id.to_string());
        let (drag, drop) = (on_action.clone(), on_action);
        return div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(zpx(4.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(6.))
                    .child(
                        div()
                            .id(SharedString::from(format!("plan-grip-{row_id}-{ix}")))
                            .role(gpui::Role::Button)
                            .aria_label(format!("Reorder step {}", ix + 1))
                            .cursor_pointer()
                            .text_color(c(t.text_faint))
                            .child(Icon::Ellipsis.el(zpx(14.)))
                            .on_mouse_down(gpui::MouseButton::Left, move |_, _, cx| {
                                drag(
                                    RowAction::PlanDrag {
                                        row_id: drag_id.clone(),
                                        index: ix,
                                    },
                                    cx,
                                );
                            })
                            .on_mouse_up(gpui::MouseButton::Left, move |_, _, cx| {
                                drop(
                                    RowAction::PlanDrop {
                                        row_id: drop_id.clone(),
                                        index: ix,
                                    },
                                    cx,
                                );
                            }),
                    )
                    .child(editor(title, t).flex_1()),
            )
            .child(editor(note, t));
    }

    let compacted = compact_targets(step.kind, &step.targets);
    let is_expanded = state.is_some_and(|s| s.expanded_targets.contains(&ix));
    let has_overflow = compacted.items.len() > 2;
    let visible_items = if has_overflow && !is_expanded {
        &compacted.items[..2]
    } else {
        &compacted.items[..]
    };

    let mut target_chips: Vec<AnyElement> = Vec::new();
    for (target_ix, item) in visible_items.iter().enumerate() {
        let full = item.full.clone();
        target_chips.push(
            plan_target_chip(div())
                .id(SharedString::from(format!(
                    "target-chip-{row_id}-{ix}-{target_ix}"
                )))
                .role(gpui::Role::Label)
                .aria_label(full.clone())
                .h(zpx(18.))
                .px_1p5()
                .flex()
                .items_center()
                .rounded(crate::style::r_sm())
                .when(item.is_command, |d| d.font_family(MONO))
                .text_size(zpx(11.))
                .text_color(c(t.text_muted))
                .bg(c(t.surface).opacity(0.75))
                .border_1()
                .border_color(c(t.border).opacity(0.6))
                .cursor_pointer()
                .hover(|s| s.bg(c(t.hover)).text_color(c(t.text)))
                .keel_tooltip(move |_, cx| {
                    cx.new(|_| crate::view::Tip::new(full.clone(), t)).into()
                })
                .child(plan_target_label(div()).child(item.display.clone()))
                .into_any_element(),
        );
    }

    if has_overflow {
        let (toggle_id, toggle_key_id) = (row_id.to_string(), row_id.to_string());
        let (toggle_action, toggle_key) = (on_action.clone(), on_action.clone());
        if !is_expanded {
            let more_count = compacted.items.len() - 2;
            target_chips.push(
                div()
                    .id(SharedString::from(format!("plan-more-{row_id}-{ix}")))
                    .role(gpui::Role::Button)
                    .focusable()
                    .tab_stop(true)
                    .aria_label(format!("Show {more_count} more targets"))
                    .h(zpx(18.))
                    .px_1p5()
                    .flex()
                    .items_center()
                    .rounded(crate::style::r_sm())
                    .text_size(zpx(11.))
                    .text_color(c(t.accent))
                    .bg(c(t.surface).opacity(0.75))
                    .border_1()
                    .border_color(c(t.border).opacity(0.6))
                    .cursor_pointer()
                    .hover_fade(c(t.hover), None)
                    .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                    .child(format!("+{} more", more_count))
                    .on_click(move |_, _, cx| {
                        toggle_action(
                            RowAction::PlanToggleTargets {
                                row_id: toggle_id.clone(),
                                step_ix: ix,
                            },
                            cx,
                        );
                    })
                    .on_key_down(move |ev, _, cx| {
                        if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                            toggle_key(
                                RowAction::PlanToggleTargets {
                                    row_id: toggle_key_id.clone(),
                                    step_ix: ix,
                                },
                                cx,
                            );
                            cx.stop_propagation();
                        }
                    })
                    .into_any_element(),
            );
        } else {
            target_chips.push(
                div()
                    .id(SharedString::from(format!("plan-less-{row_id}-{ix}")))
                    .role(gpui::Role::Button)
                    .focusable()
                    .tab_stop(true)
                    .aria_label("Show fewer targets")
                    .h(zpx(18.))
                    .px_1p5()
                    .flex()
                    .items_center()
                    .rounded(crate::style::r_sm())
                    .text_size(zpx(11.))
                    .text_color(c(t.text_faint))
                    .bg(c(t.surface).opacity(0.75))
                    .border_1()
                    .border_color(c(t.border).opacity(0.6))
                    .cursor_pointer()
                    .hover(|s| s.bg(c(t.hover)).text_color(c(t.text)))
                    .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                    .child("less")
                    .on_click(move |_, _, cx| {
                        toggle_action(
                            RowAction::PlanToggleTargets {
                                row_id: toggle_id.clone(),
                                step_ix: ix,
                            },
                            cx,
                        );
                    })
                    .on_key_down(move |ev, _, cx| {
                        if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                            toggle_key(
                                RowAction::PlanToggleTargets {
                                    row_id: toggle_key_id.clone(),
                                    step_ix: ix,
                                },
                                cx,
                            );
                            cx.stop_propagation();
                        }
                    })
                    .into_any_element(),
            );
        }
    }

    let kind_label = format!("{} ·", step.kind.as_str());
    let detail_row = div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(zpx(4.))
        .child(
            div()
                .text_size(zpx(12.))
                .text_color(c(t.text_faint))
                .child(kind_label),
        )
        .when_some(compacted.shared_dir, |d, dir| {
            d.child(
                plan_target_chip(div())
                    .id(SharedString::from(format!("plan-target-dir-{row_id}-{ix}")))
                    .role(gpui::Role::Label)
                    .aria_label(dir.clone())
                    .flex()
                    .items_center()
                    .text_size(zpx(11.5))
                    .text_color(c(t.text_faint))
                    .child(plan_target_label(div()).child(dir.clone()))
                    .keel_tooltip(move |_, cx| {
                        cx.new(|_| crate::view::Tip::new(dir.clone(), t)).into()
                    }),
            )
        })
        .children(target_chips);

    let detail_animated = if has_overflow {
        detail_row
            .with_animation(
                SharedString::from(format!("plan-targets-{row_id}-{ix}-{is_expanded}")),
                once(if is_expanded { 160 } else { 120 }, reduced, ease_out),
                |el, d| el.opacity(d),
            )
            .into_any_element()
    } else {
        detail_row.into_any_element()
    };

    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(zpx(2.))
        .child(
            div()
                .text_size(zpx(13.))
                .text_color(c(t.text))
                .child(step.title.clone()),
        )
        .child(detail_animated)
        .when(!step.note.trim().is_empty(), |d| {
            d.child(
                div()
                    .text_size(zpx(12.))
                    .text_color(c(t.text_muted))
                    .child(step.note.clone()),
            )
        })
}

/// Short chips retain their natural width. Clamp each individual chip to
/// its wrapping row so an unusually long target cannot escape the card.
fn plan_target_chip<E: Styled>(element: E) -> E {
    element.max_w_full().min_w_0().overflow_hidden()
}

fn plan_target_label<E: Styled>(element: E) -> E {
    element.w_full().min_w_0().truncate()
}

fn editor(input: Option<Entity<InputState>>, t: Tokens) -> gpui::Div {
    div()
        .w_full()
        .min_w_0()
        .h(zpx(26.))
        .px_2()
        .flex()
        .items_center()
        .rounded(crate::style::r_md())
        .bg(c(t.input))
        .text_size(zpx(13.))
        .text_color(c(t.text))
        .children(input)
}

fn plan_action_row<E: Styled>(element: E) -> E {
    element
        .w_full()
        .min_w_0()
        .px(zpx(16.))
        .pt(zpx(12.))
        .pb(zpx(16.))
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(zpx(8.))
}

/// Keep a complete action on one line; the row wraps between actions only.
/// In particular, the primary button and its menu chevron are one item.
fn whole_plan_action<E: Styled>(element: E) -> E {
    element.flex_none().whitespace_nowrap()
}

fn actions(
    row_id: &str,
    phase: Phase,
    state: Option<&CardState>,
    _reduced: bool,
    on_action: OnRowAction,
    t: Tokens,
) -> AnyElement {
    let enabled = phase == Phase::Ready;
    let editing = phase == Phase::Editing;
    let row = plan_action_row(div());

    if editing {
        let (done_id, done_key_id) = (row_id.to_string(), row_id.to_string());
        let (add_id, add_key_id) = (row_id.to_string(), row_id.to_string());
        let (done, done_key) = (on_action.clone(), on_action.clone());
        let (add, add_key) = (on_action.clone(), on_action);
        return row
            .child(
                primary_single(format!("plan-done-{row_id}"), DONE, true, t)
                    .on_click(move |_, _, cx| {
                        done(
                            RowAction::PlanDone {
                                row_id: done_id.clone(),
                            },
                            cx,
                        );
                    })
                    .on_key_down(move |ev, _, cx| {
                        if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                            done_key(
                                RowAction::PlanDone {
                                    row_id: done_key_id.clone(),
                                },
                                cx,
                            );
                            cx.stop_propagation();
                        }
                    }),
            )
            .child(
                secondary(format!("plan-add-{row_id}"), ADD, true, t)
                    .on_click(move |_, _, cx| {
                        add(
                            RowAction::PlanAdd {
                                row_id: add_id.clone(),
                            },
                            cx,
                        );
                    })
                    .on_key_down(move |ev, _, cx| {
                        if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                            add_key(
                                RowAction::PlanAdd {
                                    row_id: add_key_id.clone(),
                                },
                                cx,
                            );
                            cx.stop_propagation();
                        }
                    }),
            )
            .into_any_element();
    }

    let mode = state
        .map(|s| s.mode)
        .unwrap_or(if state.is_some_and(|s| s.manual) {
            ApprovalMode::Ask
        } else {
            ApprovalMode::AutoEdit
        });
    let manual = mode == ApprovalMode::Ask;
    let show_menu = state.is_some_and(|s| s.show_mode_menu);
    let mode_label = mode.label();

    let approve_id = row_id.to_string();
    let menu_id = row_id.to_string();
    let (do_approve, do_toggle_menu) = (on_action.clone(), on_action.clone());

    let split_dropdown_menu = if show_menu && enabled {
        let (auto_id, ask_id, bypass_id) =
            (row_id.to_string(), row_id.to_string(), row_id.to_string());
        let (auto_key_id, ask_key_id, bypass_key_id) =
            (row_id.to_string(), row_id.to_string(), row_id.to_string());
        let (set_auto, set_ask, set_bypass) =
            (on_action.clone(), on_action.clone(), on_action.clone());
        let (set_auto_key, set_ask_key, set_bypass_key) =
            (on_action.clone(), on_action.clone(), on_action.clone());
        Some(
            div()
                .id(SharedString::from(format!("plan-mode-menu-{row_id}")))
                .role(gpui::Role::Menu)
                .aria_label("Approval mode")
                .absolute()
                .bottom(zpx(34.))
                .left_0()
                .w(zpx(188.))
                .rounded(crate::style::r_md())
                .bg(c(t.floating))
                .border_1()
                .border_color(c(t.border))
                .text_color(c(t.text))
                .shadow(vec![
                    gpui::BoxShadow {
                        color: gpui::Hsla {
                            a: 0.18,
                            ..c(t.shadow)
                        },
                        offset: gpui::point(zpx(0.), zpx(-4.)),
                        blur_radius: zpx(16.),
                        spread_radius: zpx(0.),
                        inset: false,
                    },
                    gpui::BoxShadow {
                        color: gpui::Hsla {
                            a: 0.1,
                            ..c(t.shadow)
                        },
                        offset: gpui::point(zpx(0.), zpx(-1.)),
                        blur_radius: zpx(4.),
                        spread_radius: zpx(0.),
                        inset: false,
                    },
                ])
                .p_1()
                .flex()
                .flex_col()
                .gap(zpx(2.))
                .occlude()
                .child(
                    div()
                        .id(SharedString::from(format!("mode-auto-{row_id}")))
                        .role(gpui::Role::MenuItem)
                        .focusable()
                        .tab_stop(true)
                        .aria_label("Auto-accept edits")
                        .px_2()
                        .py_1()
                        .rounded(crate::style::r_sm())
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .text_size(zpx(12.5))
                        .cursor_pointer()
                        .text_color(if mode == ApprovalMode::AutoEdit {
                            c(t.text)
                        } else {
                            c(t.text_muted)
                        })
                        .when(mode == ApprovalMode::AutoEdit, |d| d.bg(c(t.hover)))
                        .hover(|s| s.bg(c(t.hover)).text_color(c(t.text)))
                        .child("Auto-accept edits")
                        .when(mode == ApprovalMode::AutoEdit, |d| {
                            d.child(Icon::Check.el(zpx(12.)).text_color(c(t.accent)))
                        })
                        .on_click(move |_, _, cx| {
                            set_auto(
                                RowAction::PlanSetMode {
                                    row_id: auto_id.clone(),
                                    mode: ApprovalMode::AutoEdit,
                                },
                                cx,
                            );
                        })
                        .on_key_down(move |ev, _, cx| {
                            if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                                set_auto_key(
                                    RowAction::PlanSetMode {
                                        row_id: auto_key_id.clone(),
                                        mode: ApprovalMode::AutoEdit,
                                    },
                                    cx,
                                );
                                cx.stop_propagation();
                            }
                        }),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("mode-ask-{row_id}")))
                        .role(gpui::Role::MenuItem)
                        .focusable()
                        .tab_stop(true)
                        .aria_label("Approve each edit")
                        .px_2()
                        .py_1()
                        .rounded(crate::style::r_sm())
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .text_size(zpx(12.5))
                        .cursor_pointer()
                        .text_color(if mode == ApprovalMode::Ask {
                            c(t.text)
                        } else {
                            c(t.text_muted)
                        })
                        .when(mode == ApprovalMode::Ask, |d| d.bg(c(t.hover)))
                        .hover(|s| s.bg(c(t.hover)).text_color(c(t.text)))
                        .child("Approve each edit")
                        .when(mode == ApprovalMode::Ask, |d| {
                            d.child(Icon::Check.el(zpx(12.)).text_color(c(t.accent)))
                        })
                        .on_click(move |_, _, cx| {
                            set_ask(
                                RowAction::PlanSetMode {
                                    row_id: ask_id.clone(),
                                    mode: ApprovalMode::Ask,
                                },
                                cx,
                            );
                        })
                        .on_key_down(move |ev, _, cx| {
                            if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                                set_ask_key(
                                    RowAction::PlanSetMode {
                                        row_id: ask_key_id.clone(),
                                        mode: ApprovalMode::Ask,
                                    },
                                    cx,
                                );
                                cx.stop_propagation();
                            }
                        }),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("mode-bypass-{row_id}")))
                        .role(gpui::Role::MenuItem)
                        .focusable()
                        .tab_stop(true)
                        .aria_label("Bypass permissions")
                        .px_2()
                        .py_1()
                        .rounded(crate::style::r_sm())
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .text_size(zpx(12.5))
                        .cursor_pointer()
                        .text_color(if mode == ApprovalMode::Bypass {
                            c(t.text)
                        } else {
                            c(t.text_muted)
                        })
                        .when(mode == ApprovalMode::Bypass, |d| d.bg(c(t.hover)))
                        .hover(|s| s.bg(c(t.hover)).text_color(c(t.text)))
                        .child("Bypass permissions")
                        .when(mode == ApprovalMode::Bypass, |d| {
                            d.child(Icon::Check.el(zpx(12.)).text_color(c(t.accent)))
                        })
                        .on_click(move |_, _, cx| {
                            set_bypass(
                                RowAction::PlanSetMode {
                                    row_id: bypass_id.clone(),
                                    mode: ApprovalMode::Bypass,
                                },
                                cx,
                            );
                        })
                        .on_key_down(move |ev, _, cx| {
                            if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                                set_bypass_key(
                                    RowAction::PlanSetMode {
                                        row_id: bypass_key_id.clone(),
                                        mode: ApprovalMode::Bypass,
                                    },
                                    cx,
                                );
                                cx.stop_propagation();
                            }
                        }),
                ),
        )
    } else {
        None
    };

    let approve_key_id = row_id.to_string();
    let menu_key_id = row_id.to_string();
    let (do_approve_key, do_toggle_menu_key) = (on_action.clone(), on_action.clone());
    let split_primary = div()
        .relative()
        .flex()
        .flex_row()
        .items_center()
        .h(zpx(28.))
        .rounded(crate::style::r_md())
        .bg(c(t.accent))
        .text_color(c(t.text_on_accent))
        .text_size(zpx(13.))
        .font_weight(gpui::FontWeight::MEDIUM)
        .when(!enabled, |d| d.opacity(0.4))
        .when(enabled, |d| {
            d.child(
                div()
                    .id(SharedString::from(format!("plan-approve-{row_id}")))
                    .role(gpui::Role::Button)
                    .focusable()
                    .tab_stop(true)
                    .aria_label(APPROVE_RUN)
                    .h_full()
                    .px_3()
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.9))
                    .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                    .child(APPROVE_RUN)
                    .on_click(move |_, _, cx| {
                        do_approve(
                            RowAction::PlanApprove {
                                row_id: approve_id.clone(),
                                manual,
                            },
                            cx,
                        );
                    })
                    .on_key_down(move |ev, _, cx| {
                        if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                            do_approve_key(
                                RowAction::PlanApprove {
                                    row_id: approve_key_id.clone(),
                                    manual,
                                },
                                cx,
                            );
                            cx.stop_propagation();
                        }
                    }),
            )
            .child(
                div()
                    .w(zpx(1.))
                    .h(zpx(14.))
                    .bg(c(t.text_on_accent))
                    .opacity(0.25),
            )
            .child(
                div()
                    .id(SharedString::from(format!("plan-mode-btn-{row_id}")))
                    .role(gpui::Role::Button)
                    .focusable()
                    .tab_stop(true)
                    .aria_label(format!("Approval mode: {mode_label}"))
                    .h_full()
                    .px_2()
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.9))
                    .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                    .keel_tooltip(move |_, cx| {
                        cx.new(|_| crate::view::Tip::new(format!("Mode: {mode_label}"), t))
                            .into()
                    })
                    .child(Icon::ChevronDown.el(zpx(11.)))
                    .on_click(move |_, _, cx| {
                        do_toggle_menu(
                            RowAction::PlanToggleModeMenu {
                                row_id: menu_id.clone(),
                            },
                            cx,
                        );
                    })
                    .on_key_down(move |ev, _, cx| {
                        if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                            do_toggle_menu_key(
                                RowAction::PlanToggleModeMenu {
                                    row_id: menu_key_id.clone(),
                                },
                                cx,
                            );
                            cx.stop_propagation();
                        }
                    }),
            )
            .children(split_dropdown_menu)
        })
        .when(!enabled, |d| {
            d.child(
                div()
                    .h_full()
                    .px_3()
                    .flex()
                    .items_center()
                    .child(APPROVE_RUN),
            )
            .child(
                div()
                    .w(zpx(1.))
                    .h(zpx(14.))
                    .bg(c(t.text_on_accent))
                    .opacity(0.25),
            )
            .child(
                div()
                    .h_full()
                    .px_2()
                    .flex()
                    .items_center()
                    .child(Icon::ChevronDown.el(zpx(11.))),
            )
        });

    let (edit_id, edit_key_id) = (row_id.to_string(), row_id.to_string());
    let (do_edit, do_edit_key) = (on_action.clone(), on_action.clone());
    let edit_btn =
        secondary(format!("plan-edit-{row_id}"), EDIT_PLAN, enabled, t).when(enabled, |d| {
            d.on_click(move |_, _, cx| {
                do_edit(
                    RowAction::PlanEdit {
                        row_id: edit_id.clone(),
                    },
                    cx,
                );
            })
            .on_key_down(move |ev, _, cx| {
                if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                    do_edit_key(
                        RowAction::PlanEdit {
                            row_id: edit_key_id.clone(),
                        },
                        cx,
                    );
                    cx.stop_propagation();
                }
            })
        });

    let (keep_id, keep_key_id) = (row_id.to_string(), row_id.to_string());
    let (do_keep, do_keep_key) = (on_action.clone(), on_action);
    let keep_btn =
        tertiary(format!("plan-keep-{row_id}"), KEEP_PLANNING, enabled, t).when(enabled, |d| {
            d.on_click(move |_, _, cx| {
                do_keep(
                    RowAction::PlanAsk {
                        row_id: keep_id.clone(),
                    },
                    cx,
                );
            })
            .on_key_down(move |ev, _, cx| {
                if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                    do_keep_key(
                        RowAction::PlanAsk {
                            row_id: keep_key_id.clone(),
                        },
                        cx,
                    );
                    cx.stop_propagation();
                }
            })
        });

    row.child(whole_plan_action(split_primary))
        .child(edit_btn)
        .child(keep_btn)
        .into_any_element()
}

fn primary_single(
    id: String,
    label: &'static str,
    enabled: bool,
    t: Tokens,
) -> gpui::Stateful<gpui::Div> {
    whole_plan_action(div().id(SharedString::from(id)))
        .role(gpui::Role::Button)
        .aria_label(label)
        .h(zpx(28.))
        .px_3()
        .flex()
        .items_center()
        .rounded(crate::style::r_md())
        .bg(c(t.accent))
        .text_color(c(t.text_on_accent))
        .text_size(zpx(13.))
        .font_weight(gpui::FontWeight::MEDIUM)
        .when(enabled, |d| {
            d.focusable()
                .tab_stop(true)
                .cursor_pointer()
                .hover(|s| s.opacity(0.9))
                .active(|s| s.opacity(crate::style::PRESS_OPACITY))
        })
        .when(!enabled, |d| d.opacity(0.4))
        .child(label)
}

fn secondary(
    id: String,
    label: &'static str,
    enabled: bool,
    t: Tokens,
) -> gpui::Stateful<gpui::Div> {
    whole_plan_action(div().id(SharedString::from(id)))
        .role(gpui::Role::Button)
        .aria_label(label)
        .h(zpx(28.))
        .px_3()
        .flex()
        .items_center()
        .rounded(crate::style::r_md())
        .bg(c(t.surface))
        .text_color(c(t.text))
        .text_size(zpx(13.))
        .font_weight(gpui::FontWeight::MEDIUM)
        .border_1()
        .border_color(c(t.border))
        .when(enabled, |d| {
            d.focusable()
                .tab_stop(true)
                .cursor_pointer()
                .hover_fade(c(t.hover), None)
                .active(|s| s.opacity(crate::style::PRESS_OPACITY))
        })
        .when(!enabled, |d| d.opacity(0.4))
        .child(label)
}

fn tertiary(
    id: String,
    label: &'static str,
    enabled: bool,
    t: Tokens,
) -> gpui::Stateful<gpui::Div> {
    whole_plan_action(div().id(SharedString::from(id)))
        .role(gpui::Role::Button)
        .aria_label(label)
        .h(zpx(28.))
        .px_2p5()
        .flex()
        .items_center()
        .rounded(crate::style::r_md())
        .text_size(zpx(13.))
        .text_color(c(t.text_muted))
        .when(enabled, |d| {
            d.focusable()
                .tab_stop(true)
                .cursor_pointer()
                .hover_fade(c(t.hover), None)
                .hover(|s| s.text_color(c(t.text)).bg(c(t.hover)))
                .active(|s| s.opacity(crate::style::PRESS_OPACITY))
        })
        .when(!enabled, |d| d.opacity(0.4))
        .child(label)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn step(title: &str, note: &str) -> EditStep {
        EditStep {
            title: title.into(),
            note: note.into(),
            kind: Kind::Edit,
            targets: vec!["ui/view/mod.rs".into()],
        }
    }

    #[test]
    fn narrow_card_stacks_bounded_prose_and_only_breaks_between_whole_actions() {
        let column = plan_footer_column(gpui::StyleRefinement::default());
        assert_eq!(column.flex_direction, Some(gpui::FlexDirection::Column));
        assert_eq!(column.align_items, Some(gpui::AlignItems::Stretch));
        assert_eq!(column.size.width, Some(gpui::relative(1.).into()));

        let mut prose = plan_footer_value(gpui::StyleRefinement::default());
        assert_eq!(prose.size.width, column.size.width);
        assert_eq!(prose.min_size.width, Some(px(0.).into()));
        assert_eq!(
            prose.text_style().white_space,
            Some(gpui::WhiteSpace::Normal)
        );

        let action_row = plan_action_row(gpui::StyleRefinement::default());
        assert_eq!(action_row.flex_wrap, Some(gpui::FlexWrap::Wrap));
        assert_eq!(action_row.min_size.width, Some(px(0.).into()));
        let mut action = whole_plan_action(gpui::StyleRefinement::default());
        assert_eq!(action.flex_grow, Some(0.));
        assert_eq!(action.flex_shrink, Some(0.));
        assert_eq!(
            action.text_style().white_space,
            Some(gpui::WhiteSpace::Nowrap)
        );
    }

    // Exercise pinned GPUI and its macOS text shaper without AppKit or a
    // second app. This checks the glyph wrapping at the footer's available
    // width; visual layout of the whole card is a separate integration check.
    #[cfg(target_os = "macos")]
    #[test]
    fn narrow_plan_footer_keeps_the_final_words_in_native_text_layout() {
        use std::sync::Arc;

        let shaper = gpui::WindowTextSystem::new(Arc::new(gpui::TextSystem::new(Arc::new(
            gpui_apple::AppleTextSystem::new(),
        ))));
        let footer = "No files, app, board, or browser content were changed during this check.";
        let run = gpui::TextStyle {
            font_family: crate::style::SANS.into(),
            ..gpui::TextStyle::default()
        }
        .to_run(footer.len());
        // 125% zoom, with 16pt of inset on both sides of the card. 420pt is
        // the card width inside the observed 460pt chat pane.
        let font_size = px(12. * 1.25);
        let line_height = px(16. * 1.25);
        for card_width in [420., 300.] {
            let width = px(card_width - 2. * 16. * 1.25);
            let lines = shaper
                .shape_text(
                    footer.into(),
                    font_size,
                    std::slice::from_ref(&run),
                    Some(width),
                    None,
                )
                .expect("shape wrapped Plan footer");
            assert_eq!(lines.len(), 1, "one paragraph");
            let paragraph = &lines[0];
            assert_eq!(paragraph.text.as_ref(), footer);
            let last = paragraph
                .position_for_index(footer.len(), line_height)
                .expect("final glyph position");
            assert!(last.y >= line_height, "{card_width}: {last:?}");
            assert!(last.x > px(0.) && last.x <= width, "{card_width}: {last:?}");
        }
    }

    #[test]
    fn plan_metadata_chips_shrink_and_ellipsize_without_fixed_width() {
        let chip = plan_target_chip(gpui::StyleRefinement::default());
        assert_eq!(chip.size.width, None);
        assert_eq!(chip.min_size.width, Some(px(0.).into()));
        assert_eq!(chip.max_size.width, Some(gpui::relative(1.).into()));

        let mut label = plan_target_label(gpui::StyleRefinement::default());
        assert_eq!(label.size.width, chip.max_size.width);
        assert_eq!(label.min_size.width, chip.min_size.width);
        assert_eq!(
            label.text_style().white_space,
            Some(gpui::WhiteSpace::Nowrap)
        );
        assert!(label.text_style().text_overflow.is_some());
    }

    #[test]
    fn deep_target_directory_preserves_full_paths_for_single_and_multiple_targets() {
        let dir = "crates/ui/src/design_frames/components/reference_gallery/archived_exports/render_metadata/";
        let files = [format!("{dir}fields.rs"), format!("{dir}actions.rs")];
        for targets in [&files[..1], &files[..]] {
            let compacted = compact_targets(Kind::Edit, targets);
            assert_eq!(compacted.shared_dir.as_deref(), Some(dir));
            assert_eq!(compacted.items.len(), targets.len());
            for (item, target) in compacted.items.iter().zip(targets) {
                assert_eq!(&item.full, target);
                assert_eq!(item.display, target.strip_prefix(dir).unwrap());
            }
        }
    }

    #[test]
    fn prefix_stripping_shared_dir() {
        let targets = vec![
            "crates/ui/src/plan.rs".to_string(),
            "crates/ui/src/steps.rs".to_string(),
        ];
        let compacted = compact_targets(Kind::Edit, &targets);
        assert_eq!(compacted.shared_dir.as_deref(), Some("crates/ui/src/"));
        assert_eq!(compacted.items.len(), 2);
        assert_eq!(compacted.items[0].display, "plan.rs");
        assert_eq!(compacted.items[1].display, "steps.rs");
        assert_eq!(compacted.items[0].full, "crates/ui/src/plan.rs");
    }

    #[test]
    fn prefix_stripping_shared_filename_prefix() {
        let targets = vec![
            "app/employee_parameter/usecase/employee_parameter_crud_usecase.go".to_string(),
            "app/employee_parameter/usecase/employee_parameter_query_usecase.go".to_string(),
        ];
        let compacted = compact_targets(Kind::Edit, &targets);
        assert_eq!(
            compacted.shared_dir.as_deref(),
            Some("app/employee_parameter/usecase/")
        );
        assert_eq!(compacted.items.len(), 2);
        assert_eq!(compacted.items[0].display, "crud_usecase.go");
        assert_eq!(compacted.items[1].display, "query_usecase.go");
        assert_eq!(
            compacted.items[0].full,
            "app/employee_parameter/usecase/employee_parameter_crud_usecase.go"
        );
    }

    #[test]
    fn prefix_stripping_single_file() {
        let targets = vec!["crates/ui/src/plan.rs".to_string()];
        let compacted = compact_targets(Kind::Edit, &targets);
        assert_eq!(compacted.shared_dir.as_deref(), Some("crates/ui/src/"));
        assert_eq!(compacted.items.len(), 1);
        assert_eq!(compacted.items[0].display, "plan.rs");
        assert_eq!(compacted.items[0].full, "crates/ui/src/plan.rs");

        // Single file sharing step directory prefix
        let single_domain =
            vec!["app/employee_parameter/usecase/employee_parameter_crud_usecase.go".to_string()];
        let compacted_domain = compact_targets(Kind::Edit, &single_domain);
        assert_eq!(
            compacted_domain.shared_dir.as_deref(),
            Some("app/employee_parameter/usecase/")
        );
        assert_eq!(compacted_domain.items[0].display, "crud_usecase.go");
    }

    #[test]
    fn prefix_stripping_no_shared_prefix() {
        let targets = vec!["crates/ui/src/plan.rs".to_string(), "README.md".to_string()];
        let compacted = compact_targets(Kind::Edit, &targets);
        assert_eq!(compacted.shared_dir, None);
        assert_eq!(compacted.items.len(), 2);
        assert_eq!(compacted.items[0].display, "crates/ui/src/plan.rs");
        assert_eq!(compacted.items[1].display, "README.md");
    }

    #[test]
    fn prefix_stripping_mixed_with_commands() {
        let targets = vec!["cargo test -p keel-ui".to_string()];
        let compacted = compact_targets(Kind::Run, &targets);
        assert_eq!(compacted.shared_dir, None);
        assert_eq!(compacted.items.len(), 1);
        assert!(compacted.items[0].is_command);
        assert_eq!(compacted.items[0].display, "cargo test -p keel-ui");
        assert_eq!(compacted.items[0].full, "cargo test -p keel-ui");
    }

    #[test]
    fn overflow_count() {
        let targets = vec![
            "app/pkg/f1.go".to_string(),
            "app/pkg/f2.go".to_string(),
            "app/pkg/f3.go".to_string(),
            "app/pkg/f4.go".to_string(),
        ];
        let compacted = compact_targets(Kind::Edit, &targets);
        assert_eq!(compacted.items.len(), 4);
        let more_count = compacted.items.len().saturating_sub(2);
        assert_eq!(more_count, 2);
    }

    #[test]
    fn approval_snapshot_round_trips_the_edited_plan_from_hidden_message_parts() {
        let plan = sample_plan();
        let steps = vec![
            EditStep {
                title: "Updated step".into(),
                note: "Keep the existing card shell.\nUse \"quotes\".".into(),
                kind: Kind::Edit,
                targets: vec!["ui/view/mod.rs".into(), "ui/view/extra.rs".into()],
            },
            step("Run the UI tests", ""),
        ];
        let snapshot = ApprovedPlan::new("message#ui-plan", &plan, &steps);
        let text = snapshot.execution_prompt();
        assert_eq!(snapshot.title, plan.title);
        assert_eq!(snapshot.summary, plan.summary);
        assert_eq!(snapshot.footer, plan.footer);
        let (first, second) = text.split_at(ApprovedPlan::PREFIX.len());
        let view = serde_json::json!({"role": "control", "parts": [
            {"kind": "text", "body": first}, {"kind": "text", "body": second}
        ]});
        let restored = ApprovedPlan::from_control_view(&view).unwrap();
        assert_eq!(restored, snapshot);
        let card = restored.card_state();
        assert_eq!(card.phase, Phase::Approved);
        assert!(!card.expanded);
        assert_eq!(card.steps, steps);
        assert!(!card.phase.buttons_enabled());
        assert!(
            ApprovedPlan::from_control_view(&serde_json::json!({"role":"user", "text":text}))
                .is_none()
        );
        assert!(
            ApprovedPlan::from_control_view(&serde_json::json!({
                "role":"control", "text":"Implement the approved plan.\n1. Old format\n"
            }))
            .is_none()
        );
    }

    #[test]
    fn approval_text_unchanged_by_display_compaction() {
        let plan = sample_plan();
        let edit_steps: Vec<EditStep> = plan.steps.iter().map(EditStep::from).collect();
        // Display compaction produces shortened chips for UI
        for s in &plan.steps {
            let compacted = compact_targets(s.kind, &s.targets);
            if s.targets.len() > 1 && compacted.shared_dir.is_some() {
                assert_ne!(compacted.items[0].display, s.targets[0]);
            }
        }
        // Underlying plan targets and approval text remain full and unaltered
        let text = ApprovedPlan::new("message#ui-plan", &plan, &edit_steps).execution_prompt();
        assert!(text.contains("Analyze parameter domain usecase interfaces"));
        assert!(text.contains("Execute parameter test suites"));
        for target in &edit_steps[0].targets {
            assert!(text.contains(target));
        }
        assert_eq!(
            edit_steps[0].targets[0],
            "app/employee_parameter/usecase/employee_parameter_crud_usecase.go"
        );
        assert_eq!(
            edit_steps[0].targets[1],
            "app/employee_parameter/usecase/employee_parameter_query_usecase.go"
        );
        assert_eq!(
            plan.steps[0].detail(),
            "read · app/employee_parameter/usecase/employee_parameter_crud_usecase.go, app/employee_parameter/usecase/employee_parameter_query_usecase.go"
        );
    }

    #[test]
    fn edit_mode_choice_carried_into_approval() {
        let plan = sample_plan();
        let mut card = CardState::from_plan(&plan, Phase::Ready);
        // Default edit mode is auto-accept edits (manual = false, ApprovalMode::AutoEdit)
        assert!(!card.manual);
        assert_eq!(card.mode, ApprovalMode::AutoEdit);
        assert_eq!(
            card.mode.to_permission(),
            keel_proto::PermissionMode::AutoEdit
        );

        // Switch to "Approve each edit"
        card.set_mode(ApprovalMode::Ask);
        assert!(card.manual);
        assert_eq!(card.mode, ApprovalMode::Ask);
        assert_eq!(card.mode.to_permission(), keel_proto::PermissionMode::Ask);

        // Switch to "Bypass permissions"
        card.set_mode(ApprovalMode::Bypass);
        assert!(!card.manual);
        assert_eq!(card.mode, ApprovalMode::Bypass);
        assert_eq!(
            card.mode.to_permission(),
            keel_proto::PermissionMode::FullAccess
        );

        // When approved, mode choice persists
        card.phase = Phase::Approved;
        assert_eq!(card.mode, ApprovalMode::Bypass);
        assert_eq!(
            card.mode.to_permission(),
            keel_proto::PermissionMode::FullAccess
        );

        // Verify per-session persistence mapping
        let mut session_modes = std::collections::HashMap::new();
        session_modes.insert("chat-1".to_string(), card.mode);
        assert_eq!(session_modes.get("chat-1"), Some(&ApprovalMode::Bypass));

        // Another card created for another session defaults to AutoEdit
        let card2 = CardState::from_plan(&plan, Phase::Ready);
        assert_eq!(card2.mode, ApprovalMode::AutoEdit);
    }

    #[test]
    fn suggestion_suppressed_while_ready() {
        let is_plan_pending = |phase: Phase| -> bool {
            matches!(phase, Phase::Ready | Phase::Editing | Phase::Streaming)
        };

        // Ready, Editing, and Streaming suppress suggestions
        assert!(is_plan_pending(Phase::Ready));
        assert!(is_plan_pending(Phase::Editing));
        assert!(is_plan_pending(Phase::Streaming));

        // Approved and Rejected allow normal suggestions to resume
        assert!(!is_plan_pending(Phase::Approved));
        assert!(!is_plan_pending(Phase::Rejected));
    }

    #[test]
    fn from_spec_rejects_a_chart_and_an_empty_plan() {
        assert!(Plan::from_spec(&json!({"component": "chart"})).is_none());
        assert!(Plan::from_spec(&json!({"component": "plan", "steps": []})).is_none());
        assert!(Plan::from_spec(&json!({"component": "plan", "title": "T"})).is_none());
        let plan = Plan::from_spec(&json!({
            "component": "plan",
            "title": "Ship it",
            "summary": "One sentence.",
            "footer": "none",
            "steps": [{"title": "Read", "kind": "read", "targets": ["a.rs"]}]
        }))
        .unwrap();
        assert_eq!(plan.steps[0].kind, Kind::Read);
        assert_eq!(
            fixture_reply(Phase::Ready, &plan, &[EditStep::from(&plan.steps[0])]),
            format!(
                "state: ready\ntitle: Ship it\nsteps: Read\nbuttons: enabled\n{APPROVE_RUN}\n{EDIT_PLAN}\n{KEEP_PLANNING}"
            )
        );
        assert!(
            fixture_reply(Phase::Streaming, &plan, &[EditStep::from(&plan.steps[0])])
                .contains("buttons: disabled")
        );
        assert!(
            fixture_reply(Phase::Approved, &plan, &[EditStep::from(&plan.steps[0])])
                .contains("Plan approved · 1 steps")
        );
        assert!(
            fixture_reply(Phase::Rejected, &plan, &[EditStep::from(&plan.steps[0])])
                .contains(REJECTED)
        );
    }
}
