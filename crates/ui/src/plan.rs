//! A plan card (`component: "plan"`): concise inline approval card in chat
//! paired with a full virtual Plan Spec (`detail_md`, decisions, verification,
//! out-of-scope, inline annotations, and version diffs) opened in the right panel.

use std::collections::{HashMap, HashSet};

use crate::view::tooltip::TooltipExt;
use gpui::{
    Animation, AnimationExt, AnyElement, Entity, FontFeatures, Hsla, IntoElement, SharedString,
    div, prelude::*,
};
use gpui_base::input::InputState;
use keel_theme::Tokens;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::hover_fade::HoverFadeExt;
use crate::icons::Icon;
use crate::motion::{FOLD_CLOSE, FOLD_OPEN, POPOVER_IN, ease_out, ease_out_strong};
use crate::style::{MONO, c, zpx};
use crate::transcript::{OnRowAction, RowAction, TranscriptRowItem};

pub const APPROVE_RUN: &str = "Approve & run";
pub const VIEW_EDIT: &str = "View & edit";
pub const EDIT_PLAN: &str = "Edit plan";
pub const KEEP_PLANNING: &str = "Revise";
pub const YES_AUTO: &str = "Auto-accept edits";
pub const YES_ASK: &str = "Approve each edit";
pub const KEEP: &str = "Revise";
pub const DONE: &str = "Done";
pub const CANCEL: &str = "Cancel";
pub const ADD: &str = "Add step";
pub const REJECTED: &str = "Plan discarded";

/// Default number of steps painted inline before folding into "Show all N steps".
pub const INLINE_STEP_LIMIT: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DrawerMode {
    #[default]
    Preview,
    Edit,
    Diff,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskLevel {
    #[default]
    Low,
    Medium,
    High,
}

impl RiskLevel {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "high" => Self::High,
            "medium" | "med" => Self::Medium,
            _ => Self::Low,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Low => "Low risk",
            Self::Medium => "Medium risk",
            Self::High => "High risk",
        }
    }

    pub fn cycle(self) -> Self {
        match self {
            Self::Low => Self::Medium,
            Self::Medium => Self::High,
            Self::High => Self::Low,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Read,
    Edit,
    Run,
    Verify,
    Other,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Edit => "edit",
            Self::Run => "run",
            Self::Verify => "verify",
            Self::Other => "other",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "read" => Self::Read,
            "edit" => Self::Edit,
            "run" => Self::Run,
            "verify" => Self::Verify,
            _ => Self::Other,
        }
    }

    pub fn cycle(self) -> Self {
        match self {
            Self::Read => Self::Edit,
            Self::Edit => Self::Run,
            Self::Run => Self::Verify,
            Self::Verify => Self::Other,
            Self::Other => Self::Read,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifyItem {
    pub target: String,
    pub check: String,
    #[serde(default)]
    pub protected: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionNote {
    pub question: String,
    pub answer: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnnotationKind {
    #[default]
    Change,
    Question,
    Keep,
    Note,
}

impl AnnotationKind {
    pub const ALL: [Self; 4] = [Self::Change, Self::Question, Self::Keep, Self::Note];

    pub fn label(self) -> &'static str {
        match self {
            Self::Change => "Change",
            Self::Question => "Question",
            Self::Keep => "Keep",
            Self::Note => "Note",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "key", rename_all = "snake_case")]
pub enum AnnotationAnchor {
    Step(String),
    Section(String),
}

impl AnnotationAnchor {
    pub fn display_label(&self, steps: &[EditStep]) -> String {
        match self {
            Self::Step(id) => steps
                .iter()
                .position(|s| &s.id == id)
                .map(|ix| format!("Step {} ({})", ix + 1, steps[ix].title))
                .unwrap_or_else(|| format!("Step {id}")),
            Self::Section(name) => format!("Section: {name}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanAnnotation {
    pub id: String,
    pub anchor: AnnotationAnchor,
    #[serde(default)]
    pub kind: AnnotationKind,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub id: String,
    pub title: String,
    pub kind: Kind,
    pub targets: Vec<String>,
    pub detail: String,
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
    pub plan_id: Option<String>,
    pub version: u32,
    pub parent_row_id: Option<String>,
    pub title: String,
    pub summary: String,
    pub risk: RiskLevel,
    pub steps: Vec<Step>,
    pub verification: Vec<VerifyItem>,
    pub decisions: Vec<DecisionNote>,
    pub out_of_scope: Vec<String>,
    pub detail_md: String,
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
            .enumerate()
            .filter_map(|(ix, step)| {
                let title = step
                    .get("title")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())?
                    .to_string();
                let id = step
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("s{}", ix + 1));
                let kind = Kind::parse(step.get("kind").and_then(Value::as_str).unwrap_or("other"));
                let detail = step
                    .get("detail")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("")
                    .to_string();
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
                    id,
                    title,
                    kind,
                    targets,
                    detail,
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
        let opt_text = |key: &str| {
            spec.get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        let out_of_scope = spec
            .get("out_of_scope")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()))
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let verification = spec
            .get("verification")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| {
                        let target = item
                            .get("target")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())?
                            .to_string();
                        let check = item
                            .get("check")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())?
                            .to_string();
                        let protected = item
                            .get("protected")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        Some(VerifyItem {
                            target,
                            check,
                            protected,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let decisions = spec
            .get("decisions")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| {
                        let question = item
                            .get("question")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())?
                            .to_string();
                        let answer = item
                            .get("answer")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())?
                            .to_string();
                        Some(DecisionNote { question, answer })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Some(Self {
            plan_id: opt_text("plan_id"),
            version: spec
                .get("version")
                .and_then(Value::as_u64)
                .filter(|&v| v >= 1)
                .unwrap_or(1) as u32,
            parent_row_id: opt_text("parent_row_id"),
            title: title.to_string(),
            summary: text("summary"),
            risk: RiskLevel::parse(spec.get("risk").and_then(Value::as_str).unwrap_or("low")),
            steps,
            verification,
            decisions,
            out_of_scope,
            detail_md: text("detail_md"),
            footer: text("footer"),
        })
    }

    /// Export the plan (with optional user edits and annotations) as clean Markdown.
    pub fn to_markdown(&self, state: Option<&CardState>) -> String {
        let title = state
            .map(|s| s.title.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&self.title);
        let summary = state.map(|s| s.summary.as_str()).unwrap_or(&self.summary);
        let risk = state.map(|s| s.risk).unwrap_or(self.risk);
        let steps: Vec<EditStep> = state
            .map(|s| s.steps.clone())
            .unwrap_or_else(|| self.steps.iter().map(EditStep::from).collect());
        let verification = state
            .map(|s| s.verification.as_slice())
            .unwrap_or(&self.verification);
        let out_of_scope = state
            .map(|s| s.out_of_scope.as_slice())
            .unwrap_or(&self.out_of_scope);
        let detail_md = state
            .map(|s| s.detail_md.as_str())
            .unwrap_or(&self.detail_md);
        let annotations = state
            .map(|s| s.annotations.as_slice())
            .unwrap_or(&[]);

        let mut md = format!("# {title}\n\n");
        md.push_str(&format!(
            "> Version {} · {}\n\n",
            self.version,
            risk.label()
        ));
        if !summary.trim().is_empty() {
            md.push_str(&format!("{}\n\n", summary.trim()));
        }
        if !self.decisions.is_empty() {
            md.push_str("## Aligned Decisions\n\n");
            for d in &self.decisions {
                md.push_str(&format!("- **{}**: {}\n", d.question, d.answer));
            }
            md.push('\n');
        }
        if !detail_md.trim().is_empty() {
            md.push_str("## Design & Details\n\n");
            md.push_str(detail_md.trim());
            md.push_str("\n\n");
        }
        md.push_str("## Steps\n\n");
        for (ix, step) in steps.iter().enumerate() {
            md.push_str(&format!(
                "{}. **[{}]** {}\n",
                ix + 1,
                step.kind.as_str(),
                step.title
            ));
            if !step.targets.is_empty() {
                md.push_str(&format!(
                    "   - Targets: {}\n",
                    step.targets
                        .iter()
                        .map(|t| format!("`{t}`"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
            if !step.detail.trim().is_empty() {
                md.push_str(&format!("   - Details: {}\n", step.detail.trim()));
            }
            if !step.note.trim().is_empty() {
                md.push_str(&format!("   - Note: {}\n", step.note.trim()));
            }
        }
        md.push('\n');
        if !verification.is_empty() {
            md.push_str("## Verification & Protected Controls\n\n");
            for item in verification {
                let tag = if item.protected { " [protected]" } else { "" };
                md.push_str(&format!("- [ ] `{}`{tag}: {}\n", item.target, item.check));
            }
            md.push('\n');
        }
        if !out_of_scope.is_empty() {
            md.push_str("## Out of Scope\n\n");
            for item in out_of_scope {
                md.push_str(&format!("- {item}\n"));
            }
            md.push('\n');
        } else if !self.footer.trim().is_empty() {
            md.push_str(&format!("## Notes\n\n{}\n\n", self.footer.trim()));
        }
        if !annotations.is_empty() {
            md.push_str("## Review Annotations\n\n");
            for ann in annotations {
                md.push_str(&format!(
                    "- **[{}]** {}: {}\n",
                    ann.kind.label(),
                    ann.anchor.display_label(&steps),
                    ann.body.trim()
                ));
            }
            md.push('\n');
        }
        md
    }
}

/// One step as the user left it, including a note, detail, and retitle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditStep {
    #[serde(default)]
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub note: String,
    pub kind: Kind,
    #[serde(default)]
    pub targets: Vec<String>,
}

impl From<&Step> for EditStep {
    fn from(step: &Step) -> Self {
        Self {
            id: step.id.clone(),
            title: step.title.clone(),
            detail: step.detail.clone(),
            note: String::new(),
            kind: step.kind,
            targets: step.targets.clone(),
        }
    }
}

impl EditStep {
    pub fn detail(&self) -> String {
        Step {
            id: self.id.clone(),
            title: self.title.clone(),
            kind: self.kind,
            targets: self.targets.clone(),
            detail: self.detail.clone(),
        }
        .detail()
    }
}

/// Persisted virtual draft for a plan card (saved inside `SessionDoc`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanDraft {
    pub title: String,
    pub summary: String,
    #[serde(default)]
    pub risk: RiskLevel,
    pub steps: Vec<EditStep>,
    #[serde(default)]
    pub verification: Vec<VerifyItem>,
    #[serde(default)]
    pub out_of_scope: Vec<String>,
    #[serde(default)]
    pub detail_md: String,
    #[serde(default)]
    pub annotations: Vec<PlanAnnotation>,
    #[serde(default)]
    pub workspace_path: Option<String>,
    #[serde(default)]
    pub fresh_context: bool,
    #[serde(default)]
    pub mode: ApprovalMode,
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
    if matches!(kind, Kind::Run) {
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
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

    pub fn short_label(self) -> &'static str {
        match self {
            Self::AutoEdit => "Auto-edit",
            Self::Ask => "Ask each",
            Self::Bypass => "Bypass",
        }
    }

    pub fn detail(self) -> &'static str {
        match self {
            Self::AutoEdit => "Edits run automatically; commands ask",
            Self::Ask => "Prompts before every edit and command",
            Self::Bypass => "Runs all edits and commands without asking",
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

/// Edits, annotations, and phase for one card. Inputs are keyed by step id
/// so adding, removing, or reordering never wipes unrelated focus/undo state.
#[derive(Clone, PartialEq)]
pub struct CardState {
    pub phase: Phase,
    pub title: String,
    pub summary: String,
    pub risk: RiskLevel,
    pub steps: Vec<EditStep>,
    pub verification: Vec<VerifyItem>,
    pub out_of_scope: Vec<String>,
    pub detail_md: String,
    pub annotations: Vec<PlanAnnotation>,
    pub workspace_path: Option<String>,
    pub expanded: bool,
    pub show_all_steps: bool,
    pub drag_from: Option<usize>,
    pub drag_over: Option<usize>,
    /// Keyed by step id so editing unrelated steps keeps focus & undo state intact.
    pub title_inputs: HashMap<String, Entity<InputState>>,
    pub note_inputs: HashMap<String, Entity<InputState>>,
    pub edit_backup: Option<PlanDraft>,
    pub validation_error: Option<String>,
    pub fade: u64,
    pub manual: bool,
    pub mode: ApprovalMode,
    pub fresh_context: bool,
    pub show_mode_menu: bool,
    pub show_overflow_menu: bool,
    pub dirty: bool,
    pub saved_flash: u64,
    pub expanded_targets: HashSet<usize>,
    /// True only when this card arrived live in the current session (gates stagger).
    pub live_enter: bool,
    /// Live post-approval step progress `(done, total)` synced from `composer_todo`.
    pub progress: Option<(usize, usize)>,
    /// Optional diff badge `(added, removed)` against previous revision.
    pub diff_badge: Option<(usize, usize)>,
}

impl CardState {
    pub fn from_plan(plan: &Plan, phase: Phase) -> Self {
        Self::from_plan_with_mode(plan, phase, ApprovalMode::AutoEdit)
    }

    pub fn from_plan_with_mode(plan: &Plan, phase: Phase, mode: ApprovalMode) -> Self {
        Self {
            phase,
            title: plan.title.clone(),
            summary: plan.summary.clone(),
            risk: plan.risk,
            steps: plan.steps.iter().map(EditStep::from).collect(),
            verification: plan.verification.clone(),
            out_of_scope: plan.out_of_scope.clone(),
            detail_md: plan.detail_md.clone(),
            annotations: Vec::new(),
            workspace_path: None,
            expanded: false,
            show_all_steps: false,
            drag_from: None,
            drag_over: None,
            title_inputs: HashMap::new(),
            note_inputs: HashMap::new(),
            edit_backup: None,
            validation_error: None,
            fade: 0,
            manual: mode == ApprovalMode::Ask,
            mode,
            fresh_context: false,
            show_mode_menu: false,
            show_overflow_menu: false,
            dirty: false,
            saved_flash: 0,
            expanded_targets: HashSet::new(),
            live_enter: false,
            progress: None,
            diff_badge: None,
        }
    }

    pub fn set_mode(&mut self, mode: ApprovalMode) {
        self.mode = mode;
        self.manual = mode == ApprovalMode::Ask;
    }

    pub fn to_draft(&self) -> PlanDraft {
        PlanDraft {
            title: self.title.clone(),
            summary: self.summary.clone(),
            risk: self.risk,
            steps: self.steps.clone(),
            verification: self.verification.clone(),
            out_of_scope: self.out_of_scope.clone(),
            detail_md: self.detail_md.clone(),
            annotations: self.annotations.clone(),
            workspace_path: self.workspace_path.clone(),
            fresh_context: self.fresh_context,
            mode: self.mode,
        }
    }

    pub fn apply_draft(&mut self, draft: PlanDraft) {
        self.title = draft.title;
        self.summary = draft.summary;
        self.risk = draft.risk;
        self.steps = draft.steps;
        self.verification = draft.verification;
        self.out_of_scope = draft.out_of_scope;
        self.detail_md = draft.detail_md;
        self.annotations = draft.annotations;
        self.workspace_path = draft.workspace_path;
        self.fresh_context = draft.fresh_context;
        self.set_mode(draft.mode);
    }

    pub fn has_edits_vs(&self, plan: &Plan) -> bool {
        if self.title != plan.title
            || self.summary != plan.summary
            || self.risk != plan.risk
            || self.detail_md != plan.detail_md
            || self.out_of_scope != plan.out_of_scope
            || self.verification != plan.verification
            || self.steps.len() != plan.steps.len()
        {
            return true;
        }
        self.steps.iter().zip(&plan.steps).any(|(e, s)| {
            e.title != s.title
                || e.kind != s.kind
                || e.targets != s.targets
                || e.detail != s.detail
                || !e.note.trim().is_empty()
        })
    }

    pub fn close_menus(&mut self) -> bool {
        let had = self.show_mode_menu || self.show_overflow_menu;
        self.show_mode_menu = false;
        self.show_overflow_menu = false;
        had
    }

    pub fn unique_step_count_label(&self) -> (usize, usize) {
        let mut files = HashSet::new();
        let mut cmds = 0usize;
        for step in &self.steps {
            if step.kind == Kind::Run {
                cmds += step.targets.len().max(1);
            } else {
                for t in &step.targets {
                    files.insert(t.as_str());
                }
            }
        }
        (files.len(), cmds)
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
    #[serde(default)]
    pub verification: Vec<VerifyItem>,
    #[serde(default)]
    pub out_of_scope: Vec<String>,
    #[serde(default)]
    pub detail_md: String,
    #[serde(default)]
    pub notes: Vec<PlanAnnotation>,
    pub footer: String,
}

impl ApprovedPlan {
    const PREFIX: &str = "Implement the approved plan below. Execute the steps in order and use the notes, verification targets, and annotations as scope.\n\n";
    const LEGACY_PREFIX: &str = "Implement the approved plan below. Execute the steps in order and use the notes and targets as scope.\n\n";

    pub fn new(row_id: &str, plan: &Plan, steps: &[EditStep]) -> Self {
        Self {
            row_id: row_id.into(),
            title: plan.title.clone(),
            summary: plan.summary.clone(),
            steps: steps.to_vec(),
            verification: plan.verification.clone(),
            out_of_scope: plan.out_of_scope.clone(),
            detail_md: plan.detail_md.clone(),
            notes: Vec::new(),
            footer: plan.footer.clone(),
        }
    }

    pub fn from_card(row_id: &str, plan: &Plan, card: &CardState, include_notes: bool) -> Self {
        Self {
            row_id: row_id.into(),
            title: if card.title.trim().is_empty() {
                plan.title.clone()
            } else {
                card.title.clone()
            },
            summary: card.summary.clone(),
            steps: card.steps.clone(),
            verification: card.verification.clone(),
            out_of_scope: card.out_of_scope.clone(),
            detail_md: card.detail_md.clone(),
            notes: if include_notes {
                card.annotations.clone()
            } else {
                Vec::new()
            },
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
        let body = text
            .strip_prefix(Self::PREFIX)
            .or_else(|| text.strip_prefix(Self::LEGACY_PREFIX))?;
        let plan: Self = serde_json::from_str(body).ok()?;
        (!plan.row_id.is_empty() && !plan.steps.is_empty()).then_some(plan)
    }

    pub fn card_state(self) -> CardState {
        let mut state = CardState {
            phase: Phase::Approved,
            title: self.title,
            summary: self.summary,
            risk: RiskLevel::Low,
            steps: self.steps,
            verification: self.verification,
            out_of_scope: self.out_of_scope,
            detail_md: self.detail_md,
            annotations: self.notes,
            workspace_path: None,
            expanded: false,
            show_all_steps: false,
            drag_from: None,
            drag_over: None,
            title_inputs: HashMap::new(),
            note_inputs: HashMap::new(),
            edit_backup: None,
            validation_error: None,
            fade: 0,
            manual: false,
            mode: ApprovalMode::AutoEdit,
            fresh_context: false,
            show_mode_menu: false,
            show_overflow_menu: false,
            dirty: false,
            saved_flash: 0,
            expanded_targets: HashSet::new(),
            live_enter: false,
            progress: None,
            diff_badge: None,
        };
        state.fade = 0;
        state
    }
}

/// Format inline review annotations into a structured revision prompt.
pub fn format_annotations_prompt(
    title: &str,
    version: u32,
    annotations: &[PlanAnnotation],
    steps: &[EditStep],
) -> String {
    let mut out = format!(
        "Revise plan \"{title}\" (v{version}) to address every comment below. Keep Plan mode on and emit v{} via `keel-ui__show_plan`:\n\n",
        version + 1
    );
    for (ix, ann) in annotations.iter().enumerate() {
        out.push_str(&format!(
            "{}. [{}] {}: {}\n",
            ix + 1,
            ann.kind.label(),
            ann.anchor.display_label(steps),
            ann.body.trim()
        ));
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffKind {
    Same,
    Added,
    Removed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: DiffKind,
    pub text: String,
}

/// Compact LCS line diff for comparing plan revisions or user edits vs agent draft.
pub fn line_diff(before: &str, after: &str) -> Vec<DiffLine> {
    let a: Vec<&str> = before.lines().collect();
    let b: Vec<&str> = after.lines().collect();
    let (n, m) = (a.len(), b.len());
    // Cap table size for extremely large specs so rendering stays instantaneous.
    if n.saturating_mul(m) > 250_000 {
        let mut out = Vec::with_capacity(n + m);
        for line in a {
            out.push(DiffLine {
                kind: DiffKind::Removed,
                text: line.to_string(),
            });
        }
        for line in b {
            out.push(DiffLine {
                kind: DiffKind::Added,
                text: line.to_string(),
            });
        }
        return out;
    }
    let mut dp = vec![vec![0usize; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i][j] = if a[i] == b[j] {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }
    let mut out = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if a[i] == b[j] {
            out.push(DiffLine {
                kind: DiffKind::Same,
                text: a[i].to_string(),
            });
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            out.push(DiffLine {
                kind: DiffKind::Removed,
                text: a[i].to_string(),
            });
            i += 1;
        } else {
            out.push(DiffLine {
                kind: DiffKind::Added,
                text: b[j].to_string(),
            });
            j += 1;
        }
    }
    while i < n {
        out.push(DiffLine {
            kind: DiffKind::Removed,
            text: a[i].to_string(),
        });
        i += 1;
    }
    while j < m {
        out.push(DiffLine {
            kind: DiffKind::Added,
            text: b[j].to_string(),
        });
        j += 1;
    }
    out
}

/// Count `(added, removed)` lines between two rendered plan Markdown documents.
pub fn diff_counts(before: &str, after: &str) -> (usize, usize) {
    let mut added = 0;
    let mut removed = 0;
    for line in line_diff(before, after) {
        match line.kind {
            DiffKind::Added => added += 1,
            DiffKind::Removed => removed += 1,
            DiffKind::Same => {}
        }
    }
    (added, removed)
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
            "state: editing\nsteps: {}\n{DONE}\n{ADD}\n{buttons}\n{APPROVE_RUN}\n{VIEW_EDIT}\n{KEEP_PLANNING}",
            titles.join(" | ")
        ),
        other => format!(
            "state: {}\ntitle: {}\nsteps: {}\n{buttons}\n{APPROVE_RUN}\n{VIEW_EDIT}\n{KEEP_PLANNING}",
            other.name(),
            plan.title,
            titles.join(" | ")
        ),
    }
}

pub fn sample_plan() -> Plan {
    Plan::from_spec(&serde_json::json!({
        "component": "plan",
        "plan_id": "sample-param-audit",
        "version": 1,
        "title": "Implement parameter management and audit service",
        "summary": "Refactor employee parameter usecases to domain-driven design, add validation pipelines, and verify database consistency.",
        "risk": "medium",
        "decisions": [
            {"question": "Audit storage", "answer": "Write audit rows in the same DB transaction as parameter updates."},
            {"question": "Legacy export API", "answer": "Preserve existing JSON response schema byte-for-byte."}
        ],
        "out_of_scope": [
            "Database schema migrations",
            "Frontend bindings",
            "External API documentation"
        ],
        "verification": [
            {"target": "app/employee_parameter/usecase/...", "check": "`go test -v ./app/employee_parameter/usecase/...` passes", "protected": false},
            {"target": "Export response schema", "check": "Existing export JSON payload remains unchanged", "protected": true}
        ],
        "detail_md": "## Goal & Alignment\nAlign CRUD, query, and export usecases behind clean domain validation while keeping the legacy export contract stable.\n\n## Codebase Findings\n- `employee_parameter_crud_usecase.go` mixes validation and persistence directly.\n- `employee_parameter_export_usecase.go` expects the existing column ordering.\n\n## Approach\n1. Extract pure validation functions before editing handlers.\n2. Emit transactional audit events for create/update/delete paths.\n3. Verify with existing Go and UI test suites.\n\n## Edge Cases & Risks\n- Empty batch payloads must return a validation error without writing audit logs.\n- Rollback leaves no orphaned audit record on DB write failure.",
        "steps": [
            {
                "id": "s1",
                "title": "Analyze parameter domain usecase interfaces",
                "kind": "read",
                "detail": "Map all callers of CRUD and query interfaces.",
                "targets": [
                    "app/employee_parameter/usecase/employee_parameter_crud_usecase.go",
                    "app/employee_parameter/usecase/employee_parameter_query_usecase.go"
                ]
            },
            {
                "id": "s2",
                "title": "Extract parameter validation rules and repository methods",
                "kind": "read",
                "detail": "Identify shared invariants for batch and single updates.",
                "targets": [
                    "app/employee_parameter/usecase/employee_parameter_validation.go",
                    "app/employee_parameter/usecase/employee_parameter_repository.go"
                ]
            },
            {
                "id": "s3",
                "title": "Refactor CRUD and export parameter usecases",
                "kind": "edit",
                "detail": "Keep export response fields and ordering identical.",
                "targets": [
                    "app/employee_parameter/usecase/employee_parameter_crud_usecase.go",
                    "app/employee_parameter/usecase/employee_parameter_export_usecase.go",
                    "app/employee_parameter/usecase/employee_parameter_batch_usecase.go",
                    "app/employee_parameter/usecase/employee_parameter_helper.go"
                ]
            },
            {
                "id": "s4",
                "title": "Implement audit log tracking for parameter updates",
                "kind": "edit",
                "detail": "Write audit record inside the same DB transaction.",
                "targets": [
                    "app/employee_parameter/usecase/employee_parameter_audit_usecase.go",
                    "app/employee_parameter/usecase/employee_parameter_event_handler.go"
                ]
            },
            {
                "id": "s5",
                "title": "Update engine router and handler registrations",
                "kind": "edit",
                "targets": [
                    "crates/engine/src/genui.rs",
                    "crates/engine/src/lib.rs"
                ]
            },
            {
                "id": "s6",
                "title": "Update plan approval card and steps view",
                "kind": "edit",
                "targets": [
                    "crates/ui/src/plan.rs"
                ]
            },
            {
                "id": "s7",
                "title": "Execute parameter test suites",
                "kind": "run",
                "targets": [
                    "go test -v ./app/employee_parameter/usecase/..."
                ]
            },
            {
                "id": "s8",
                "title": "Verify UI integration test suite",
                "kind": "verify",
                "targets": [
                    "cargo t"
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

fn risk_dot(risk: RiskLevel, t: Tokens) -> Hsla {
    match risk {
        RiskLevel::Low => c(t.success).opacity(0.8),
        RiskLevel::Medium => c(t.warning),
        RiskLevel::High => c(t.danger),
    }
}

/// The concise inline plan card. `state` holds the user's edits, annotations, and view state.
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
    let title = state
        .map(|s| s.title.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&plan.title)
        .to_string();
    let summary = state
        .map(|s| s.summary.as_str())
        .unwrap_or(&plan.summary)
        .to_string();
    let risk = state.map(|s| s.risk).unwrap_or(plan.risk);
    let steps: Vec<EditStep> = state
        .map(|s| s.steps.clone())
        .unwrap_or_else(|| plan.steps.iter().map(EditStep::from).collect());
    let out_of_scope: &[String] = state
        .map(|s| s.out_of_scope.as_slice())
        .unwrap_or(&plan.out_of_scope);
    let verification_count = state
        .map(|s| s.verification.len())
        .unwrap_or(plan.verification.len());
    let ann_count = state.map_or(0, |s| s.annotations.len());
    let expanded = state.is_some_and(|s| s.expanded);
    let show_all_steps = state.is_some_and(|s| s.show_all_steps);
    let live_enter = state.is_some_and(|s| s.live_enter);
    let fade = state.map(|s| s.fade).unwrap_or(0);
    let collapsed = matches!(phase, Phase::Approved | Phase::Rejected) && !expanded;

    let (file_count, cmd_count) = {
        let mut files = HashSet::new();
        let mut cmds = 0usize;
        for step in &steps {
            if step.kind == Kind::Run {
                cmds += step.targets.len().max(1);
            } else {
                for target in &step.targets {
                    files.insert(target.as_str());
                }
            }
        }
        (files.len(), cmds)
    };

    let header: AnyElement = if collapsed {
        let line = if phase == Phase::Approved {
            match state.and_then(|s| s.progress) {
                Some((done, total)) if total > 0 && done >= total => {
                    format!("Plan completed · {done}/{total} steps")
                }
                Some((done, total)) if total > 0 => {
                    format!("Plan approved · v{} · {done}/{total} steps", plan.version)
                }
                _ => {
                    if plan.version > 1 {
                        format!("Plan approved · v{} · {} steps", plan.version, steps.len())
                    } else {
                        approved_line(steps.len())
                    }
                }
            }
        } else {
            REJECTED.to_string()
        };
        let toggle = on_action.clone();
        let toggle_key = on_action.clone();
        let open_drawer = on_action.clone();
        let (id, key_id, open_id) = (row_id.clone(), row_id.clone(), row_id.clone());
        let label = format!("{line}, expand plan");
        div()
            .h(zpx(38.))
            .pl(zpx(14.))
            .pr(zpx(10.))
            .flex()
            .flex_row()
            .items_center()
            .gap(zpx(8.))
            .child(
                div()
                    .id(SharedString::from(format!("plan-fold-{row_id}")))
                    .role(gpui::Role::Button)
                    .focusable()
                    .tab_stop(true)
                    .aria_label(label)
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(8.))
                    .cursor_pointer()
                    .text_color(if phase == Phase::Approved {
                        c(t.text_muted)
                    } else {
                        c(t.text_faint)
                    })
                    .text_size(zpx(13.))
                    .hover(|s| s.text_color(c(t.text)))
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
                    .child(if phase == Phase::Approved {
                        Icon::Check
                            .el(zpx(14.))
                            .text_color(c(t.success).opacity(0.85))
                    } else {
                        Icon::Close.el(zpx(13.)).text_color(c(t.text_faint))
                    })
                    .child(tnum(div().truncate()).child(line)),
            )
            .child(
                div()
                    .id(SharedString::from(format!("plan-receipt-open-{row_id}")))
                    .role(gpui::Role::Button)
                    .focusable()
                    .tab_stop(true)
                    .aria_label("View plan details")
                    .flex_none()
                    .h(zpx(24.))
                    .px_2()
                    .rounded(crate::style::r_sm())
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(4.))
                    .text_size(zpx(12.))
                    .text_color(c(t.text_muted))
                    .cursor_pointer()
                    .hover_fade(c(t.hover), None)
                    .hover(|s| s.text_color(c(t.text)))
                    .child("View plan")
                    .child(Icon::ArrowUpRight.el(zpx(12.)))
                    .on_click(move |_, _, cx| {
                        open_drawer(
                            RowAction::PlanOpenDrawer {
                                row_id: open_id.clone(),
                                mode: DrawerMode::Preview,
                            },
                            cx,
                        );
                    }),
            )
            .into_any_element()
    } else {
        let diff_chip = state.and_then(|s| s.diff_badge).filter(|&(a, r)| a > 0 || r > 0).map(
            |(added, removed)| {
                let open_diff = on_action.clone();
                let id = row_id.clone();
                tnum(
                    div()
                        .id(SharedString::from(format!("plan-diff-chip-{row_id}")))
                        .role(gpui::Role::Button)
                        .focusable()
                        .tab_stop(true)
                        .aria_label("Open plan diff")
                        .flex_none()
                        .h(zpx(18.))
                        .px_1p5()
                        .rounded(crate::style::r_sm())
                        .bg(c(t.surface))
                        .border_1()
                        .border_color(c(t.border).opacity(0.8))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(zpx(3.))
                        .text_size(zpx(11.))
                        .cursor_pointer()
                        .hover_fade(c(t.hover), None)
                        .child(div().text_color(c(t.success)).child(format!("+{added}")))
                        .child(div().text_color(c(t.danger)).child(format!("-{removed}")))
                        .on_click(move |_, _, cx| {
                            open_diff(
                                RowAction::PlanOpenDrawer {
                                    row_id: id.clone(),
                                    mode: DrawerMode::Diff,
                                },
                                cx,
                            );
                        }),
                )
            },
        );
        let badge_label = if plan.version > 1 {
            format!("Plan v{}", plan.version)
        } else {
            "Plan".to_string()
        };
        let dirty_badge = state.is_some_and(|s| s.dirty || s.has_edits_vs(plan)).then(|| {
            div()
                .flex_none()
                .h(zpx(18.))
                .px_1p5()
                .rounded(crate::style::r_sm())
                .bg(c(t.accent).opacity(0.12))
                .text_size(zpx(10.5))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(c(t.accent))
                .flex()
                .items_center()
                .child("Edited")
        });
        let ann_badge = (ann_count > 0).then(|| {
            div()
                .flex_none()
                .h(zpx(18.))
                .px_1p5()
                .rounded(crate::style::r_sm())
                .bg(c(t.warning).opacity(0.14))
                .text_size(zpx(10.5))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(c(t.warning))
                .flex()
                .items_center()
                .child(format!(
                    "{ann_count} {}",
                    if ann_count == 1 { "note" } else { "notes" }
                ))
        });

        div()
            .px(zpx(16.))
            .pt(zpx(12.))
            .pb(zpx(6.))
            .flex()
            .flex_col()
            .gap(zpx(5.))
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap(zpx(8.))
                    .child(
                        div()
                            .flex_none()
                            .mt(zpx(2.))
                            .child(Icon::ListChecks.el(zpx(14.)).text_color(c(t.accent))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(zpx(2.))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(zpx(6.))
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_size(zpx(11.5))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(c(t.accent))
                                            .child(badge_label),
                                    )
                                    .children(diff_chip)
                                    .children(dirty_badge)
                                    .children(ann_badge),
                            )
                            .child(
                                div()
                                    .id(SharedString::from(format!("plan-title-{row_id}")))
                                    .w_full()
                                    .min_w_0()
                                    .text_size(zpx(14.))
                                    .line_height(zpx(19.))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(c(t.text))
                                    .line_clamp(2)
                                    .keel_tooltip({
                                        let full = title.clone();
                                        move |_, cx| {
                                            cx.new(|_| crate::view::Tip::new(full.clone(), t))
                                                .into()
                                        }
                                    })
                                    .child(title),
                            ),
                    ),
            )
            .into_any_element()
    };

    let mut body: Vec<AnyElement> = Vec::new();
    if !collapsed {
        if !summary.is_empty() {
            body.push(
                div()
                    .px(zpx(16.))
                    .pb(zpx(6.))
                    .text_size(zpx(13.))
                    .line_height(zpx(18.5))
                    .text_color(c(t.text_muted))
                    .child(summary)
                    .into_any_element(),
            );
        }

        // Compact scannable stats strip
        let mut meta_parts = vec![format!(
            "{} {}",
            steps.len(),
            if steps.len() == 1 { "step" } else { "steps" }
        )];
        if file_count > 0 {
            meta_parts.push(format!(
                "{file_count} {}",
                if file_count == 1 { "file" } else { "files" }
            ));
        }
        if cmd_count > 0 {
            meta_parts.push(format!(
                "{cmd_count} {}",
                if cmd_count == 1 { "cmd" } else { "cmds" }
            ));
        }
        if verification_count > 0 {
            meta_parts.push(format!(
                "{verification_count} {}",
                if verification_count == 1 {
                    "check"
                } else {
                    "checks"
                }
            ));
        }
        body.push(
            tnum(
                div()
                    .px(zpx(16.))
                    .pb(zpx(10.))
                    .border_b_1()
                    .border_color(c(t.border).opacity(0.6))
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap(zpx(8.))
                    .text_size(zpx(11.5))
                    .text_color(c(t.text_faint)),
            )
            .child(meta_parts.join(" · "))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(4.))
                    .child(
                        div()
                            .size(zpx(6.))
                            .rounded_full()
                            .bg(risk_dot(risk, t)),
                    )
                    .child(
                        div()
                            .text_color(c(t.text_muted))
                            .child(risk.label()),
                    ),
            )
            .into_any_element(),
        );

        // Concise step list: fold past INLINE_STEP_LIMIT when not editing.
        let fold_steps = phase != Phase::Editing && steps.len() > INLINE_STEP_LIMIT + 1;
        let visible_len = if fold_steps && !show_all_steps {
            INLINE_STEP_LIMIT
        } else {
            steps.len()
        };

        let mut steps_box = div().pt(zpx(8.)).pb(zpx(2.)).flex().flex_col();
        for (ix, step) in steps.iter().take(visible_len).enumerate() {
            steps_box = steps_box.child(step_row(
                &row_id,
                ix,
                steps.len(),
                step,
                phase,
                state,
                live_enter,
                reduced,
                on_action.clone(),
                t,
            ));
        }
        if fold_steps {
            let toggle = on_action.clone();
            let id = row_id.clone();
            let remaining = steps.len() - INLINE_STEP_LIMIT;
            steps_box = steps_box.child(
                div()
                    .id(SharedString::from(format!("plan-steps-toggle-{row_id}")))
                    .role(gpui::Role::Button)
                    .focusable()
                    .tab_stop(true)
                    .mx(zpx(16.))
                    .mt(zpx(4.))
                    .mb(zpx(4.))
                    .h(zpx(26.))
                    .px_2()
                    .rounded(crate::style::r_sm())
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(5.))
                    .text_size(zpx(12.))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(c(t.accent))
                    .cursor_pointer()
                    .hover_fade(c(t.hover), None)
                    .child(if show_all_steps {
                        Icon::ChevronDown.el(zpx(12.))
                    } else {
                        Icon::ArrowDown.el(zpx(12.))
                    })
                    .child(if show_all_steps {
                        "Show fewer steps".to_string()
                    } else {
                        format!("Show all {} steps (+{remaining} more)", steps.len())
                    })
                    .on_click(move |_, _, cx| {
                        toggle(RowAction::PlanToggleSteps { row_id: id.clone() }, cx);
                    }),
            );
        }
        let steps_el: AnyElement = if fold_steps {
            let ms = if show_all_steps {
                FOLD_OPEN.as_millis() as u64
            } else {
                FOLD_CLOSE.as_millis() as u64
            };
            steps_box
                .with_animation(
                    SharedString::from(format!("plan-steps-fold-{row_id}-{show_all_steps}")),
                    once(ms, reduced, if show_all_steps { ease_out_strong } else { ease_out }),
                    |el, p| el.opacity(0.45 + 0.55 * p),
                )
                .into_any_element()
        } else {
            steps_box.into_any_element()
        };
        body.push(steps_el);

        if phase == Phase::Editing
            && let Some(err) = state.and_then(|s| s.validation_error.as_deref())
        {
            body.push(
                div()
                    .mx(zpx(16.))
                    .mt(zpx(6.))
                    .px_2p5()
                    .py_1p5()
                    .rounded(crate::style::r_sm())
                    .bg(c(t.danger).opacity(0.1))
                    .border_1()
                    .border_color(c(t.danger).opacity(0.35))
                    .text_size(zpx(12.))
                    .text_color(c(t.danger))
                    .child(err.to_string())
                    .into_any_element(),
            );
        }

        if phase != Phase::Editing {
            if !out_of_scope.is_empty() {
                body.push(
                    plan_footer("Out of scope", out_of_scope.join(", "), t).into_any_element(),
                );
            } else if !plan.footer.is_empty() {
                body.push(plan_footer("Notes", plan.footer.clone(), t).into_any_element());
            }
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

    let inner = if collapsed && fade > 0 {
        inner
            .with_animation(
                SharedString::from(format!("plan-collapse-{row_id}-{fade}")),
                once(FOLD_CLOSE.as_millis() as u64, reduced, ease_out),
                |el, d| el.opacity(0.4 + 0.6 * d),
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

fn plan_footer(heading: &'static str, value: String, t: Tokens) -> gpui::Div {
    plan_footer_column(div())
        .child(
            div()
                .text_color(c(t.text_muted))
                .font_weight(gpui::FontWeight::MEDIUM)
                .child(heading),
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
        .pt(zpx(10.))
        .flex()
        .flex_col()
        .items_stretch()
        .gap(zpx(3.))
        .text_size(zpx(12.))
}

fn plan_footer_value<E: Styled>(element: E) -> E {
    element.w_full().min_w_0().whitespace_normal()
}

#[allow(clippy::too_many_arguments)]
fn step_row(
    row_id: &str,
    ix: usize,
    total_steps: usize,
    step: &EditStep,
    phase: Phase,
    state: Option<&CardState>,
    live_enter: bool,
    reduced: bool,
    on_action: OnRowAction,
    t: Tokens,
) -> AnyElement {
    let ann_count = state.map_or(0, |s| {
        s.annotations
            .iter()
            .filter(|a| matches!(&a.anchor, AnnotationAnchor::Step(id) if id == &step.id))
            .count()
    });
    let row = div()
        .px(zpx(16.))
        .py(zpx(4.5))
        .flex()
        .flex_row()
        .items_start()
        .gap(zpx(10.))
        .when(
            phase == Phase::Editing && state.and_then(|s| s.drag_over) == Some(ix),
            |d| d.border_t_2().border_color(c(t.accent)),
        )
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
            total_steps,
            step,
            ann_count,
            phase,
            state,
            reduced,
            on_action.clone(),
            t,
        ))
        .when(phase == Phase::Editing, |d| {
            let (id_up, id_dn, id_del) =
                (row_id.to_string(), row_id.to_string(), row_id.to_string());
            let (act_up, act_dn, act_del) =
                (on_action.clone(), on_action.clone(), on_action.clone());
            d.child(
                div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(2.))
                    .child(
                        div()
                            .id(SharedString::from(format!("plan-up-{row_id}-{ix}")))
                            .role(gpui::Role::Button)
                            .aria_label(format!("Move step {} up", ix + 1))
                            .size(zpx(22.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(crate::style::r_sm())
                            .text_color(if ix > 0 {
                                c(t.text_muted)
                            } else {
                                c(t.text_faint).opacity(0.4)
                            })
                            .when(ix > 0, |b| {
                                b.focusable()
                                    .tab_stop(true)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(c(t.hover)).text_color(c(t.text)))
                                    .on_click(move |_, _, cx| {
                                        act_up(
                                            RowAction::PlanMove {
                                                row_id: id_up.clone(),
                                                from: ix,
                                                to: ix - 1,
                                            },
                                            cx,
                                        );
                                    })
                            })
                            .child(Icon::Send.el(zpx(12.))),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("plan-dn-{row_id}-{ix}")))
                            .role(gpui::Role::Button)
                            .aria_label(format!("Move step {} down", ix + 1))
                            .size(zpx(22.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(crate::style::r_sm())
                            .text_color(if ix + 1 < total_steps {
                                c(t.text_muted)
                            } else {
                                c(t.text_faint).opacity(0.4)
                            })
                            .when(ix + 1 < total_steps, |b| {
                                b.focusable()
                                    .tab_stop(true)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(c(t.hover)).text_color(c(t.text)))
                                    .on_click(move |_, _, cx| {
                                        act_dn(
                                            RowAction::PlanMove {
                                                row_id: id_dn.clone(),
                                                from: ix,
                                                to: ix + 1,
                                            },
                                            cx,
                                        );
                                    })
                            })
                            .child(Icon::ArrowDown.el(zpx(12.))),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("plan-del-{row_id}-{ix}")))
                            .role(gpui::Role::Button)
                            .focusable()
                            .tab_stop(true)
                            .aria_label(format!("Delete step {}: {}", ix + 1, step.title))
                            .size(zpx(22.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(crate::style::r_sm())
                            .cursor_pointer()
                            .text_color(c(t.text_faint))
                            .hover(|s| s.text_color(c(t.danger)).bg(c(t.hover)))
                            .child(Icon::Trash.el(zpx(13.)))
                            .on_click(move |_, _, cx| {
                                act_del(
                                    RowAction::PlanDelete {
                                        row_id: id_del.clone(),
                                        index: ix,
                                    },
                                    cx,
                                );
                            }),
                    ),
            )
        });

    if live_enter && !reduced && phase != Phase::Editing {
        let delay = (ix as u64).saturating_mul(30).min(150);
        let total = 160 + delay;
        row.with_animation(
            SharedString::from(format!("plan-step-{row_id}-{ix}")),
            once(total, false, move |p| {
                let hold = delay as f32 / total as f32;
                if p <= hold {
                    0.
                } else {
                    ease_out((p - hold) / (1. - hold))
                }
            }),
            |el, d| el.opacity(d).relative().top(zpx(4. * (1. - d))),
        )
        .into_any_element()
    } else {
        row.into_any_element()
    }
}

#[allow(clippy::too_many_arguments)]
fn step_body(
    row_id: &str,
    ix: usize,
    _total_steps: usize,
    step: &EditStep,
    ann_count: usize,
    phase: Phase,
    state: Option<&CardState>,
    reduced: bool,
    on_action: OnRowAction,
    t: Tokens,
) -> gpui::Div {
    if phase == Phase::Editing {
        let title = state.and_then(|s| s.title_inputs.get(&step.id)).cloned();
        let note = state.and_then(|s| s.note_inputs.get(&step.id)).cloned();
        let (kind_id, kind_act) = (row_id.to_string(), on_action.clone());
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
                            .aria_label(format!("Drag to reorder step {}", ix + 1))
                            .h(zpx(24.))
                            .px(zpx(3.))
                            .flex()
                            .items_center()
                            .rounded(crate::style::r_sm())
                            .cursor_pointer()
                            .text_color(c(t.text_faint))
                            .hover(|s| s.bg(c(t.hover)).text_color(c(t.text)))
                            .child(Icon::ArrowUpDown.el(zpx(12.)))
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
                    .child(
                        div()
                            .id(SharedString::from(format!("plan-kind-{row_id}-{ix}")))
                            .role(gpui::Role::Button)
                            .focusable()
                            .tab_stop(true)
                            .aria_label(format!("Change step kind (currently {})", step.kind.as_str()))
                            .flex_none()
                            .h(zpx(22.))
                            .px_1p5()
                            .rounded(crate::style::r_sm())
                            .bg(c(t.surface))
                            .border_1()
                            .border_color(c(t.border))
                            .text_size(zpx(11.))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(c(t.text_muted))
                            .flex()
                            .items_center()
                            .cursor_pointer()
                            .hover(|s| s.bg(c(t.hover)).text_color(c(t.text)))
                            .child(step.kind.as_str())
                            .on_click(move |_, _, cx| {
                                kind_act(
                                    RowAction::PlanCycleKind {
                                        row_id: kind_id.clone(),
                                        index: ix,
                                    },
                                    cx,
                                );
                            }),
                    )
                    .child(editor(title, t).flex_1()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h(zpx(24.))
                    .px_2()
                    .flex()
                    .items_center()
                    .rounded(crate::style::r_sm())
                    .bg(c(t.input).opacity(0.6))
                    .border_1()
                    .border_color(c(t.border).opacity(0.45))
                    .text_size(zpx(12.))
                    .text_color(c(t.text_muted))
                    .children(note),
            );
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
        let label = if is_expanded {
            "less".to_string()
        } else {
            format!("+{} more", compacted.items.len() - 2)
        };
        let fg = if is_expanded {
            c(t.text_faint)
        } else {
            c(t.accent)
        };
        target_chips.push(
            div()
                .id(SharedString::from(format!("plan-more-{row_id}-{ix}")))
                .role(gpui::Role::Button)
                .focusable()
                .tab_stop(true)
                .aria_label(if is_expanded {
                    "Show fewer targets".to_string()
                } else {
                    format!("Show {} more targets", compacted.items.len() - 2)
                })
                .h(zpx(18.))
                .px_1p5()
                .flex()
                .items_center()
                .rounded(crate::style::r_sm())
                .text_size(zpx(11.))
                .text_color(fg)
                .bg(c(t.surface).opacity(0.75))
                .border_1()
                .border_color(c(t.border).opacity(0.6))
                .cursor_pointer()
                .hover_fade(c(t.hover), None)
                .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                .child(label)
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
                .flex()
                .flex_row()
                .items_center()
                .gap(zpx(6.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(zpx(13.))
                        .text_color(c(t.text))
                        .child(step.title.clone()),
                )
                .when(ann_count > 0, |d| {
                    d.child(
                        div()
                            .flex_none()
                            .px_1p5()
                            .h(zpx(16.))
                            .rounded(crate::style::r_sm())
                            .bg(c(t.warning).opacity(0.14))
                            .text_size(zpx(10.5))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(c(t.warning))
                            .flex()
                            .items_center()
                            .child(format!(
                                "{ann_count} {}",
                                if ann_count == 1 { "note" } else { "notes" }
                            )),
                    )
                }),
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
        .h(zpx(28.))
        .px_2()
        .flex()
        .items_center()
        .rounded(crate::style::r_md())
        .bg(c(t.input))
        .border_1()
        .border_color(c(t.border).opacity(0.7))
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
        .pb(zpx(14.))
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

fn menu_shadow(t: Tokens) -> Vec<gpui::BoxShadow> {
    vec![
        gpui::BoxShadow {
            color: gpui::Hsla {
                a: 0.2,
                ..c(t.shadow)
            },
            offset: gpui::point(zpx(0.), zpx(-6.)),
            blur_radius: zpx(18.),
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
    ]
}

fn actions(
    row_id: &str,
    phase: Phase,
    state: Option<&CardState>,
    reduced: bool,
    on_action: OnRowAction,
    t: Tokens,
) -> AnyElement {
    let enabled = phase == Phase::Ready;
    let editing = phase == Phase::Editing;
    let row = plan_action_row(div());

    if editing {
        let (done_id, cancel_id, add_id) =
            (row_id.to_string(), row_id.to_string(), row_id.to_string());
        let (done, cancel, add) = (on_action.clone(), on_action.clone(), on_action);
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
                    }),
            )
            .child(
                secondary(format!("plan-add-{row_id}"), ADD, true, t).on_click(
                    move |_, _, cx| {
                        add(
                            RowAction::PlanAdd {
                                row_id: add_id.clone(),
                            },
                            cx,
                        );
                    },
                ),
            )
            .child(
                tertiary(format!("plan-cancel-{row_id}"), CANCEL, true, t).on_click(
                    move |_, _, cx| {
                        cancel(
                            RowAction::PlanCancelEdit {
                                row_id: cancel_id.clone(),
                            },
                            cx,
                        );
                    },
                ),
            )
            .into_any_element();
    }

    let mode = state
        .map(|s| s.mode)
        .unwrap_or(ApprovalMode::AutoEdit);
    let manual = mode == ApprovalMode::Ask;
    let fresh_context = state.is_some_and(|s| s.fresh_context);
    let show_menu = state.is_some_and(|s| s.show_mode_menu);
    let show_overflow = state.is_some_and(|s| s.show_overflow_menu);
    let is_bypass = mode == ApprovalMode::Bypass;

    let (approve_id, menu_id) = (row_id.to_string(), row_id.to_string());
    let (do_approve, do_toggle_menu) = (on_action.clone(), on_action.clone());

    let split_dropdown_menu = (show_menu && enabled).then(|| {
        let fresh_id = row_id.to_string();
        let set_fresh = on_action.clone();
        let menu = div()
            .id(SharedString::from(format!("plan-mode-menu-{row_id}")))
            .role(gpui::Role::Menu)
            .aria_label("Approval mode")
            .w(zpx(284.))
            .rounded(crate::style::r_md())
            .bg(c(t.floating))
            .border_1()
            .border_color(c(t.border))
            .text_color(c(t.text))
            .shadow(menu_shadow(t))
            .p_1()
            .flex()
            .flex_col()
            .gap(zpx(2.))
            .occlude()
            .children(ApprovalMode::ALL.into_iter().map(|opt| {
                let active = opt == mode;
                let id = row_id.to_string();
                let act = on_action.clone();
                div()
                    .id(SharedString::from(format!("mode-{:?}-{row_id}", opt)))
                    .role(gpui::Role::MenuItem)
                    .focusable()
                    .tab_stop(true)
                    .aria_label(opt.label())
                    .px_2()
                    .py_1p5()
                    .rounded(crate::style::r_sm())
                    .flex()
                    .flex_row()
                    .items_start()
                    .justify_between()
                    .gap_2()
                    .cursor_pointer()
                    .when(active, |d| d.bg(c(t.hover)))
                    .hover(|s| s.bg(c(t.hover)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(zpx(1.))
                            .child(
                                div()
                                    .text_size(zpx(12.5))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(if opt == ApprovalMode::Bypass {
                                        c(t.danger)
                                    } else {
                                        c(t.text)
                                    })
                                    .child(opt.label()),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .whitespace_normal()
                                    .text_size(zpx(11.))
                                    .line_height(zpx(15.))
                                    .text_color(c(t.text_faint))
                                    .child(opt.detail()),
                            ),
                    )
                    .when(active, |d| {
                        d.child(
                            Icon::Check
                                .el(zpx(12.))
                                .mt(zpx(2.))
                                .flex_none()
                                .text_color(c(t.accent)),
                        )
                    })
                    .on_click(move |_, _, cx| {
                        act(
                            RowAction::PlanSetMode {
                                row_id: id.clone(),
                                mode: opt,
                            },
                            cx,
                        );
                    })
            }))
            .child(
                div()
                    .my_1()
                    .mx_1()
                    .h(zpx(1.))
                    .bg(c(t.border).opacity(0.7)),
            )
            .child(
                div()
                    .id(SharedString::from(format!("plan-fresh-ctx-{row_id}")))
                    .role(gpui::Role::MenuItem)
                    .focusable()
                    .tab_stop(true)
                    .aria_label("Run in fresh context")
                    .px_2()
                    .py_1p5()
                    .rounded(crate::style::r_sm())
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap_2()
                    .cursor_pointer()
                    .hover(|s| s.bg(c(t.hover)))
                    .child(
                        div()
                            .mt(zpx(2.))
                            .size(zpx(14.))
                            .flex_none()
                            .rounded(zpx(4.))
                            .border_1()
                            .border_color(if fresh_context {
                                c(t.accent)
                            } else {
                                c(t.border)
                            })
                            .bg(if fresh_context {
                                c(t.accent)
                            } else {
                                gpui::transparent_black()
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(c(t.text_on_accent))
                            .when(fresh_context, |d| d.child(Icon::Check.el(zpx(10.)))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(zpx(1.))
                            .child(
                                div()
                                    .text_size(zpx(12.5))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(c(t.text))
                                    .child("Run in fresh context"),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .whitespace_normal()
                                    .text_size(zpx(11.))
                                    .line_height(zpx(15.))
                                    .text_color(c(t.text_faint))
                                    .child("Clear research chatter and start clean from this plan"),
                            ),
                    )
                    .on_click(move |_, _, cx| {
                        set_fresh(
                            RowAction::PlanToggleFreshContext {
                                row_id: fresh_id.clone(),
                            },
                            cx,
                        );
                    }),
            );
        div()
            .absolute()
            .bottom(zpx(34.))
            .left_0()
            .child(menu.with_animation(
                SharedString::from(format!("plan-mode-pop-{row_id}")),
                once(POPOVER_IN.as_millis() as u64, reduced, ease_out_strong),
                |el, p| el.opacity(p).relative().top(zpx(4. * (1. - p))),
            ))
    });

    let primary_bg = if is_bypass { c(t.danger) } else { c(t.accent) };
    let primary_fg = c(t.text_on_accent);
    let approve_key_id = row_id.to_string();
    let menu_key_id = row_id.to_string();
    let (do_approve_key, do_toggle_menu_key) = (on_action.clone(), on_action.clone());

    let mode_tag = format!("· {}", mode.short_label());
    let split_primary = div()
        .relative()
        .flex()
        .flex_row()
        .items_center()
        .h(zpx(28.))
        .rounded(crate::style::r_md())
        .bg(primary_bg)
        .text_color(primary_fg)
        .text_size(zpx(12.5))
        .font_weight(gpui::FontWeight::MEDIUM)
        .when(!enabled, |d| d.opacity(0.4))
        .child(
            div()
                .id(SharedString::from(format!("plan-approve-{row_id}")))
                .role(gpui::Role::Button)
                .aria_label(format!("{APPROVE_RUN} ({})", mode.label()))
                .h_full()
                .pl_3()
                .pr_2p5()
                .flex()
                .flex_row()
                .items_center()
                .gap(zpx(5.))
                .when(enabled, |d| {
                    d.focusable()
                        .tab_stop(true)
                        .cursor_pointer()
                        .hover(|s| s.opacity(0.92))
                        .active(|s| s.opacity(crate::style::PRESS_OPACITY))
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
                        })
                })
                .child(APPROVE_RUN)
                .child(div().opacity(0.78).text_size(zpx(11.5)).child(mode_tag)),
        )
        .child(div().w(zpx(1.)).h(zpx(14.)).bg(primary_fg).opacity(0.25))
        .child(
            div()
                .id(SharedString::from(format!("plan-mode-btn-{row_id}")))
                .role(gpui::Role::Button)
                .aria_label(format!("Approval mode: {}", mode.label()))
                .h_full()
                .px_2()
                .flex()
                .items_center()
                .when(enabled, |d| {
                    d.focusable()
                        .tab_stop(true)
                        .cursor_pointer()
                        .hover(|s| s.opacity(0.9))
                        .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                        .keel_tooltip({
                            let tip = format!("Execution mode: {}", mode.label());
                            move |_, cx| cx.new(|_| crate::view::Tip::new(tip.clone(), t)).into()
                        })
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
                        })
                })
                .child(Icon::ChevronDown.el(zpx(11.))),
        )
        .children(split_dropdown_menu);

    let (view_id, do_view) = (row_id.to_string(), on_action.clone());
    let view_btn = secondary(format!("plan-edit-{row_id}"), VIEW_EDIT, enabled, t).when(
        enabled,
        |d| {
            d.on_click(move |_, _, cx| {
                do_view(
                    RowAction::PlanOpenDrawer {
                        row_id: view_id.clone(),
                        mode: DrawerMode::Preview,
                    },
                    cx,
                );
            })
        },
    );

    let (revise_id, do_revise) = (row_id.to_string(), on_action.clone());
    let ann_count = state.map_or(0, |s| s.annotations.len());
    let revise_label = if ann_count > 0 {
        format!("Send {ann_count} {}", if ann_count == 1 { "note" } else { "notes" })
    } else {
        KEEP_PLANNING.to_string()
    };
    let revise_btn =
        tertiary_dyn(format!("plan-keep-{row_id}"), revise_label, enabled, t).when(enabled, |d| {
            d.on_click(move |_, _, cx| {
                do_revise(
                    RowAction::PlanAsk {
                        row_id: revise_id.clone(),
                    },
                    cx,
                );
            })
        });

    let overflow_menu = (show_overflow && enabled).then(|| {
        let items: Vec<(&'static str, Icon, bool, RowAction)> = vec![
            (
                "Quick edit steps",
                Icon::PenLine,
                false,
                RowAction::PlanEdit {
                    row_id: row_id.to_string(),
                },
            ),
            (
                "Save to workspace (.md)",
                Icon::Folder,
                false,
                RowAction::PlanSaveWorkspace {
                    row_id: row_id.to_string(),
                },
            ),
            (
                "Copy Markdown",
                Icon::Copy,
                false,
                RowAction::PlanCopyMarkdown {
                    row_id: row_id.to_string(),
                },
            ),
            (
                "Discard plan",
                Icon::Trash,
                true,
                RowAction::PlanDiscard {
                    row_id: row_id.to_string(),
                },
            ),
        ];
        div()
            .absolute()
            .bottom(zpx(34.))
            .right_0()
            .child(
                div()
                    .id(SharedString::from(format!("plan-overflow-menu-{row_id}")))
                    .role(gpui::Role::Menu)
                    .w(zpx(210.))
                    .rounded(crate::style::r_md())
                    .bg(c(t.floating))
                    .border_1()
                    .border_color(c(t.border))
                    .shadow(menu_shadow(t))
                    .p_1()
                    .flex()
                    .flex_col()
                    .gap(zpx(1.))
                    .occlude()
                    .children(items.into_iter().map(|(label, icon, danger, act)| {
                        let on_action = on_action.clone();
                        div()
                            .id(SharedString::from(format!("plan-ovf-{label}-{row_id}")))
                            .role(gpui::Role::MenuItem)
                            .focusable()
                            .tab_stop(true)
                            .px_2()
                            .py_1p5()
                            .rounded(crate::style::r_sm())
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .text_size(zpx(12.5))
                            .text_color(if danger { c(t.danger) } else { c(t.text) })
                            .cursor_pointer()
                            .hover(|s| s.bg(c(t.hover)))
                            .child(icon.el(zpx(13.)))
                            .child(label)
                            .on_click(move |_, _, cx| {
                                on_action(act.clone(), cx);
                            })
                    }))
                    .with_animation(
                        SharedString::from(format!("plan-ovf-pop-{row_id}")),
                        once(POPOVER_IN.as_millis() as u64, reduced, ease_out_strong),
                        |el, p| el.opacity(p).relative().top(zpx(4. * (1. - p))),
                    ),
            )
    });

    let (ovf_id, toggle_ovf) = (row_id.to_string(), on_action.clone());
    let overflow_btn = div()
        .relative()
        .ml_auto()
        .flex_none()
        .child(
            div()
                .id(SharedString::from(format!("plan-ovf-btn-{row_id}")))
                .role(gpui::Role::Button)
                .aria_label("More plan actions")
                .size(zpx(28.))
                .rounded(crate::style::r_md())
                .flex()
                .items_center()
                .justify_center()
                .text_color(c(t.text_muted))
                .when(enabled, |d| {
                    d.focusable()
                        .tab_stop(true)
                        .cursor_pointer()
                        .hover_fade(c(t.hover), None)
                        .hover(|s| s.text_color(c(t.text)))
                        .on_click(move |_, _, cx| {
                            toggle_ovf(
                                RowAction::PlanToggleOverflowMenu {
                                    row_id: ovf_id.clone(),
                                },
                                cx,
                            );
                        })
                })
                .when(!enabled, |d| d.opacity(0.4))
                .child(Icon::Ellipsis.el(zpx(15.))),
        )
        .children(overflow_menu);

    row.child(whole_plan_action(split_primary))
        .child(view_btn)
        .child(revise_btn)
        .child(overflow_btn)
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
        .text_size(zpx(12.5))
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
        .text_size(zpx(12.5))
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
    tertiary_dyn(id, label.to_string(), enabled, t)
}

fn tertiary_dyn(
    id: String,
    label: String,
    enabled: bool,
    t: Tokens,
) -> gpui::Stateful<gpui::Div> {
    whole_plan_action(div().id(SharedString::from(id)))
        .role(gpui::Role::Button)
        .aria_label(label.clone())
        .h(zpx(28.))
        .px_2p5()
        .flex()
        .items_center()
        .rounded(crate::style::r_md())
        .text_size(zpx(12.5))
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
    use gpui::px;
    use serde_json::json;

    fn step(title: &str, note: &str) -> EditStep {
        EditStep {
            id: "s1".into(),
            title: title.into(),
            detail: String::new(),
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
        assert_eq!(compacted.items[0].display, "plan.rs");
        assert_eq!(compacted.items[1].display, "steps.rs");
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
        assert_eq!(compacted.items[0].display, "crud_usecase.go");
        assert_eq!(compacted.items[1].display, "query_usecase.go");
    }

    #[test]
    fn approval_snapshot_round_trips_the_edited_plan_and_annotations() {
        let plan = sample_plan();
        let steps = vec![
            EditStep {
                id: "s1".into(),
                title: "Updated step".into(),
                detail: "Keep existing signature".into(),
                note: "Keep the existing card shell.\nUse \"quotes\".".into(),
                kind: Kind::Edit,
                targets: vec!["ui/view/mod.rs".into(), "ui/view/extra.rs".into()],
            },
            step("Run the UI tests", ""),
        ];
        let snapshot = ApprovedPlan::new("message#ui-plan", &plan, &steps);
        let text = snapshot.execution_prompt();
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
        // Legacy prefix still replays
        let legacy_json = format!(
            "{}{}",
            ApprovedPlan::LEGACY_PREFIX,
            serde_json::to_string(&snapshot).unwrap()
        );
        assert!(
            ApprovedPlan::from_control_view(&serde_json::json!({
                "role":"control", "text": legacy_json
            }))
            .is_some()
        );
    }

    #[test]
    fn line_diff_counts_added_and_removed_lines() {
        let (added, removed) = diff_counts("a\nb\nc\n", "a\nb2\nc\nd\n");
        assert_eq!((added, removed), (2, 1));
    }

    #[test]
    fn from_spec_handles_new_and_legacy_fields() {
        assert!(Plan::from_spec(&json!({"component": "chart"})).is_none());
        assert!(Plan::from_spec(&json!({"component": "plan", "steps": []})).is_none());
        let plan = Plan::from_spec(&json!({
            "component": "plan",
            "title": "Ship it",
            "summary": "One sentence.",
            "risk": "high",
            "out_of_scope": ["Docs"],
            "verification": [{"target": "API", "check": "returns 200", "protected": true}],
            "decisions": [{"question": "DB", "answer": "Postgres"}],
            "detail_md": "## Approach\nKeep it minimal.",
            "steps": [{"title": "Read", "kind": "verify", "targets": ["a.rs"], "detail": "Check invariant"}]
        }))
        .unwrap();
        assert_eq!(plan.steps[0].id, "s1");
        assert_eq!(plan.steps[0].kind, Kind::Verify);
        assert_eq!(plan.risk, RiskLevel::High);
        assert_eq!(plan.out_of_scope, vec!["Docs"]);
        assert_eq!(plan.verification.len(), 1);
        assert!(plan.verification[0].protected);
        assert_eq!(plan.decisions.len(), 1);
        assert!(plan.to_markdown(None).contains("## Design & Details"));
    }

    #[test]
    fn edit_mode_choice_carried_into_approval() {
        let plan = sample_plan();
        let mut card = CardState::from_plan(&plan, Phase::Ready);
        assert_eq!(card.mode, ApprovalMode::AutoEdit);
        card.set_mode(ApprovalMode::Ask);
        assert!(card.manual);
        assert_eq!(card.mode.to_permission(), keel_proto::PermissionMode::Ask);
        card.set_mode(ApprovalMode::Bypass);
        assert!(!card.manual);
        assert_eq!(
            card.mode.to_permission(),
            keel_proto::PermissionMode::FullAccess
        );
    }
}
